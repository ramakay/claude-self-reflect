//! Incremental ingest of `~/.claude/history.jsonl` into `session_registry`.
//!
//! Data is NEVER embedded and NEVER injected into search — table + status only.
//! Call site for `ingest_history` lives in the daemon loop (another lane).

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;
use sha2::{Digest, Sha256};

use crate::storage::queries::{self, SessionRegistryRow};
use crate::storage::Storage;

const META_OFFSET: &str = "history_jsonl_offset";
const META_INODE: &str = "history_jsonl_inode";
const META_HEAD: &str = "history_jsonl_head";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestStats {
    pub lines_read: usize,
    pub sessions_upserted: usize,
    pub parse_errors: usize,
    /// Prompt rows from before Claude Code recorded `sessionId`. They are real
    /// prompts with nothing to attribute them to, so the session registry
    /// skips them cleanly; they are not a schema drift and are not counted in
    /// `parse_errors`.
    pub legacy_skipped: usize,
}

/// What one read of `history.jsonl` from an offset produced.
struct HistoryRead {
    lines_read: usize,
    sessions: HashMap<String, SessionRegistryRow>,
    parse_errors: usize,
    legacy_skipped: usize,
    new_offset: u64,
}

/// How one `history.jsonl` line classified.
#[derive(Debug)]
enum HistoryLine {
    Row(SessionRegistryRow),
    /// A well-formed prompt row with no `sessionId` key at all (Claude Code
    /// before it stamped sessions into the history file).
    LegacyNoSession,
    Malformed,
}

/// Per-file identity used to detect that `history.jsonl` was replaced rather
/// than appended to.
///
/// On Unix this is the inode. Windows has no inode; the closest stable stand-in
/// is the creation timestamp, which changes when the path is backed by a new
/// file. `file_index()` would be the exact analogue but it is still unstable
/// (rust-lang/rust#63010), and this check does not warrant pulling in a
/// `windows-sys` dependency: the head hash and the size check already catch
/// rotation on their own, so this value only has to be a corroborating signal.
#[cfg(unix)]
fn file_identity(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.ino()
}

#[cfg(windows)]
fn file_identity(metadata: &std::fs::Metadata) -> u64 {
    use std::os::windows::fs::MetadataExt;
    metadata.creation_time()
}

/// Set once stored rows carry the name the shared project rule gives.
const META_PROJECT_RULE: &str = "session_registry_project_repair_v1";

/// Older builds stored the last part of the session's folder, and the upsert
/// never rewrites a name. The history file still holds each folder; a session
/// it no longer lists keeps its row.
fn rename_stored_projects(storage: &Storage, history_path: &Path) -> Result<()> {
    if storage.get_meta(META_PROJECT_RULE)?.is_some() {
        return Ok(());
    }
    let sessions = read_parse_from_offset(history_path, 0)?.sessions;
    storage.with_transaction(|tx| {
        let mut rename = tx.prepare(
            "UPDATE session_registry SET project = ?1 WHERE session_id = ?2 AND project <> ?1",
        )?;
        for row in sessions.values() {
            rename.execute([&row.project, &row.session_id])?;
        }
        queries::set_meta(tx, META_PROJECT_RULE, "done")
    })
}

/// Incrementally ingest `~/.claude/history.jsonl` into `session_registry`.
///
/// Called ONLY from the daemon loop (single writer) — never from setup or
/// any other CLI path.
///
/// **Transactional checkpoint:** row upserts and the three meta checkpoint
/// keys (`history_jsonl_offset`, `history_jsonl_inode`, `history_jsonl_head`)
/// commit in one `Storage::with_transaction` call. A crash between "upserted
/// the rows" and "advanced the offset" is impossible — on restart the batch
/// is either fully applied or fully re-read, never half-committed.
pub fn ingest_history(storage: &Storage, history_path: &Path) -> Result<IngestStats> {
    if !history_path.exists() {
        return Ok(IngestStats::default());
    }
    rename_stored_projects(storage, history_path)?;

    let metadata = std::fs::metadata(history_path)?;
    let file_size = metadata.len();
    let inode = file_identity(&metadata);

    // First line for head-hash (bounded read — do not load whole file).
    let first_line_bytes = read_first_line_bytes(history_path)?;
    let head_hash = hex_sha256(&first_line_bytes);

    // Load checkpoint meta (outside the write transaction).
    let stored_offset = storage
        .get_meta(META_OFFSET)?
        .and_then(|v| v.parse::<u64>().ok());
    let stored_inode = storage.get_meta(META_INODE)?;
    let stored_head = storage.get_meta(META_HEAD)?;

    let has_checkpoint = stored_offset.is_some() || stored_inode.is_some() || stored_head.is_some();

    let mut offset = stored_offset.unwrap_or(0);
    let mut was_reset = false;
    if has_checkpoint {
        let inode_ok = stored_inode.as_deref() == Some(&inode.to_string());
        let head_ok = stored_head.as_deref() == Some(head_hash.as_str());
        let size_ok = offset <= file_size;
        if !inode_ok || !head_ok || !size_ok {
            // File replaced or truncated — re-read from byte 0. The registry is
            // rebuilt, not merged: additive prompt_count upserts would double-
            // count every session that survived the rotation (CodeRabbit).
            offset = 0;
            was_reset = true;
        }
    }

    // Read + parse without holding the DB lock.
    let HistoryRead {
        lines_read,
        sessions,
        parse_errors,
        legacy_skipped,
        new_offset,
    } = read_parse_from_offset(history_path, offset)?;

    let rows: Vec<SessionRegistryRow> = sessions.into_values().collect();
    let sessions_upserted = rows.len();
    let stats = IngestStats {
        lines_read,
        sessions_upserted,
        parse_errors,
        legacy_skipped,
    };

    let inode_str = inode.to_string();
    let offset_str = new_offset.to_string();
    let head_hash_for_tx = head_hash.clone();

    // Atomic: upserts + checkpoint meta in one transaction.
    storage.with_transaction(|tx| {
        if was_reset {
            tx.execute("DELETE FROM session_registry", [])?;
        }
        queries::upsert_session_registry_batch(tx, &rows)?;
        queries::set_meta(tx, META_OFFSET, &offset_str)?;
        queries::set_meta(tx, META_INODE, &inode_str)?;
        queries::set_meta(tx, META_HEAD, &head_hash_for_tx)?;
        Ok(())
    })?;

    // At most once per ingest_history call (outside the write txn — separate
    // meta keys, and bump_aux_counter takes its own lock).
    if parse_errors > 0 {
        let _ = storage.bump_aux_counter("history");
    }
    // The pane's session names come from `<claude>/sessions/*.json`, an undocumented file: its
    // misses count here, where the daemon holds a writable store (`aux_schema_miss:cc_session_name`).
    if let Some(claude_dir) = history_path.parent() {
        crate::bridge::team::count_claude_name_misses(storage, claude_dir);
    }

    Ok(stats)
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_first_line_bytes(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    reader.read_until(b'\n', &mut buf)?;
    Ok(buf)
}

/// Read from `offset`, parse JSONL lines, aggregate per-session.
/// Counts legacy rows apart from genuine parse errors.
fn read_parse_from_offset(path: &Path, offset: u64) -> Result<HistoryRead> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(offset))?;

    let mut sessions: HashMap<String, SessionRegistryRow> = HashMap::new();
    let mut lines_read = 0usize;
    let mut parse_errors = 0usize;
    let mut legacy_skipped = 0usize;
    let mut bytes_read = 0u64;
    let mut buf = Vec::new();

    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        // A tail with no newline is a line Claude Code is mid-appending: do NOT
        // count it into the offset, or the checkpoint advances past a line we
        // never parsed and it is lost forever (CodeRabbit). Next tick re-reads
        // it once the write completes.
        if buf.last() != Some(&b'\n') {
            break;
        }
        bytes_read += n as u64;
        lines_read += 1;

        // Strip trailing newline for parsing.
        let line = trim_line_ending(&buf);
        if line.is_empty() {
            continue;
        }
        let line_str = match std::str::from_utf8(line) {
            Ok(s) => s,
            Err(_) => {
                parse_errors += 1;
                continue;
            }
        };

        match parse_history_line(line_str) {
            HistoryLine::Row(row) => merge_session(&mut sessions, row),
            HistoryLine::LegacyNoSession => legacy_skipped += 1,
            HistoryLine::Malformed => parse_errors += 1,
        }
    }

    Ok(HistoryRead {
        lines_read,
        sessions,
        parse_errors,
        legacy_skipped,
        new_offset: offset + bytes_read,
    })
}

fn trim_line_ending(buf: &[u8]) -> &[u8] {
    let mut end = buf.len();
    if end > 0 && buf[end - 1] == b'\n' {
        end -= 1;
    }
    if end > 0 && buf[end - 1] == b'\r' {
        end -= 1;
    }
    &buf[..end]
}

fn parse_history_line(line: &str) -> HistoryLine {
    let value: serde_json::Value = match sonic_rs::from_str(line) {
        Ok(v) => v,
        Err(_) => return HistoryLine::Malformed,
    };
    // A prompt row that predates session stamping: `sessionId` is absent
    // (not empty, not mistyped) while the rest of the prompt shape is intact.
    if value.is_object()
        && value.get("sessionId").is_none()
        && value.get("display").is_some_and(|v| v.is_string())
        && value.get("timestamp").is_some_and(|v| v.is_number())
        && value.get("project").is_some_and(|v| v.is_string())
    {
        return HistoryLine::LegacyNoSession;
    }
    match history_row(&value) {
        Some(row) => HistoryLine::Row(row),
        None => HistoryLine::Malformed,
    }
}

fn history_row(value: &serde_json::Value) -> Option<SessionRegistryRow> {
    let display = value.get("display")?.as_str()?.to_string();
    let timestamp_ms = value
        .get("timestamp")?
        .as_u64()
        .or_else(|| value.get("timestamp")?.as_i64().map(|n| n as u64))?;
    let project_path = value.get("project")?.as_str()?;
    let session_id = value.get("sessionId")?.as_str()?.to_string();

    if session_id.is_empty() || project_path.is_empty() {
        return None;
    }

    let project = crate::search::cross_project::resolve_project_from_cwd(project_path)
        .unwrap_or_else(|| project_path.to_string());

    // An unrepresentable timestamp must be a parse error, not the Unix epoch —
    // epoch wins every earliest-first_ts comparison and poisons the session
    // window plan correlation relies on (CodeRabbit).
    let ts = chrono::DateTime::from_timestamp_millis(timestamp_ms as i64)?.to_rfc3339();

    Some(SessionRegistryRow {
        session_id,
        project,
        first_prompt: Some(display),
        first_ts: ts.clone(),
        last_ts: ts,
        prompt_count_delta: 1,
    })
}

fn merge_session(map: &mut HashMap<String, SessionRegistryRow>, row: SessionRegistryRow) {
    map.entry(row.session_id.clone())
        .and_modify(|existing| {
            existing.prompt_count_delta += row.prompt_count_delta;
            if row.first_ts < existing.first_ts {
                existing.first_ts = row.first_ts.clone();
                existing.first_prompt = row.first_prompt.clone();
                existing.project = row.project.clone();
            }
            if row.last_ts > existing.last_ts {
                existing.last_ts = row.last_ts.clone();
            }
        })
        .or_insert(row);
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::storage::Storage;
    use std::io::Write;

    fn history_line(display: &str, ts_ms: u64, project: &str, session_id: &str) -> String {
        format!(
            r#"{{"display":"{display}","timestamp":{ts_ms},"project":"{project}","sessionId":"{session_id}"}}"#
        )
    }

    fn write_history(path: &Path, lines: &[&str]) {
        let mut f = File::create(path).unwrap();
        for line in lines {
            writeln!(f, "{line}").unwrap();
        }
    }

    fn sum_prompt_count(storage: &Storage) -> i64 {
        storage
            .with_transaction(|tx| {
                tx.query_row(
                    "SELECT COALESCE(SUM(prompt_count), 0) FROM session_registry",
                    [],
                    |r| r.get(0),
                )
                .map_err(Into::into)
            })
            .unwrap()
    }

    #[test]
    fn crash_between_upsert_and_offset_impossible() {
        // Invariant enforced by Storage::with_transaction wrapping both upserts
        // and meta checkpoint: after a successful ingest, re-running with no
        // file changes yields lines_read==0 and unchanged registry stats.
        let dir = tempfile::tempdir().unwrap();
        let hist = dir.path().join("history.jsonl");
        let l1 = history_line("one", 1_721_000_000_000, "/p/proj", "c1");
        let l2 = history_line("two", 1_721_000_000_100, "/p/proj", "c2");
        write_history(&hist, &[&l1, &l2]);

        let storage = Storage::open_memory().unwrap();
        let s1 = ingest_history(&storage, &hist).unwrap();
        assert_eq!(s1.lines_read, 2);

        let offset1 = storage.get_meta(META_OFFSET).unwrap();
        let sum1 = sum_prompt_count(&storage);

        let s2 = ingest_history(&storage, &hist).unwrap();
        assert_eq!(s2.lines_read, 0);
        assert_eq!(s2.sessions_upserted, 0);

        let offset2 = storage.get_meta(META_OFFSET).unwrap();
        let sum2 = sum_prompt_count(&storage);
        assert_eq!(offset1, offset2);
        assert_eq!(sum1, sum2);
        assert_eq!(sum1, 2);
    }
}

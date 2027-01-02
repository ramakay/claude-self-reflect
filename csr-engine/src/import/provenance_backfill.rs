use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::provenance_due;
use crate::provenance::{content_hash, ChunkEvidence, ChunkSpan, ProvenanceEvent, TrustTier};
use crate::storage::queries::ProvenanceBackfillRow;
use crate::storage::Storage;

pub const DEFAULT_BATCH_SIZE: usize = 2_000;
const WRITE_SLICE: usize = 250;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ProvenanceBackfillStats {
    pub chunks_scanned: usize,
    pub chunks_reconstructed: usize,
    pub chunks_unreconstructible: usize,
    pub chunks_written: usize,
    pub batches: usize,
}

type Reconstructed = super::provenance_matcher::MessageIndex;

pub fn backfill(
    storage: &Storage,
    projects_dir: &Path,
    batch_size: usize,
    dry_run: bool,
) -> Result<ProvenanceBackfillStats> {
    backfill_all(storage, projects_dir, batch_size, dry_run, false)
}

/// One pass of the daemon: chunks nobody has looked for yet, up to `batch_size`, and those whose
/// transcript changed since they were not found (see [`super::provenance_due`]).
pub fn backfill_incremental(
    storage: &Storage,
    projects_dir: &Path,
    batch_size: usize,
) -> Result<ProvenanceBackfillStats> {
    backfill_due(storage, projects_dir, batch_size, chrono::Utc::now())
}

pub(super) fn backfill_due(
    storage: &Storage,
    projects_dir: &Path,
    batch_size: usize,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<ProvenanceBackfillStats> {
    anyhow::ensure!(batch_size > 0, "provenance backfill batch must be positive");
    let mut stats = ProvenanceBackfillStats::default();
    let own = storage.open_read_lane()?;
    let reader = own.as_ref().unwrap_or(storage);
    let due = provenance_due::find(storage, reader, projects_dir, batch_size, now)?;
    let writes = reconstruct(storage, projects_dir, &due.rows, &mut stats);
    // Each slice is a transaction: other writers wait for one of them at most.
    for (slice, expected) in writes.chunks(WRITE_SLICE).zip(due.rows.chunks(WRITE_SLICE)) {
        stats.chunks_written += storage.replace_backfill_evidence_checked(slice, expected, true)?;
    }
    if !writes.is_empty() {
        report(&stats);
    }
    // What is not a transcript receipt may be looked for again.
    let missing = due
        .rows
        .iter()
        .zip(&writes)
        .filter(|(_, evidence)| evidence.events.iter().all(|e| e.receipt_kind != "jsonl"))
        .filter_map(|(row, evidence)| {
            let oldest = evidence.events.iter().map(|e| &e.observed_at).min()?;
            Some(provenance_due::Missing {
                conversation: row.conversation_id.clone(),
                file: provenance_due::file_of(projects_dir, row),
                at: oldest.clone(),
            })
        })
        .collect();
    due.done(storage, missing, now)?;
    Ok(stats)
}

pub fn backfill_with_retry(
    storage: &Storage,
    projects_dir: &Path,
    batch_size: usize,
    dry_run: bool,
    retry_unknown: bool,
) -> Result<ProvenanceBackfillStats> {
    backfill_all(storage, projects_dir, batch_size, dry_run, retry_unknown)
}

fn backfill_all(
    storage: &Storage,
    projects_dir: &Path,
    batch_size: usize,
    dry_run: bool,
    retry: bool,
) -> Result<ProvenanceBackfillStats> {
    anyhow::ensure!(batch_size > 0, "provenance backfill batch must be positive");
    let mut stats = ProvenanceBackfillStats::default();
    let mut after: Option<(String, String)> = None;
    loop {
        let rows = storage.list_provenance_backfill_candidates(
            after.as_ref().map(|(c, i)| (c.as_str(), i.as_str())),
            batch_size,
            retry,
        )?;
        if rows.is_empty() {
            break;
        }
        after = rows
            .last()
            .map(|row| (row.conversation_id.clone(), row.id.clone()));
        let writes = reconstruct(storage, projects_dir, &rows, &mut stats);
        if !dry_run {
            stats.chunks_written +=
                storage.replace_backfill_evidence_checked(&writes, &rows, false)?;
        }
        report(&stats);
    }
    Ok(stats)
}

fn report(stats: &ProvenanceBackfillStats) {
    eprintln!(
        "provenance backfill: scanned={} reconstructed={} unknown={} written={}",
        stats.chunks_scanned,
        stats.chunks_reconstructed,
        stats.chunks_unreconstructible,
        stats.chunks_written,
    );
}

/// The evidence for each of `rows`, in their order.
fn reconstruct(
    storage: &Storage,
    projects_dir: &Path,
    rows: &[ProvenanceBackfillRow],
    stats: &mut ProvenanceBackfillStats,
) -> Vec<ChunkEvidence> {
    stats.batches += usize::from(!rows.is_empty());
    let mut cache: HashMap<PathBuf, std::result::Result<Reconstructed, &'static str>> =
        HashMap::new();
    let mut writes = Vec::with_capacity(rows.len());
    for row in rows {
        stats.chunks_scanned += 1;
        let receipt_path =
            source_path(projects_dir, row).map(|path| path.to_string_lossy().into_owned());
        let reconstructed = reconstruct_chunk(storage, projects_dir, row, rows, &mut cache);
        let evidence = match reconstructed {
            Ok(evidence) => {
                stats.chunks_reconstructed += 1;
                evidence
            }
            Err(reason) => {
                stats.chunks_unreconstructible += 1;
                failure_evidence(row, receipt_path, reason)
            }
        };
        writes.push(evidence);
    }
    writes
}

pub(super) fn source_is_newer(projects_dir: &Path, row: &ProvenanceBackfillRow) -> bool {
    source_path(projects_dir, row)
        .as_deref()
        .is_some_and(|p| path_is_newer(p, row.failure_observed_at.as_deref()))
}

pub(super) fn path_is_newer(path: &Path, observed: Option<&str>) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else {
        return false;
    };
    let modified: chrono::DateTime<chrono::Utc> = modified.into();
    observed
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_none_or(|seen| modified > seen)
}

fn reconstruct_chunk(
    storage: &Storage,
    projects_dir: &Path,
    row: &ProvenanceBackfillRow,
    rows: &[ProvenanceBackfillRow],
    cache: &mut HashMap<PathBuf, std::result::Result<Reconstructed, &'static str>>,
) -> std::result::Result<ChunkEvidence, &'static str> {
    let path = source_path(projects_dir, row).ok_or("source_missing")?;
    if !cache.contains_key(&path) {
        let needles = rows
            .iter()
            .filter(|r| source_path(projects_dir, r).as_ref() == Some(&path))
            .map(|r| r.content.as_str())
            .collect::<Vec<_>>();
        let reconstructed = match std::fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("source_missing"),
            Err(_) => Err("source_unparsed"),
            Ok(_) => reconstruct_file(storage, projects_dir, row, &path, &needles)
                .map_err(|_| "source_unparsed"),
        };
        cache.insert(path.clone(), reconstructed);
    }
    cache
        .get(&path)
        .expect("inserted source")
        .as_ref()
        .map_err(|e| *e)?
        .locate(&row.id, &row.content)
        .ok_or("source_unmatched")
}

pub(super) fn source_path(projects_dir: &Path, row: &ProvenanceBackfillRow) -> Option<PathBuf> {
    if row.source == "plan" || row.conversation_id.starts_with("plan:") {
        let slug = row.conversation_id.strip_prefix("plan:")?;
        return Some(
            projects_dir
                .parent()
                .unwrap_or(projects_dir)
                .join("plans")
                .join(format!("{slug}.md")),
        );
    }
    row.source_path
        .as_deref()
        .map(|p| PathBuf::from(p.split_once("#byte=").map_or(p, |(path, _)| path)))
}

fn reconstruct_file(
    storage: &Storage,
    projects_dir: &Path,
    row: &ProvenanceBackfillRow,
    path: &Path,
    needles: &[&str],
) -> Result<Reconstructed> {
    let parent = if row.is_sidechain {
        let attribution = super::derive_conversation_attribution(projects_dir, path);
        if let Some(parent_id) = attribution.parent_conversation_id {
            let parent_key = super::sidechain_parent_message_key(path);
            Some(storage.parent_provenance_context(&parent_id, parent_key.as_deref())?)
        } else {
            Some(super::ParentContext {
                floor: TrustTier::Unknown,
                event_id: None,
            })
        }
    } else {
        None
    };
    Reconstructed::read(
        path,
        &row.conversation_id,
        row.source == "codex_rollout",
        row.source == "plan" || row.conversation_id.starts_with("plan:"),
        parent.as_ref(),
        needles,
    )
}

fn failure_evidence(
    row: &ProvenanceBackfillRow,
    receipt_path: Option<String>,
    reason: &str,
) -> ChunkEvidence {
    let message_key = content_hash(&row.content);
    let event_id = blake3::hash(
        format!(
            "{reason}\0{}\0{}\0{}\0{}",
            row.conversation_id,
            row.id,
            message_key,
            receipt_path.as_deref().unwrap_or("")
        )
        .as_bytes(),
    )
    .to_hex()
    .to_string();
    let observed_at = if receipt_path
        .as_deref()
        .is_some_and(|p| path_is_newer(Path::new(p), row.failure_observed_at.as_deref()))
    {
        chrono::Utc::now().to_rfc3339()
    } else {
        row.failure_observed_at
            .clone()
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339())
    };
    ChunkEvidence {
        chunk_id: row.id.clone(),
        events: vec![ProvenanceEvent {
            event_id: event_id.clone(),
            conversation_id: row.conversation_id.clone(),
            message_key,
            seq: 0,
            channel: "unclassified".into(),
            trust_tier: TrustTier::Unknown,
            parent_event_id: None,
            receipt_kind: reason.into(),
            receipt_ref: receipt_path,
            observed_at,
        }],
        spans: vec![ChunkSpan {
            chunk_id: row.id.clone(),
            event_id,
            start_char: 0,
            end_char: row.content.chars().count(),
            content_hash: content_hash(&row.content),
        }],
        min_trust: TrustTier::Unknown,
        tool_result_share: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture(
        messages: &[serde_json::Value],
        contents: &[&str],
    ) -> (tempfile::TempDir, Storage, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        for message in messages {
            writeln!(file, "{message}").unwrap();
        }
        let storage = Storage::open_memory().unwrap();
        for (index, content) in contents.iter().enumerate() {
            storage
                .insert_chunk(
                    &crate::import::ConversationChunk {
                        id: format!("old-{index}"),
                        conversation_id: "session".into(),
                        project_name: "demo".into(),
                        timestamp: "2026-09-04T00:00:00Z".into(),
                        content: (*content).into(),
                        message_count: 1,
                        summary: None,
                        author: crate::provenance::Speaker::User,
                        seq: index,
                        is_sidechain: false,
                    },
                    &[0.0, 1.0],
                )
                .unwrap();
        }
        storage
            .mark_file_imported_with_suppression(&path, contents.len(), Default::default())
            .unwrap();
        (root, storage, path)
    }

    fn receipts(storage: &Storage, id: &str) -> Vec<(String, String, usize, usize)> {
        storage.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT e.receipt_kind, e.message_key, s.start_char, s.end_char FROM chunk_spans s JOIN provenance_events e USING(event_id) WHERE s.chunk_id=?1 ORDER BY e.seq,s.start_char")?;
            let rows = stmt.query_map([id], |r| Ok((r.get(0)?,r.get(1)?,r.get::<_,i64>(2)? as usize,r.get::<_,i64>(3)? as usize)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        }).unwrap()
    }

    #[test]
    fn plan_replay_preserves_file_receipt_and_mtime_and_is_noop() {
        let (root, storage, _) = fixture(&[], &["target"]);
        let projects = root.path().join("projects");
        let plans = root.path().join("plans");
        std::fs::create_dir(&plans).unwrap();
        let path = plans.join("safe-plan.md");
        std::fs::write(&path, "plan prefix target suffix").unwrap();
        storage
            .with_connection(|c| {
                c.execute(
                    "UPDATE chunks SET conversation_id='plan:safe-plan',source='plan'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            backfill(&storage, &projects, 1, false)
                .unwrap()
                .chunks_reconstructed,
            1
        );
        assert_eq!(receipts(&storage, "old-0")[0].0, "plan_file");
        assert_eq!(receipts(&storage, "old-0")[0].2, 12);
        assert_eq!(
            storage.get_chunk_min_trust("old-0").unwrap(),
            TrustTier::TrustedTool
        );
        let observed: String = storage
            .with_connection(|c| {
                Ok(
                    c.query_row("SELECT observed_at FROM provenance_events", [], |r| {
                        r.get(0)
                    })?,
                )
            })
            .unwrap();
        let mtime: chrono::DateTime<chrono::Utc> =
            std::fs::metadata(&path).unwrap().modified().unwrap().into();
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(&observed).unwrap(),
            mtime
        );
        // The daemon's first look keeps what it saw.
        backfill_incremental(&storage, &projects, 1).unwrap();
        let before = storage.with_connection(|c| Ok(c.total_changes())).unwrap();
        assert_eq!(
            backfill_with_retry(&storage, &projects, 1, false, true)
                .unwrap()
                .chunks_written,
            0
        );
        assert_eq!(
            backfill_incremental(&storage, &projects, 1)
                .unwrap()
                .chunks_written,
            0
        );
        assert_eq!(
            storage.with_connection(|c| Ok(c.total_changes())).unwrap(),
            before
        );
        let newer: std::time::SystemTime = (mtime + chrono::Duration::seconds(1)).into();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(newer)
            .unwrap();
        assert_eq!(
            backfill_incremental(&storage, &projects, 1)
                .unwrap()
                .chunks_written,
            1
        );
        assert_eq!(
            backfill_incremental(&storage, &projects, 1)
                .unwrap()
                .chunks_written,
            0
        );
    }
}

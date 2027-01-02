//! One-time content reconciliation of transcripts imported by older builds.
//! Freeze the work list once, then checkpoint each attempted file independently.
//! A process lock coordinates foreground and daemon repair; SQLite remains the
//! durable source of progress if either process dies.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use fs2::FileExt;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::engine::Engine;
use crate::storage::{queries, Storage};

pub(crate) const KEY: &str = "tail_heal_v1";
const FILES: &str = "tail_heal_v1_files";
const SUMMARY: &str = "tail_heal_v1_summary";
pub(crate) const FRONTIERS: &str = "false_legacy_frontiers_v1";

pub(crate) fn disabled() -> bool {
    std::env::var("CSR_NO_TAIL_HEAL")
        .is_ok_and(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"))
}

pub(crate) fn indexes_ready(storage: &Storage) -> Result<bool> {
    Ok(storage.get_meta("relink_delta_v1")?.is_some())
}

/// A forced comparison need not refresh an existing import stamp. Compare
/// the same high-water counters as the normal importer; use its transaction
/// body when there is actually a new stamp or counter to persist.
pub(crate) fn mark_if_changed(
    storage: &Storage,
    path: &Path,
    chunks: usize,
    suppression: crate::import::CsrSuppressionStats,
    mtime: &str,
) -> Result<()> {
    storage.with_connection(|conn| {
        let tx = conn.unchecked_transaction()?;
        let prior = tx
            .query_row(
                "SELECT conversation_id, chunks_imported, file_mtime,
                    csr_tool_blocks_suppressed, csr_hook_wrappers_scrubbed,
                    skill_bodies_suppressed, secrets_redacted
             FROM import_state WHERE file_path=?1",
                params![path.to_string_lossy()],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                        row.get::<_, Option<i64>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                },
            )
            .optional()?;
        let unchanged = prior.is_some_and(|(id, count, stamp, tool, wrappers, skills, secrets)| {
            let previous = crate::redact::SecretCounts::from_json(secrets.as_deref());
            id.as_deref()
                == Some(
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .as_ref(),
                )
                && count == Some(chunks as i64)
                && stamp.as_deref() == Some(mtime)
                && tool.is_some_and(|n| n >= suppression.csr_tool_blocks_suppressed as i64)
                && wrappers.is_some_and(|n| n >= suppression.csr_hook_wrappers_scrubbed as i64)
                && skills.is_some_and(|n| n >= suppression.skill_bodies_suppressed as i64)
                && (secrets.is_some() || crate::redact::scrub_disabled())
                && previous.max_with(&suppression.secrets) == previous
        });
        if !unchanged {
            queries::mark_imported_in(&tx, path, chunks, suppression, mtime)?;
        }
        tx.commit()?;
        Ok(())
    })
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Progress {
    next: usize,
    total: usize,
    repaired: usize,
    pieces: usize,
    failed: usize,
}

struct RepairLock(File);

impl Drop for RepairLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

fn try_lock(dir: &Path) -> Result<Option<RepairLock>> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let file = opts.open(dir.join("tail-heal.lock"))?;
    match FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(RepairLock(file))),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// List only import-state rows present at the start of the pass. Save the
/// paths in order rather than querying mutable import times after each file.
fn snapshot(storage: &Storage, projects: &Path) -> Result<Vec<PathBuf>> {
    let root = projects
        .canonicalize()
        .context("locating projects for tail repair")?;
    let paths = storage.with_connection(|conn| {
        let mut stmt =
            conn.prepare("SELECT file_path FROM import_state ORDER BY file_mtime DESC, file_path")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    Ok(transcripts_under(&root, paths))
}

/// The transcripts among `paths` that are still files under `root`, each once.
fn transcripts_under(root: &Path, paths: Vec<String>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "jsonl")
                && path
                    .canonicalize()
                    .is_ok_and(|p| p.starts_with(root) && p.is_file() && seen.insert(p))
        })
        .collect()
}

/// Nothing left to do: the pass is done and the false frontiers were looked for.
fn finished(storage: &Storage) -> Result<bool> {
    Ok(storage.get_meta(KEY)?.as_deref() == Some("done")
        && storage.get_meta(FRONTIERS)?.as_deref() == Some("done"))
}

/// Once per store: drop the frontiers an interrupted or doubled import left on
/// conversations that are not legacy, and put their transcripts on the work list.
fn queue_false_frontiers(storage: &Storage, projects: &Path) -> Result<()> {
    if storage.get_meta(FRONTIERS)?.as_deref() == Some("done") {
        return Ok(());
    }
    storage.with_transaction(|tx| {
        let paths = crate::storage::legacy_frontier::retire_false_frontiers(tx)?;
        let files = match projects.canonicalize() {
            Ok(root) => transcripts_under(&root, paths),
            Err(_) => Vec::new(),
        };
        let list = match queries::get_meta(tx, KEY)? {
            // The full pass has not begun: it compares every transcript.
            None => None,
            Some(mark) if mark == "done" => Some((Progress::default(), Vec::new())),
            Some(mark) => {
                let listed =
                    queries::get_meta(tx, FILES)?.context("tail repair work list missing")?;
                Some((serde_json::from_str(&mark)?, serde_json::from_str(&listed)?))
            }
        };
        if let Some((mut progress, mut listed)) = list.filter(|_| !files.is_empty()) {
            listed.extend(files);
            progress.total = listed.len();
            queries::set_meta(tx, FILES, &serde_json::to_string(&listed)?)?;
            queries::set_meta(tx, KEY, &serde_json::to_string(&progress)?)?;
        }
        queries::set_meta(tx, FRONTIERS, "done")
    })
}

pub(crate) struct Pass {
    _lock: RepairLock,
    files: Vec<PathBuf>,
    progress: Progress,
    // An old HNSW cache can lose in-place vector updates even for rows whose
    // SQLite contents are correct. On restart, refresh the completed prefix
    // from SQLite without parsing or embedding it again.
    cache_next: usize,
}

impl Pass {
    pub(crate) fn open(engine: &Engine) -> Result<Option<Self>> {
        let storage = engine.storage();
        if disabled() || finished(storage)? {
            return Ok(None);
        }
        let Some(lock) = try_lock(engine.data_dir())? else {
            return Ok(None);
        };
        queue_false_frontiers(storage, engine.projects_dir())?;
        let (files, progress) = match storage.get_meta(KEY)? {
            Some(mark) if mark == "done" => return Ok(None),
            Some(mark) => {
                let files: Vec<PathBuf> = serde_json::from_str(
                    &storage
                        .get_meta(FILES)?
                        .context("tail repair work list missing")?,
                )?;
                let progress: Progress = serde_json::from_str(&mark)?;
                anyhow::ensure!(
                    progress.total == files.len() && progress.next <= progress.total,
                    "invalid tail repair cursor"
                );
                (files, progress)
            }
            None => {
                let files = snapshot(storage, engine.projects_dir())?;
                let progress = Progress {
                    total: files.len(),
                    ..Default::default()
                };
                storage.with_transaction(|tx| {
                    queries::set_meta(tx, FILES, &serde_json::to_string(&files)?)?;
                    queries::set_meta(tx, KEY, &serde_json::to_string(&progress)?)
                })?;
                (files, progress)
            }
        };
        let pass = Self {
            _lock: lock,
            files,
            progress,
            cache_next: 0,
        };
        Ok(Some(pass))
    }

    pub(crate) fn done(&self) -> bool {
        self.progress.next == self.progress.total && self.cache_next == self.progress.next
    }

    pub(crate) async fn finish(&self, engine: &Engine) -> Result<()> {
        anyhow::ensure!(self.done(), "tail repair has unfinished files");
        // A foreground HNSW cache refresh must be durable before the work
        // list disappears. A generation has its durable SQLite delta already.
        if local_cache(engine).await {
            engine.flush_index_checked().await?;
        }
        engine.storage().with_transaction(|tx| {
            queries::set_meta(tx, SUMMARY, &serde_json::to_string(&self.progress)?)?;
            queries::set_meta(tx, KEY, "done")?;
            tx.execute("DELETE FROM meta WHERE key=?1", [FILES])?;
            Ok(())
        })?;
        self.announce();
        Ok(())
    }

    /// Advance only after a file's import has completed, or returned an error.
    /// If killed before the checkpoint, the next pass diffs that file again.
    pub(crate) async fn step(&mut self, engine: &Engine) -> Result<()> {
        let local = local_cache(engine).await;
        if !local {
            self.cache_next = self.progress.next;
        }
        if self.cache_next < self.progress.next {
            refresh_cache(engine, &self.files[self.cache_next]).await?;
            self.cache_next += 1;
            return Ok(());
        }
        let Some(path) = self.files.get(self.progress.next) else {
            return Ok(());
        };
        let mut progress = self.progress.clone();
        let result = crate::import::watcher::content_diff(
            engine.storage(),
            engine.embeddings(),
            engine.search(),
            engine.projects_dir(),
            path,
            true,
        )
        .await;
        match result {
            Ok(count) => {
                progress.repaired += usize::from(count > 0);
                progress.pieces += count;
                if local {
                    if let Err(error) = refresh_cache(engine, path).await {
                        progress.failed += 1;
                        tracing::warn!(file=%path.display(), %error, "tail repair cache refresh failed");
                    }
                }
            }
            Err(error) => {
                progress.failed += 1;
                tracing::warn!(file=%path.display(), %error, "tail repair skipped file");
            }
        }
        progress.next += 1;
        engine
            .storage()
            .set_meta(KEY, &serde_json::to_string(&progress)?)?;
        self.progress = progress;
        self.cache_next = self.progress.next;
        Ok(())
    }

    fn announce(&self) {
        eprintln!(
            "CSR: tail repair done, {} sessions repaired, {} pieces, {} failed",
            self.progress.repaired, self.progress.pieces, self.progress.failed
        );
    }
}

async fn local_cache(engine: &Engine) -> bool {
    let index = engine.search().read().await;
    !index.is_generation_served() && index.proxy().is_none()
}

/// The old HNSW index silently ignored an insert under an existing ID.
/// Restore its cached vectors from SQLite, including protected legacy rows,
/// without modifying the corpus or running inference for unchanged chunks.
async fn refresh_cache(engine: &Engine, path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let conv = path.file_stem().unwrap_or_default().to_string_lossy();
    let storage = engine.storage();
    let ids = storage.get_chunk_ids_for_conversation(&conv)?;
    for batch in ids.chunks(256) {
        let fence = storage.change_fence()?;
        let vectors = storage.get_chunk_vectors_by_ids(batch)?;
        let mut index = engine.search().write().await;
        if !index.is_generation_served()
            && index.proxy().is_none()
            && !index.defers_to_sync(false, fence)
        {
            for (id, vector) in vectors {
                index.apply_vector(id, Some(vector), false);
            }
        }
    }
    Ok(())
}

/// Foreground setup/ordinary import only. A scheduled Mac daemon performs
/// the pass in its idle loop; standalone imports do it before normal import.
pub async fn foreground(engine: &Engine, daemon_follows: bool) -> Result<()> {
    if daemon_follows || disabled() || finished(engine.storage())? {
        return Ok(());
    }
    if !indexes_ready(engine.storage())? {
        let storage = engine.storage().clone();
        tokio::task::spawn_blocking(move || storage.prepare_import_indexes()).await??;
    }
    if let Some(mut pass) = Pass::open(engine)? {
        while !pass.done() && !disabled() {
            pass.step(engine).await?;
        }
        if pass.done() && !disabled() {
            pass.finish(engine).await?;
        }
    }
    Ok(())
}

pub async fn foreground_import(engine: &Engine, db_path: &Path) -> Result<()> {
    if disabled() || finished(engine.storage())? {
        return Ok(());
    }
    let opted_out = std::env::var("CSR_NO_DAEMON").is_ok_and(|v| matches!(v.trim(), "1" | "true"));
    let daemon = !opted_out
        && (crate::search::vector_ipc::VectorClient::for_database(db_path)
            .is_some_and(|client| client.ping().is_ok())
            || (crate::daemon::Daemon::daemon_lock_live()
                && crate::search::vector_ipc::daemon_configured_for_database(
                    db_path,
                    dirs::home_dir().as_deref(),
                )));
    foreground(engine, daemon).await
}

pub(crate) fn status_line(storage: &Storage) -> Result<String> {
    Ok(match storage.get_meta(KEY)? {
        None => "CSR tail repair: pending".to_owned(),
        Some(mark) if mark == "done" => {
            let summary: Progress = storage
                .get_meta(SUMMARY)?
                .map(|json| serde_json::from_str(&json))
                .transpose()?
                .unwrap_or_default();
            format!(
                "CSR tail repair: done, {} sessions repaired, {} pieces, {} failed",
                summary.repaired, summary.pieces, summary.failed
            )
        }
        Some(mark) => {
            let p: Progress = serde_json::from_str(&mark)?;
            format!("CSR tail repair: running, {} of {}", p.next, p.total)
        }
    })
}

pub(crate) fn eprint_status(path: &Path) {
    if let Ok(line) = Storage::open_read_only(path).and_then(|storage| status_line(&storage)) {
        eprintln!("{line}");
    }
}

#[cfg(test)]
#[path = "tail_heal_tests.rs"]
mod tests;

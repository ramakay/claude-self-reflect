use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

pub(super) const CORPUS_COPY: &str = "db-backups/csr-engine.nightly.db";
pub(super) const BRIDGE_COPY: &str = "db-backups/bridge.nightly.db";
pub(super) const HOURLY_COPY: &str = "db-backups/bridge.hourly.db";
pub(super) const MEMORY_EXPORT: &str = "export/csr-memory.db";

const MEMORY_TABLES: &[&str] = &[
    "rerank_reaction_labels",
    "reflection_embeddings",
    "witness_verdicts",
    "reflections",
    "retrieval_events",
    "reaction_shadow_scores",
    "transcript_mirror",
    "ratification_scores",
    "witness_ledger",
    "witness_generations",
    "witness_chunk_bindings",
    "resolution_ledger",
    "resolution_proposals",
    "episodes",
    "episode_index",
    "episode_anchors",
    "episode_watermarks",
    "episode_compact_records",
    "journal_headlines",
    "session_cards",
    "narrative_usage",
    "dreams_v1",
    "dream_threads",
    "dream_relations",
    "dream_plans",
    "dream_deliveries",
    "dream_attributions",
    "correction_deliveries",
    "assertions",
    "intent_events",
    "session_registry",
    "memory_registry",
    "meta",
];

pub(super) fn run(db_path: &Path, data_dir: &Path, shutdown: &AtomicBool) -> Result<bool> {
    let corpus = data_dir.join(CORPUS_COPY);
    let bridge = data_dir.join(BRIDGE_COPY);
    let export = data_dir.join(MEMORY_EXPORT);
    let keep = data_dir.join("csr-companion");
    let bridge_db = crate::bridge::store::default_path(&keep);

    let backup_stage = stage_in(corpus.parent().unwrap())?;
    let export_stage = stage_in(export.parent().unwrap())?;
    let corpus_next = backup_stage.path().join("corpus.db");
    let bridge_next = backup_stage.path().join("bridge.db");
    let export_next = export_stage.path().join("export.db");
    online_copy(db_path, &corpus_next, shutdown).context("corpus snapshot")?;
    export_memory(&corpus_next, &export_next, shutdown).context("authored memory export")?;
    let mut staged = vec![(corpus_next, corpus), (export_next, export)];
    let has_bridge = bridge_db.try_exists()? || crate::bridge::scope::is_enabled(&keep);
    if has_bridge {
        let _guard = crate::bridge::integrity::lock_shared(&bridge_db)?;
        online_copy(&bridge_db, &bridge_next, shutdown).context("bridge snapshot")?;
        check_bridge_schema(&bridge_next).context("bridge snapshot")?;
        staged.push((bridge_next, bridge));
        if let Some(hourly) = crate::bridge::integrity::newest_verified_backup(&keep)? {
            let next = backup_stage.path().join("hourly.db");
            online_copy(&hourly, &next, shutdown).context("copying the retained bridge backup")?;
            staged.push((next, data_dir.join(HOURLY_COPY)));
        }
    }
    ensure!(!shutdown.load(Ordering::Relaxed), "daemon stopping");
    publish(staged, [backup_stage, export_stage])?;
    Ok(has_bridge)
}

pub(super) fn check_bridge_schema(path: &Path) -> Result<()> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let is_bridge: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='bridge_items')",
        [],
        |row| row.get(0),
    )?;
    ensure!(is_bridge, "bridge_items table missing");
    Ok(())
}

fn stage_in(dir: &Path) -> Result<tempfile::TempDir> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists && dir.symlink_metadata()?.is_dir() => {}
        Err(e) => return Err(e).with_context(|| format!("preparing {}", dir.display())),
    }
    let temp = tempfile::Builder::new()
        .prefix(".nightly-")
        .tempdir_in(dir)?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    Ok(temp)
}

fn new_database(path: &Path) -> Result<Connection> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    Ok(Connection::open(path)?)
}

fn online_copy(source: &Path, path: &Path, shutdown: &AtomicBool) -> Result<()> {
    let source = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut dest = new_database(path)?;
    {
        let backup = Backup::new(&source, &mut dest)?;
        let mut remaining = i32::MAX;
        let mut progress = Instant::now();
        loop {
            ensure!(!shutdown.load(Ordering::Relaxed), "daemon stopping");
            match backup.step(256)? {
                StepResult::Done => break,
                StepResult::Busy | StepResult::Locked => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                _ => {}
            }
            let pages = backup.progress().remaining;
            if pages < remaining {
                remaining = pages;
                progress = Instant::now();
            }
            ensure!(
                progress.elapsed() < Duration::from_secs(60),
                "SQLite backup stalled"
            );
        }
    }
    let mode: String = dest.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(mode == "delete", "snapshot journal mode is {mode}");
    drop(dest);
    check_file(path)
}

fn export_memory(copy: &Path, output: &Path, shutdown: &AtomicBool) -> Result<()> {
    let mut dest = new_database(output)?;
    let mut uri = reqwest::Url::from_file_path(fs::canonicalize(copy)?)
        .map_err(|()| anyhow::anyhow!("invalid snapshot file URI"))?;
    uri.set_query(Some("mode=ro"));
    dest.execute("ATTACH DATABASE ?1 AS src", [uri.as_str()])?;
    let txn = dest.transaction()?;
    for table in MEMORY_TABLES {
        ensure!(!shutdown.load(Ordering::Relaxed), "daemon stopping");
        txn.execute(
            &format!("CREATE TABLE main.\"{table}\" AS SELECT * FROM src.\"{table}\""),
            [],
        )
        .with_context(|| format!("exporting {table}"))?;
    }
    txn.commit()?;
    drop(dest);
    check_file(output)
}

fn check_file(path: &Path) -> Result<()> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare("PRAGMA quick_check")?;
    let mut results = stmt.query([])?;
    let value = results
        .next()?
        .context("quick_check returned no result")?
        .get::<_, String>(0)?;
    ensure!(
        value == "ok" && results.next()?.is_none(),
        "quick_check failed: {value}"
    );
    File::open(path)?.sync_all()?;
    Ok(())
}

// Keep rollback links on the same volumes and prepare every link before replacing
// anything. The visible path is always a complete SQLite file, even during rename.
fn publish(staged: Vec<(PathBuf, PathBuf)>, workspaces: [tempfile::TempDir; 2]) -> Result<()> {
    let mut ready = Vec::new();
    for (next, dest) in staged {
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = dest.as_os_str().to_owned();
            sidecar.push(suffix);
            ensure!(
                !Path::new(&sidecar).try_exists()?,
                "backup destination has a SQLite sidecar: {}",
                dest.display()
            );
        }
        let previous = next.with_extension("previous");
        let had_previous = match dest.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    meta.is_file(),
                    "backup destination is not a file: {}",
                    dest.display()
                );
                fs::hard_link(&dest, &previous)?;
                true
            }
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        ready.push((next, dest, had_previous.then_some(previous)));
    }
    for (i, (next, dest, _)) in ready.iter().enumerate() {
        if let Err(error) = fs::rename(next, dest) {
            let mut rollback_errors = Vec::new();
            for (_, dest, previous) in ready[..i].iter().rev() {
                let result = match previous {
                    Some(path) => fs::rename(path, dest),
                    None => fs::remove_file(dest),
                };
                if let Err(e) = result {
                    rollback_errors.push(format!("{}: {e}", dest.display()));
                }
            }
            if !rollback_errors.is_empty() {
                let paths = workspaces.map(|dir| dir.keep());
                bail!("backup publish failed: {error}; rollback failed: {}; previous files retained in {paths:?}", rollback_errors.join(", "));
            }
            bail!("publishing {}: {error}", dest.display());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
pub(super) mod tests;

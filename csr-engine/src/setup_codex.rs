use std::path::Path;

use anyhow::Result;

use crate::engine::Engine;
use crate::import::codex_rollout;

/// A database another process holds is a warning, not a setup failure (the
/// daemon imports rollouts on its own).
pub(super) async fn run(engine: &Engine, codex_root: &Path, daemon_managed: bool) -> Result<()> {
    let result = run_import(engine, codex_root, daemon_managed).await;
    super::busy::tolerate_lock("the Codex rollout import", daemon_managed, result).map(|_| ())
}

async fn run_import(engine: &Engine, codex_root: &Path, daemon_managed: bool) -> Result<()> {
    if !codex_root.exists() {
        return Ok(());
    }

    let adapter_engine = engine.clone();
    let root = codex_root.to_path_buf();
    let stats = tokio::task::spawn_blocking(move || {
        if daemon_managed {
            codex_rollout::import_changed_plain_rollouts_printing_progress(&adapter_engine, &root)
        } else {
            codex_rollout::import_changed_rollouts_printing_progress(&adapter_engine, &root)
        }
    })
    .await??;
    eprintln!(
        "  Imported {} Codex rollout chunks from {} changed files",
        stats.chunks_imported, stats.files_imported
    );

    // All three legacy backfills can read or re-import archives. The daemon
    // already performs them, so only a one-shot setup needs to run them here.
    if daemon_managed {
        eprintln!("  Codex rollout archives deferred to the background daemon.");
        return Ok(());
    }

    run_manual_backfills(engine, codex_root).await;
    Ok(())
}

async fn run_manual_backfills(eng: &Engine, codex_root: &Path) {
    // One-time, meta-guarded backfill for rollouts imported before
    // the chunk-timestamp-collapse fix (see
    // `restamp_codex_chunk_timestamps`'s doc). Runs under this same
    // binary, so it always applies the fixed chunker — cheap on a
    // no-op second run (single meta lookup).
    let restamp_storage = eng.storage().clone();
    match tokio::task::spawn_blocking(move || {
        crate::import::codex_rollout::restamp_codex_chunk_timestamps(&restamp_storage)
    })
    .await
    {
        Ok(Ok(restamp_stats)) if !restamp_stats.already_applied => {
            eprintln!(
                "  Restamped {} Codex rollout chunks across {} conversations ({} missing file, {} unmatched)",
                restamp_stats.chunks_updated,
                restamp_stats.conversations_updated,
                restamp_stats.conversations_missing_file,
                restamp_stats.conversations_unmatched,
            );
        }
        Ok(Ok(_)) => {} // already_applied — silent, nothing to report
        Ok(Err(e)) => eprintln!("  Warning: Codex timestamp backfill failed: {e}"),
        Err(e) => eprintln!("  Warning: Codex timestamp backfill failed: {e}"),
    }

    // One-time, meta-guarded backfill for rollouts imported before the
    // harness-marker-stripping adapter fix: invalidate their stored
    // mtime and re-import them through the fixed adapter. The daemon uses
    // its self-resuming `harness_strip_batch` path.
    let strip_engine = eng.clone();
    match tokio::task::spawn_blocking(move || {
        crate::import::codex_rollout::invalidate_polluted_codex_rollouts(&strip_engine)
    })
    .await
    {
        Ok(Ok(strip_stats)) if !strip_stats.already_applied => {
            if strip_stats.conversations_invalidated > 0 {
                eprintln!(
                    "  Flagged {} harness-polluted Codex rollouts for re-import",
                    strip_stats.conversations_invalidated
                );
                let reimport_engine = eng.clone();
                let reimport_root = codex_root.to_path_buf();
                match tokio::task::spawn_blocking(move || {
                    crate::import::codex_rollout::import_changed_rollouts_printing_progress(
                        &reimport_engine,
                        &reimport_root,
                    )
                })
                .await
                {
                    Ok(Ok(reimport_stats)) => eprintln!(
                        "  Re-imported {} Codex rollout chunks across {} files (harness strip)",
                        reimport_stats.chunks_imported, reimport_stats.files_imported
                    ),
                    Ok(Err(e)) => {
                        eprintln!("  Warning: Codex harness-strip re-import failed: {e}")
                    }
                    Err(e) => {
                        eprintln!("  Warning: Codex harness-strip re-import failed: {e}")
                    }
                }
            }
        }
        Ok(Ok(_)) => {} // already_applied — silent, nothing to report
        Ok(Err(e)) => eprintln!("  Warning: Codex harness-strip backfill failed: {e}"),
        Err(e) => eprintln!("  Warning: Codex harness-strip backfill failed: {e}"),
    }

    // One-time, meta-guarded backfill: flip already-imported Codex
    // subagent (`thread_spawn`) rollouts to `is_sidechain = 1` so
    // they don't take their own recent-work slot next to their
    // parent (see `RolloutMetadata::is_subagent`'s doc).
    let sidechain_storage = eng.storage().clone();
    match tokio::task::spawn_blocking(move || {
        crate::import::codex_rollout::backfill_codex_subagent_sidechain(&sidechain_storage)
    })
    .await
    {
        Ok(Ok(sidechain_stats)) if !sidechain_stats.already_applied => {
            if sidechain_stats.conversations_subagent > 0 {
                eprintln!(
                    "  Marked {} Codex subagent rollouts as sidechains ({} chunks)",
                    sidechain_stats.conversations_subagent, sidechain_stats.chunks_updated
                );
            }
        }
        Ok(Ok(_)) => {}
        Ok(Err(e)) => eprintln!("  Warning: Codex subagent sidechain backfill failed: {e}"),
        Err(e) => eprintln!("  Warning: Codex subagent sidechain backfill failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::embeddings::EmbeddingEngine;
    use crate::search::SearchEngine;
    use crate::storage::Storage;
    use tokio::sync::RwLock;

    fn rollout_fixture(root: &Path) -> (Engine, PathBuf, PathBuf) {
        let plain = root.join("rollout-plain.jsonl");
        let archive = root.join("rollout-archive.jsonl.zst");
        let metadata = |id| {
            serde_json::json!({
                "type": "session_meta",
                "payload": { "id": id, "cwd": "/tmp/project" }
            })
            .to_string()
        };
        std::fs::write(&plain, metadata("plain")).unwrap();
        let compressed = zstd::stream::encode_all(metadata("archive").as_bytes(), 1).unwrap();
        std::fs::write(&archive, compressed).unwrap();

        let engine = Engine::from_parts(
            Arc::new(Storage::open_memory().unwrap()),
            Arc::new(EmbeddingEngine::new().unwrap()),
            Arc::new(RwLock::new(SearchEngine::new(64))),
            root.to_path_buf(),
        );
        (engine, plain, archive)
    }

    #[tokio::test]
    async fn daemon_managed_setup_imports_plain_rollouts_and_defers_archives() {
        let root = tempfile::tempdir().unwrap();
        let (engine, plain, archive) = rollout_fixture(root.path());
        run(&engine, root.path(), true).await.unwrap();
        assert!(engine.storage().is_file_imported(&plain).unwrap());
        assert!(!engine.storage().is_file_imported(&archive).unwrap());

        let path = root.path().to_path_buf();
        let daemon_engine = engine.clone();
        let stats = tokio::task::spawn_blocking(move || {
            codex_rollout::import_changed_rollouts(&daemon_engine, &path)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(stats.files_imported, 1);
        assert!(engine.storage().is_file_imported(&archive).unwrap());
    }

    #[tokio::test]
    async fn manual_setup_imports_plain_and_archived_rollouts() {
        let root = tempfile::tempdir().unwrap();
        let (engine, plain, archive) = rollout_fixture(root.path());
        run(&engine, root.path(), false).await.unwrap();
        assert!(engine.storage().is_file_imported(&plain).unwrap());
        assert!(engine.storage().is_file_imported(&archive).unwrap());
    }
}

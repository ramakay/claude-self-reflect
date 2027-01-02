//! Setup and a database other processes hold open.
//!
//! On a real upgrade the daemon, MCP servers, panes and hooks all have the
//! database open, so a foreground import can meet a lock it cannot wait out.
//! That must not cost the user the rest of setup (the daemon, the companion
//! plugin): the import is warned about in one line and setup goes on, because
//! the daemon imports on its own.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;

use crate::engine::Engine;

/// How long the setup connection waits for another writer, in place of the 5 s
/// of a hook. Maintenance commands use the same figure.
const SETUP_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// True when `err` is SQLite reporting that another connection holds the
/// database (SQLITE_BUSY, SQLITE_LOCKED and their extended codes, such as
/// SQLITE_BUSY_SNAPSHOT 517). Any other failure is a real error.
pub(super) fn is_lock_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code: rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked,
                    ..
                },
                _
            ))
        )
    })
}

/// Pass `result` through, except a lock error: that prints one warning line
/// and gives `Ok(None)`. `what` names the step; `daemon_follows` says whether
/// setup is about to start the daemon that finishes the work.
pub(super) fn tolerate_lock<T>(
    what: &str,
    daemon_follows: bool,
    result: Result<T>,
) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if is_lock_error(&e) => {
            let later = if daemon_follows {
                "the daemon finishes it"
            } else {
                "run setup again to finish it"
            };
            eprintln!("  Warning: {what} stopped early, the database is in use by another process ({e}); {later}.");
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Step 4: import the conversations in the foreground.
pub(super) async fn import_conversations_step(eng: &Engine, projects_dir: &Path) -> Result<()> {
    eng.storage().set_busy_timeout(SETUP_BUSY_TIMEOUT)?;
    let total_files = super::count_total_files(projects_dir);
    eprintln!("  Found {} JSONL files to process", total_files);

    let daemon_follows = !super::daemon_opted_out();
    if !daemon_follows || !cfg!(target_os = "macos") {
        let storage = eng.storage().clone();
        let built = tokio::task::spawn_blocking(move || storage.prepare_import_indexes()).await?;
        tolerate_lock("the import indexes", false, built)?;
    }
    tolerate_lock(
        "tail repair",
        daemon_follows,
        crate::tail_heal::foreground(eng, daemon_follows && cfg!(target_os = "macos")).await,
    )?;
    let result = eng.import_conversations(None).await;
    if let Some(imported) = tolerate_lock("the conversation import", daemon_follows, result)? {
        eprintln!("  Imported {} chunks", imported);
    } else {
        // `import_conversations` flushes the index only on success.
        eng.flush_index().await;
    }
    Ok(())
}

/// Step 5: heuristic enrichment. The daemon enriches on its own, too.
pub(super) async fn enrichment_step(eng: &Engine) -> Result<()> {
    let result = eng.backfill_and_enrich().await;
    let daemon_follows = !super::daemon_opted_out();
    if let Some((backfilled, enriched)) = tolerate_lock("enrichment", daemon_follows, result)? {
        if backfilled > 0 {
            eprintln!("  Backfilled {} import_state rows", backfilled);
        }
        eprintln!("  Enriched {} conversations", enriched);
    }
    Ok(())
}

/// Step 7: the dreaming consent. Not retried by the daemon, so a lock says to run setup again.
pub(super) fn consent_step(eng: &Engine) -> Result<()> {
    let result = super::consent::consent_steps(eng.storage());
    tolerate_lock("the dreaming consent step", false, result).map(|_| ())
}

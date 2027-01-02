//! Runs [`Pass`] in slices. A large store has hundreds of thousands of rows to
//! move after an upgrade, and imports, index builds and dreams wait for the same
//! work permit, so the pass gives it back after each slice.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use crate::import::codex_rollout::project_repair::Pass;
use crate::storage::Storage;

const SLICE: Duration = Duration::from_secs(20);

/// File stored Codex and agy sessions under their project. With Codex import
/// off, no rollout is read and only agy sessions are filed. A failed pass is
/// logged and tried again on the caller's next tick.
pub(super) async fn file_stored_sessions(
    storage: &Arc<Storage>,
    heavy_work: &Arc<Semaphore>,
    shutdown: &Arc<AtomicBool>,
) {
    let mut pass = Pass::default();
    let moved = loop {
        let Some(permit) =
            super::acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown).await
        else {
            break pass.stats.rows_moved;
        };
        let (store, stop) = (storage.clone(), shutdown.clone());
        let slice = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let end = Instant::now() + SLICE;
            let codex = !super::codex_import_disabled();
            let result = pass.run(&store, codex, &mut || {
                stop.load(Ordering::SeqCst) || Instant::now() >= end
            });
            (pass, result)
        })
        .await;
        match slice {
            Ok((unfinished, Ok(false))) if !shutdown.load(Ordering::SeqCst) => pass = unfinished,
            Ok((stopped, Ok(false))) => break stopped.stats.rows_moved,
            Ok((done, Ok(true))) => {
                if done.stats.rows_moved > 0 {
                    tracing::info!(
                        conversations_moved = done.stats.conversations_moved,
                        rows_moved = done.stats.rows_moved,
                        unknown_folder = done.stats.unknown_folder,
                        "stored sessions filed under their project"
                    );
                }
                break done.stats.rows_moved;
            }
            Ok((failed, Err(error))) => {
                tracing::warn!(%error, "filing stored sessions failed");
                break failed.stats.rows_moved;
            }
            Err(error) => {
                tracing::warn!(%error, "filing stored sessions panicked");
                return;
            }
        }
    };
    // The message index holds project names too: it looks for this.
    if moved > 0 {
        let at = chrono::Utc::now().to_rfc3339();
        if let Err(error) = storage.set_meta(crate::parts::follow::SESSIONS_FILED_AT, &at) {
            tracing::warn!(%error, "the message index was not told of the new names");
        }
    }
}

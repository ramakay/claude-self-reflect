//! The daemon's loop that imports changed Codex rollouts, half an hour apart.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::sync::Semaphore;

use super::{acquire_heavy_work_unless_shutdown, codex_import_disabled};
use crate::engine::Engine;

pub(super) fn spawn(
    engine: Arc<Engine>,
    shutdown: Arc<AtomicBool>,
    heavy_work: Arc<Semaphore>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            let codex_root = dirs::home_dir()
                .filter(|_| !codex_import_disabled())
                .as_deref()
                .map(crate::hooks::install_codex::codex_home)
                .map(|home| home.join("sessions"));
            if let Some(root) = codex_root.filter(|root| root.exists()) {
                // Recheck shutdown after waiting behind compaction.
                let Some(permit) =
                    acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref()).await
                else {
                    return;
                };
                let adapter_engine = engine.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    match crate::import::codex_rollout::import_changed_rollouts(
                        &adapter_engine,
                        &root,
                    ) {
                        Ok(stats) => tracing::debug!(
                            discovered = stats.files_discovered,
                            files = stats.files_imported,
                            chunks = stats.chunks_imported,
                            vanished = stats.vanished,
                            failed = stats.failed,
                            schema_misses = stats.schema_misses,
                            csr_tool_blocks_suppressed = stats.csr_tool_blocks_suppressed,
                            csr_hook_wrappers_scrubbed = stats.csr_hook_wrappers_scrubbed,
                            "Codex rollouts imported"
                        ),
                        Err(error) => {
                            tracing::warn!(%error, "Codex rollout import failed")
                        }
                    }
                })
                .await;
            }
            for _ in 0..180 {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(crate::runtime::loop_tick(10)).await;
            }
        }
    })
}

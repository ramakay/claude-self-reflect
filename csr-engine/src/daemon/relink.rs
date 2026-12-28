//! Reuse catch-up's idle observation, but let installation make progress
//! independently of the sweep on a machine that never goes idle.
use super::{acquire_heavy_work_unless_shutdown, dream_cadence, off_worker, Storage};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::{Notify, Semaphore};

pub(super) async fn run(
    storage: Arc<Storage>,
    projects_dir: std::path::PathBuf,
    engine: Arc<crate::engine::Engine>,
    heavy: Arc<Semaphore>,
    shutdown: Arc<AtomicBool>,
) {
    let idle = Notify::new();
    tokio::join!(
        prepare(&storage, &heavy, &shutdown, &idle),
        super::catchup_loop(
            storage.clone(),
            projects_dir,
            engine,
            heavy.clone(),
            shutdown.clone(),
            &idle
        )
    );
}

async fn prepare(
    storage: &Arc<Storage>,
    heavy: &Arc<Semaphore>,
    shutdown: &AtomicBool,
    idle: &Notify,
) {
    let mut quiet = false;
    while !shutdown.load(Ordering::SeqCst) {
        let db = storage.clone();
        let deadline = tokio::task::spawn_blocking(move || {
            db.import_index_deadline(chrono::Utc::now().timestamp())
        })
        .await;
        match deadline {
            Ok(Ok(None)) => return,
            Ok(Ok(Some(due))) => {
                if !quiet && chrono::Utc::now().timestamp() < due {
                    tokio::select! {
                        _ = idle.notified() => (),
                        _ = super::wait_for_shutdown(shutdown) => return,
                        _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => continue,
                    }
                }
                let Some(permit) =
                    acquire_heavy_work_unless_shutdown(heavy.clone(), shutdown).await
                else {
                    return;
                };
                // Recheck after waiting for the permit. Once past the
                // deadline, no transcript activity query is necessary.
                quiet = chrono::Utc::now().timestamp() < due
                    && dream_cadence::is_idle(
                        off_worker::last_activity(storage).await,
                        chrono::Utc::now(),
                        dream_cadence::idle_secs(),
                    );
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                let db = storage.clone();
                match tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    db.service_step(chrono::Utc::now().timestamp(), quiet)
                })
                .await
                {
                    Ok(Ok(true)) => return,
                    Ok(Ok(false)) => (),
                    error => tracing::warn!(?error, "import index preparation deferred"),
                }
            }
            error => tracing::warn!(?error, "import index clock unavailable"),
        }
        tokio::select! {
            _ = super::wait_for_shutdown(shutdown) => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => (),
        }
    }
}

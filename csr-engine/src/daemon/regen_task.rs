//! Automatic generation maintenance checks heavy work only when starting an
//! ordinary build. Imports can continue for the entire child lifetime.

use crate::engine::{regen_tick_with_start, RegenCfg, Tick};
use crate::index_gen::regen::{run_background_child, vector_gen_enabled, watermark_for_rebuild};
use crate::search::SearchEngine;
use crate::storage::Storage;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{RwLock, Semaphore},
    task::JoinHandle,
};

struct Task {
    storage: Arc<Storage>,
    search: Arc<RwLock<SearchEngine>>,
    index_dir: PathBuf,
    heavy_work: Arc<Semaphore>,
    shutdown: Arc<AtomicBool>,
    waiting_since: Arc<Mutex<Option<Instant>>>,
}

impl Task {
    async fn tick(
        &self,
        cfg: RegenCfg,
        builder: impl Fn(u64) -> anyhow::Result<crate::index_gen::GenManifest> + Send + 'static,
    ) -> anyhow::Result<Tick> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(Tick::Idle);
        }
        let (storage, search, index_dir) = (
            self.storage.clone(),
            self.search.clone(),
            self.index_dir.clone(),
        );
        let heavy = self.heavy_work.clone();
        let waiting = self.waiting_since.clone();
        tokio::task::spawn_blocking(move || {
            let expected = watermark_for_rebuild(&storage)?.map_or(0, |m| m.generation);
            let start = || {
                let mut since = waiting.lock().unwrap_or_else(|e| e.into_inner());
                // The successful probe drops its permit before returning.
                heavy.try_acquire().is_ok()
                    || since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3600)
            };
            let result = regen_tick_with_start(
                &storage,
                &search,
                &index_dir,
                &cfg,
                false,
                &|| builder(expected),
                &start,
            );
            if !matches!(&result, Ok(Tick::WaitingForHeavyWork)) {
                *waiting.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            result
        })
        .await?
    }
}

pub(super) fn spawn(
    storage: Arc<Storage>,
    search: Arc<RwLock<SearchEngine>>,
    index_dir: PathBuf,
    db_path: PathBuf,
    heavy_work: Arc<Semaphore>,
    shutdown: Arc<AtomicBool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let task = Task {
            storage,
            search,
            index_dir,
            heavy_work,
            shutdown: shutdown.clone(),
            waiting_since: Default::default(),
        };
        let ticks: u64 = std::env::var("CSR_GEN_TICK_SECS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .filter(|n: &u64| *n > 0)
            .unwrap_or(30);
        loop {
            for _ in 0..ticks.div_ceil(5).max(1) {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            if !vector_gen_enabled() {
                continue;
            }
            let db_path = db_path.clone();
            let result = task
                .tick(RegenCfg::from_env(), move |expected| {
                    run_background_child(&db_path, expected)
                })
                .await;
            match result {
                Ok(Tick::Idle | Tick::WaitingForHeavyWork) => {}
                Ok(tick) => tracing::info!(?tick, "vector generation tick"),
                Err(e) => tracing::warn!(error = %e, "vector generation tick failed"),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::acquire_heavy_work_unless_shutdown;

    fn fixture() -> (tempfile::TempDir, Task) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::open(&dir.path().join("db")).unwrap());
        storage.with_connection(|conn| {
            conn.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES('c','conv','project','2026-12-25','content',1)", [])?;
            let vector = [1.0f32; 384].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
            conn.execute("INSERT INTO chunk_embeddings(chunk_id,embedding) VALUES('c',?1)", [vector])?;
            Ok(())
        }).unwrap();
        let task = Task {
            storage,
            search: Arc::new(RwLock::new(SearchEngine::new(16))),
            index_dir: dir.path().join("index-v3"),
            heavy_work: Arc::new(Semaphore::new(1)),
            shutdown: Arc::new(AtomicBool::new(false)),
            waiting_since: Default::default(),
        };
        (dir, task)
    }

    fn config() -> RegenCfg {
        RegenCfg {
            threshold: 1,
            floor: Duration::ZERO,
        }
    }

    async fn ordinary_fixture() -> (tempfile::TempDir, Task) {
        tokio::task::spawn_blocking(|| {
            let (dir, mut task) = fixture();
            crate::index_gen::regen::build_next_generation(&task.storage, &task.index_dir, 1).unwrap();
            task.storage.with_connection(|conn| {
                conn.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES('later','conv','project','2026-12-25','content',1)", [])?;
                let vector = [0.5f32; 384].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
                conn.execute("INSERT INTO chunk_embeddings(chunk_id,embedding) VALUES('later',?1)", [vector])?;
                Ok(())
            }).unwrap();
            let live = SearchEngine::load_with_generation(&task.index_dir, &task.storage, 0).unwrap().unwrap();
            assert_eq!(live.delta_stats(), Some((1, 1)));
            task.search = Arc::new(RwLock::new(live));
            (dir, task)
        }).await.unwrap()
    }

    #[tokio::test]
    async fn regen_ordinary_due_with_busy_permit_defers_then_starts() {
        let (_dir, task) = ordinary_fixture().await;
        let held = task.heavy_work.acquire().await.unwrap();
        let not_due = RegenCfg {
            threshold: 2,
            floor: Duration::ZERO,
        };
        assert_eq!(
            tokio::time::timeout(
                Duration::from_secs(1),
                task.tick(not_due, |_| panic!("not due"))
            )
            .await
            .unwrap()
            .unwrap(),
            Tick::Idle
        );
        assert!(task.waiting_since.lock().unwrap().is_none());
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            task.tick(config(), |_| panic!("must defer")),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result, Tick::WaitingForHeavyWork);
        assert!(task.waiting_since.lock().unwrap().is_some());
        drop(held);
        let result = task
            .tick(config(), |_| anyhow::bail!("started later"))
            .await
            .unwrap();
        assert!(matches!(result, Tick::Failed(ref msg) if msg.contains("started later")));
        assert!(task.waiting_since.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn regen_ordinary_due_starts_after_one_hour_even_with_busy_permit() {
        let (_dir, task) = ordinary_fixture().await;
        let _held = task.heavy_work.acquire().await.unwrap();
        assert_eq!(
            task.tick(config(), |_| panic!("must defer")).await.unwrap(),
            Tick::WaitingForHeavyWork
        );
        *task.waiting_since.lock().unwrap() = Some(Instant::now() - Duration::from_secs(3600));
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            task.tick(config(), |_| anyhow::bail!("started despite heavy work")),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            matches!(result, Tick::Failed(ref msg) if msg.contains("started despite heavy work"))
        );
        assert!(task.waiting_since.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn regen_urgent_first_and_repair_start_even_with_busy_permit() {
        let (_first_dir, first) = fixture();
        let _held = first.heavy_work.acquire().await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            first.tick(config(), |_| anyhow::bail!("first started")),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(result, Tick::Failed(ref msg) if msg.contains("first started")));
        let (_dir, repair) = ordinary_fixture().await;
        let _held = repair.heavy_work.acquire().await.unwrap();
        std::fs::remove_file(crate::index_gen::ids_path(&repair.index_dir, "chunks-g1")).unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            repair.tick(config(), |_| anyhow::bail!("repair started")),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(result, Tick::Failed(ref msg) if msg.contains("repair started")));
    }

    #[tokio::test]
    async fn regen_forced_build_never_consults_the_start_gate() {
        let (_dir, task) = ordinary_fixture().await;
        let _held = task.heavy_work.clone().acquire_owned().await.unwrap();
        let result = tokio::task::spawn_blocking(move || {
            regen_tick_with_start(
                &task.storage,
                &task.search,
                &task.index_dir,
                &config(),
                true,
                &|| anyhow::bail!("forced started"),
                &|| panic!("forced build consulted the gate"),
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(result, Tick::Failed(ref msg) if msg.contains("forced started")));
    }

    #[tokio::test]
    async fn regen_builder_leaves_watcher_and_other_daemon_jobs_unblocked() {
        let (_dir, task) = fixture();
        let task = Arc::new(task);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let job = {
            let task = task.clone();
            tokio::spawn(async move {
                task.tick(
                    RegenCfg {
                        threshold: 1,
                        floor: Duration::ZERO,
                    },
                    move |_| {
                        entered_tx.send(()).unwrap();
                        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                        anyhow::bail!("test builder released")
                    },
                )
                .await
                .unwrap()
            })
        };
        tokio::task::spawn_blocking(move || {
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap()
        })
        .await
        .unwrap();
        let watcher_start = Instant::now();
        let watcher = tokio::time::timeout(
            Duration::from_secs(1),
            crate::import::watcher::prepare_batch_for_regen_test(&task.storage, &task.heavy_work),
        )
        .await;
        let watcher_elapsed = watcher_start.elapsed();
        let other_start = Instant::now();
        let other = tokio::time::timeout(
            Duration::from_secs(1),
            acquire_heavy_work_unless_shutdown(task.heavy_work.clone(), &task.shutdown),
        )
        .await;
        let other_ok = other.is_ok_and(|p| p.is_some());
        eprintln!(
            "watcher={watcher_elapsed:?}, other daemon job={:?}",
            other_start.elapsed()
        );
        task.shutdown.store(true, Ordering::SeqCst);
        release_tx.send(()).unwrap();
        assert!(matches!(job.await.unwrap(), Tick::Failed(_)));
        assert_eq!(
            (watcher.is_ok_and(|ready| ready), other_ok),
            (true, true),
            "watcher and other daemon job must proceed during the build"
        );
        assert_eq!(
            task.tick(config(), |_| panic!("shutdown must stop the next tick"))
                .await
                .unwrap(),
            Tick::Idle
        );
    }
}

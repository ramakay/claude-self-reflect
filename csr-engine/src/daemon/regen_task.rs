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

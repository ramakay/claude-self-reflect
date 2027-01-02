//! Daemon storage calls that wait on the daemon's one connection, kept off the
//! async workers.
//!
//! The daemon's `Storage` is one `Mutex<Connection>`, and blocking-pool jobs
//! hold it for whole statements: the mirror's `mirror_rows` and the graph
//! drain's `rank_rows` run for seconds on a multi-GB store that is not in
//! memory. A task that takes the same mutex on a tokio
//! worker parks that worker for the whole wait. The daemon runs 4 workers, and
//! the idle gates alone ask for `last_activity_at` every 10 s from several
//! loops, so a few parked waiters leave the prompt socket's accept loop no
//! worker: answers that start seconds late or never, with no build running.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Utc};
use tokio::sync::RwLock;

use crate::api::BatchClient;
use crate::embeddings::EmbeddingEngine;
use crate::search::SearchEngine;
use crate::storage::Storage;

/// [`super::dream_cadence::last_activity_at`] on the blocking pool.
pub(super) async fn last_activity(storage: &Arc<Storage>) -> Option<DateTime<Utc>> {
    let storage = storage.clone();
    tokio::task::spawn_blocking(move || super::dream_cadence::last_activity_at(&storage))
        .await
        .ok()
        .flatten()
}

/// One consolidation pass ([`super::run_consolidation`]) off the async workers.
pub(super) async fn consolidation(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
) -> Result<()> {
    let (s, e, i) = (storage.clone(), embeddings.clone(), search.clone());
    crate::runtime::run_off_worker(
        move || async move { super::run_consolidation(&s, &e, &i).await },
    )
    .await?
}

/// One narrator pass ([`super::narrator_loop_inner`]) off the async workers.
#[allow(clippy::too_many_arguments)]
pub(super) async fn narrator_pass(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    client: &Arc<dyn BatchClient>,
    batch_size: usize,
    batch_time_secs: u64,
    poll_interval_secs: u64,
    last_batch_time: &mut tokio::time::Instant,
    shutdown: &Arc<AtomicBool>,
) -> Result<()> {
    let (s, e, i, c, stop) = (
        storage.clone(),
        embeddings.clone(),
        search.clone(),
        client.clone(),
        shutdown.clone(),
    );
    let started = *last_batch_time;
    let (result, last) = crate::runtime::run_off_worker(move || async move {
        let mut last = started;
        let result = super::narrator_loop_inner(
            &s,
            &e,
            &i,
            &c,
            batch_size,
            batch_time_secs,
            poll_interval_secs,
            &mut last,
            &stop,
        )
        .await;
        (result, last)
    })
    .await?;
    *last_batch_time = last;
    result
}

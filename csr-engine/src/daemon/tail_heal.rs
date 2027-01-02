//! Run the one-time repair after catch-up, yielding the heavy-work slot per file.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

use anyhow::Result;
use tokio::sync::Semaphore;

use super::{dream_cadence, off_worker, wait_for_shutdown};
use crate::{
    engine::Engine,
    tail_heal::{self, Pass},
};

async fn idle(engine: &Engine, shutdown: &AtomicBool) -> bool {
    !shutdown.load(Ordering::SeqCst)
        && !tail_heal::disabled()
        && dream_cadence::is_idle(
            off_worker::last_activity(engine.storage()).await,
            chrono::Utc::now(),
            dream_cadence::idle_secs(),
        )
        && !shutdown.load(Ordering::SeqCst)
}

pub(super) async fn run(
    engine: &Arc<Engine>,
    heavy: &Arc<Semaphore>,
    shutdown: &AtomicBool,
) -> Result<()> {
    if !tail_heal::indexes_ready(engine.storage())? || !idle(engine, shutdown).await {
        return Ok(());
    }
    let owned = engine.clone();
    let Some(mut pass) = tokio::task::spawn_blocking(move || Pass::open(&owned)).await?? else {
        return Ok(());
    };
    while !pass.done() && idle(engine, shutdown).await {
        let permit = tokio::select! {
            _ = wait_for_shutdown(shutdown) => return Ok(()),
            permit = heavy.clone().acquire_owned() => permit?,
        };
        if !idle(engine, shutdown).await {
            return Ok(());
        }
        let began = Instant::now();
        let owned = engine.clone();
        // Keep the permit in the file task; neither a shutdown nor a dropped
        // future can release it while a blocking parser is still working.
        pass = crate::runtime::run_off_worker(move || async move {
            let _permit = permit;
            pass.step(&owned).await?;
            Ok::<_, anyhow::Error>(pass)
        })
        .await??;
        if pass.done() || shutdown.load(Ordering::SeqCst) {
            break;
        }
        tokio::select! {
            _ = wait_for_shutdown(shutdown) => return Ok(()),
            _ = tokio::time::sleep(began.elapsed().saturating_mul(4)) => (),
        }
    }
    if pass.done() && idle(engine, shutdown).await {
        let permit = tokio::select! {
            _ = wait_for_shutdown(shutdown) => return Ok(()),
            permit = heavy.clone().acquire_owned() => permit?,
        };
        if idle(engine, shutdown).await {
            let owned = engine.clone();
            crate::runtime::run_off_worker(move || async move {
                let _permit = permit;
                pass.finish(&owned).await
            })
            .await??;
        }
    }
    Ok(())
}

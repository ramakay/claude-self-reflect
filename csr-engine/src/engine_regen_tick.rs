use super::{follow_generation, vector_gen_disabled, Follow, RegenCfg, Tick};
use crate::search::SearchEngine;
use crate::storage::Storage;
use anyhow::Result;
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

/// Index directories with a regeneration step running in this process.
static REGEN_BUSY: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

struct RegenBusy(PathBuf);

impl RegenBusy {
    fn try_enter(dir: &Path) -> Option<Self> {
        let mut busy = REGEN_BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if busy.iter().any(|d| d == dir) {
            return None;
        }
        busy.push(dir.to_path_buf());
        Some(Self(dir.to_path_buf()))
    }
}

impl Drop for RegenBusy {
    fn drop(&mut self) {
        let mut busy = REGEN_BUSY.lock().unwrap_or_else(|e| e.into_inner());
        busy.retain(|d| d != &self.0);
    }
}

/// One regeneration step: follow a newer watermark, then build a new
/// generation (with `builder`) when one is due, then follow that. `force`
/// builds regardless of threshold, floor and backoff (a compaction request).
/// Every outcome is written to `regen-state.json` for `status`. Failure never
/// touches the serving engine: the old generation and its delta keep serving.
pub(crate) fn regen_tick(
    storage: &Storage,
    search: &RwLock<SearchEngine>,
    index_dir: &Path,
    cfg: &RegenCfg,
    force: bool,
    builder: &dyn Fn() -> Result<crate::index_gen::GenManifest>,
) -> Result<Tick> {
    regen_tick_with_start(storage, search, index_dir, cfg, force, builder, &|| true)
}

/// The gate is consulted only for a due ordinary build, immediately before starting it.
pub(crate) fn regen_tick_with_start(
    storage: &Storage,
    search: &RwLock<SearchEngine>,
    index_dir: &Path,
    cfg: &RegenCfg,
    force: bool,
    builder: &dyn Fn() -> Result<crate::index_gen::GenManifest>,
    start: &dyn Fn() -> bool,
) -> Result<Tick> {
    use crate::index_gen::regen as rg;
    if vector_gen_disabled() {
        return Ok(Tick::Idle);
    }
    // One step per index directory at a time. A forced step (compaction) waits.
    let _busy = loop {
        if let Some(guard) = RegenBusy::try_enter(index_dir) {
            break guard;
        }
        if !force {
            return Ok(Tick::Idle);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let now = rg::unix_now();
    let mut state = rg::read_state(index_dir).unwrap_or_default();
    let watermark = rg::watermark_for_rebuild(storage)?;
    state.threshold = rg::threshold_for(cfg.threshold, watermark.as_ref());
    let requires_repair = rg::requires_repair(storage, index_dir, watermark.as_ref())?;
    state.repair_pending |= requires_repair;
    let mut outcome = Tick::Idle;
    let fail = |state: &mut rg::RegenState, message: String| {
        state.note_failure();
        state.last_error = Some(message.clone());
        tracing::warn!(error = %message, failures = state.failures, "vector generation step failed");
        Tick::Failed(message)
    };
    let backoff = state.backoff_left();
    let in_backoff = !force && backoff.is_some();

    if !in_backoff {
        // Follow a newer watermark first.
        // Repair a watermark that cannot be opened instead of retrying the same follow.
        match follow_generation(storage, search, index_dir) {
            Ok(Follow::Swapped(g)) => {
                outcome = Tick::Followed(g);
                if !requires_repair {
                    state.clear_failure();
                }
            }
            Ok(Follow::Deferred) => outcome = Tick::Deferred,
            Ok(Follow::Current) => {}
            Err(e) => {
                state.repair_pending = true;
                state.last_error = Some(format!("follow failed: {e:#}"));
                tracing::warn!(error = %e, "published generation does not open; rebuilding");
            }
        }
    }
    // Maintenance: hot-path opens trust a stamp, so the full blake3 check of the
    // serving generation's files runs here daily, or sooner if the hourly
    // identity check finds a changed stamp, off the request path. A
    // generation that fails it loses its stamp (no process trusts it again
    // without hashing) and is replaced by a forced build in this tick; if that
    // build fails, `repair_pending` retries it after the backoff.
    let mut damaged = false;
    let full_due = now < state.last_verify_unix
        || now - state.last_verify_unix >= crate::runtime::scaled_secs(86400);
    let stamp_due = now < state.last_stamp_check_unix
        || now - state.last_stamp_check_unix >= crate::runtime::scaled_secs(3600);
    if full_due || stamp_due {
        if let Some(manifest) = crate::index_gen::read_watermark(storage).ok().flatten() {
            state.last_stamp_check_unix = now;
            if full_due || !crate::index_gen::stamp_is_current(index_dir, &manifest) {
                state.last_verify_unix = now;
                if let Err(e) = crate::index_gen::verify_serving_files(index_dir, &manifest) {
                    crate::index_gen::drop_verified_stamp(index_dir, &manifest);
                    damaged = true;
                    state.repair_pending = true;
                    state.last_error = Some(format!("generation verify failed: {e:#}"));
                    tracing::warn!(error = %e, generation = manifest.generation, "serving generation failed its full check; rebuilding");
                }
            }
        }
    }
    if !matches!(outcome, Tick::Failed(_) | Tick::Deferred) {
        let pending = search
            .blocking_read()
            .delta_stats()
            .map(|(_, pending)| pending)
            .unwrap_or(0);
        let repair = damaged || (state.repair_pending && !in_backoff);
        let due = force
            || repair
            || (rg::automatic_due(
                storage,
                watermark.as_ref(),
                pending,
                &mut state,
                cfg.floor,
                backoff,
                rg::BootClock::now(),
            )? && rg::any_vectors(storage)?);
        if due && (force || repair || watermark.is_none() || start()) {
            match builder() {
                Ok(manifest) => {
                    state.last_regen_unix = rg::unix_now();
                    state.threshold = rg::threshold_for(cfg.threshold, Some(&manifest));
                    state.clear_failure();
                    outcome = match follow_generation(storage, search, index_dir) {
                        Ok(Follow::Deferred) => Tick::Deferred,
                        Ok(_) => Tick::Regenerated(manifest.generation),
                        Err(e) => fail(
                            &mut state,
                            format!("built g{} but the swap failed: {e:#}", manifest.generation),
                        ),
                    };
                }
                Err(e) => outcome = fail(&mut state, format!("{e:#}")),
            }
        } else if due {
            outcome = Tick::WaitingForHeavyWork;
        }
    }
    // Serving a verified generation: retire the index-v3 chunk graph, and the
    // previous generation once the grace period has passed (index_gen::retire).
    let serving = search.blocking_read().serving_generation();
    crate::index_gen::retire::sweep(storage, index_dir, serving, &mut state, rg::unix_now());
    {
        let index = search.blocking_read();
        state.generation = index.serving_generation().unwrap_or(0);
        let (delta, pending) = index.delta_stats().unwrap_or((0, 0));
        state.delta_rows = delta;
        state.pending_rows = pending;
    }
    state.updated_unix = rg::unix_now();
    let _ = rg::write_state(index_dir, &state);
    Ok(outcome)
}

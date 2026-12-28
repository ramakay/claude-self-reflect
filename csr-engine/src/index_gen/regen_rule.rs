//! Rebuild scheduling uses the published generation size and a completion
//! fence. The exact delta remains live while new writes accumulate.

use super::{regen, GenManifest, WATERMARK_KEY};
use crate::storage::{embedding_changes, queries, Storage};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const COMPLETION_KEY: &str = "vector_generation_completion";

/// Use the size of the immutable generation, without counting the table on
/// every daemon tick. Round the share up, including for tiny stores.
pub(super) fn default_threshold(stored: usize) -> usize {
    // The 2.1M-row Studio run met the old 10k-row p95 budget at 50k
    // after the exact-scan optimization. A 1/55 share leaves about 12k rows
    // of additional headroom while the next generation builds.
    stored.div_ceil(55).max(1)
}

pub(crate) fn threshold_for(override_rows: usize, manifest: Option<&GenManifest>) -> usize {
    if override_rows > 0 {
        override_rows
    } else {
        regen::regen_rows(manifest.map_or(0, |m| m.count))
    }
}

/// A restart-stable monotonic clock. Wall time is used for status only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootClock {
    boot: String,
    secs: u64,
}

impl BootClock {
    pub(crate) fn now() -> Self {
        static BOOT: OnceLock<Option<String>> = OnceLock::new();
        if let (Some(boot), Some(secs)) = (BOOT.get_or_init(boot_id), boot_seconds()) {
            return Self {
                boot: boot.clone(),
                secs,
            };
        }
        // A platform without a boot clock starts a conservative new rest on
        // restart. The process clock still ignores wall time adjustments.
        static FALLBACK: OnceLock<(String, Instant)> = OnceLock::new();
        let (boot, start) =
            FALLBACK.get_or_init(|| (format!("process:{}", uuid::Uuid::new_v4()), Instant::now()));
        Self {
            boot: boot.clone(),
            secs: start.elapsed().as_secs(),
        }
    }

    pub(crate) fn since(&self, earlier: &Self) -> Option<Duration> {
        // On reboot, uptime is a lower bound on elapsed time since completion.
        let elapsed = if self.boot == earlier.boot {
            self.secs.saturating_sub(earlier.secs)
        } else if self.boot.starts_with("process:") || earlier.boot.starts_with("process:") {
            // An unrelated process may have started before this publication.
            // Begin a new conservative rest when the reader observes it.
            return None;
        } else {
            self.secs
        };
        Some(Duration::from_secs(elapsed))
    }
}

#[cfg(target_os = "macos")]
fn boot_id() -> Option<String> {
    let mut bytes = [0u8; 128];
    let mut len = bytes.len();
    // SAFETY: the name is NUL-terminated and len describes the writable buffer.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 || len > bytes.len() {
        return None;
    }
    std::str::from_utf8(&bytes[..len])
        .ok()
        .map(|id| id.trim_end_matches('\0').to_string())
        .filter(|id| !id.is_empty())
}

#[cfg(target_os = "linux")]
fn boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn boot_id() -> Option<String> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn boot_seconds() -> Option<u64> {
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(target_os = "linux")]
    let clock = libc::CLOCK_BOOTTIME;
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts points to a writable timespec for clock_gettime.
    let rc = unsafe { libc::clock_gettime(clock, &mut ts) };
    (rc == 0).then(|| u64::try_from(ts.tv_sec).ok()).flatten()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn boot_seconds() -> Option<u64> {
    None
}

#[derive(Debug, Serialize, Deserialize)]
struct Completion {
    generation: u64,
    seq: i64,
    clock: BootClock,
    unix: i64,
    #[serde(default)]
    model: String,
}

fn current_model() -> String {
    format!("{:?}", crate::embeddings::CHUNK_EMBEDDING_MODEL)
}

fn completion(storage: &Storage) -> Result<Option<Completion>> {
    Ok(storage
        .get_meta(COMPLETION_KEY)?
        .and_then(|raw| serde_json::from_str(&raw).ok()))
}

pub(crate) fn requires_repair(
    storage: &Storage,
    index_dir: &Path,
    manifest: Option<&GenManifest>,
) -> Result<bool> {
    let Some(manifest) = manifest else {
        return Ok(false);
    };
    if manifest.dims != super::DIMS
        || manifest.scalar != super::SCALAR
        || manifest.m != super::CONNECTIVITY
        || !super::usearch_path(index_dir, &manifest.basename).is_file()
        || !super::ids_path(index_dir, &manifest.basename).is_file()
    {
        return Ok(true);
    }
    // Legacy watermarks predate the model marker. They use the fixed chunk
    // embedder, and acquire the marker on their next successful generation.
    Ok(completion(storage)?
        .filter(|c| c.generation == manifest.generation && !c.model.is_empty())
        .is_some_and(|c| c.model != current_model()))
}

/// Publish the watermark and the completion fence in the same SQLite write
/// transaction. The snapshot seq in the manifest still controls search replay;
/// the later seq below controls scheduling only.
pub(super) fn publish(storage: &Storage, manifest: &GenManifest) -> Result<()> {
    storage.with_connection(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let completion = Completion {
            generation: manifest.generation,
            seq: embedding_changes::latest_seq(&tx)?,
            clock: BootClock::now(),
            unix: regen::unix_now(),
            model: current_model(),
        };
        queries::set_meta(&tx, WATERMARK_KEY, &serde_json::to_string(manifest)?)?;
        queries::set_meta(&tx, COMPLETION_KEY, &serde_json::to_string(&completion)?)?;
        tx.commit()?;
        Ok(())
    })
}

pub(crate) fn automatic_due(
    storage: &Storage,
    manifest: Option<&GenManifest>,
    pending: usize,
    state: &mut regen::RegenState,
    floor: Duration,
    backoff: Option<Duration>,
    now: BootClock,
) -> Result<bool> {
    let Some(manifest) = manifest else {
        return Ok(regen::should_regen(false, 0, None, 1, floor, backoff));
    };
    if backoff.is_some_and(|left| !left.is_zero()) {
        return Ok(false);
    }
    let completion = completion(storage)?;
    // Another publisher may have advanced the watermark since the caller's
    // read. Let the next tick follow it before considering a new build.
    if completion
        .as_ref()
        .is_some_and(|c| c.generation > manifest.generation)
    {
        return Ok(false);
    }
    let completion = completion.filter(|c| c.generation == manifest.generation);
    let (elapsed, after) = if let Some(completion) = completion {
        state.last_regen_unix = completion.unix;
        let elapsed = now
            .since(&completion.clock)
            .unwrap_or_else(|| observed_rest(state, manifest.generation, &now));
        (Some(elapsed), completion.seq)
    } else if state.last_regen_unix > 0 {
        (
            Some(observed_rest(state, manifest.generation, &now)),
            manifest.seq,
        )
    } else {
        (None, manifest.seq)
    };
    if !regen::should_regen(true, pending, elapsed, state.threshold, floor, backoff) {
        return Ok(false);
    }
    // A backlog accumulated during the prior build remains searchable, but
    // cannot trigger another build on its own, even after the rest expires.
    storage.with_connection(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM embedding_changes WHERE seq>?1 AND kind=0)",
            [after],
            |row| row.get(0),
        )?)
    })
}

fn observed_rest(state: &mut regen::RegenState, generation: u64, now: &BootClock) -> Duration {
    if state.legacy_rest_generation != generation {
        state.legacy_rest_generation = generation;
        state.legacy_rest = None;
    }
    let started = state.legacy_rest.get_or_insert_with(|| now.clone());
    now.since(started).unwrap_or_else(|| {
        *started = now.clone();
        Duration::ZERO
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(boot: &str, secs: u64) -> BootClock {
        BootClock {
            boot: boot.into(),
            secs,
        }
    }

    fn manifest(count: usize) -> GenManifest {
        GenManifest {
            generation: 1,
            basename: "chunks-g1".into(),
            count,
            dims: super::super::DIMS,
            scalar: "f16".into(),
            m: super::super::CONNECTIVITY,
            seq: 0,
            usearch_blake3: String::new(),
            ids_blake3: String::new(),
        }
    }

    #[test]
    fn rest_clock_ignores_wall_jumps_and_survives_restarts() {
        let storage = Storage::open_memory().unwrap();
        let manifest = manifest(500);
        publish(&storage, &manifest).unwrap();
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO embedding_changes(kind,id,invalidate) VALUES(0,'fresh',0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let mut state = regen::RegenState {
            threshold: 1,
            ..Default::default()
        };
        let floor = Duration::from_secs(14_400);
        for wall in [10, 999_999_999_999] {
            let done = Completion {
                generation: 1,
                seq: 0,
                clock: clock("boot", 20_000),
                unix: wall,
                model: current_model(),
            };
            storage
                .set_meta(COMPLETION_KEY, &serde_json::to_string(&done).unwrap())
                .unwrap();
            assert!(!automatic_due(
                &storage,
                Some(&manifest),
                1,
                &mut state,
                floor,
                None,
                clock("boot", 20_001)
            )
            .unwrap());
            assert!(!automatic_due(
                &storage,
                Some(&manifest),
                1,
                &mut state,
                floor,
                None,
                clock("boot", 34_399)
            )
            .unwrap());
            assert!(automatic_due(
                &storage,
                Some(&manifest),
                1,
                &mut state,
                floor,
                None,
                clock("boot", 34_400)
            )
            .unwrap());
            assert!(!automatic_due(
                &storage,
                Some(&manifest),
                1,
                &mut state,
                floor,
                None,
                clock("new boot", 5)
            )
            .unwrap());
            assert!(automatic_due(
                &storage,
                Some(&manifest),
                1,
                &mut state,
                floor,
                None,
                clock("new boot", 14_400)
            )
            .unwrap());
        }
    }

    fn simulate_days(days: usize, rows_per_day: usize, legacy: bool) -> usize {
        let initial = 2_097_440;
        let mut base = initial;
        let mut completed_rows = initial;
        let mut snapshot_rows = initial;
        let mut completion_minute = 0;
        let mut finish = None;
        let mut starts = 0;
        let floor = Duration::from_secs(if legacy {
            1_800
        } else {
            regen::DEFAULT_MIN_SECS
        });
        for minute in 0..days * 1_440 {
            let rows = initial + (minute * rows_per_day / 1_440);
            if finish == Some(minute) {
                base = snapshot_rows;
                completed_rows = rows;
                completion_minute = minute;
                finish = None;
            }
            if finish.is_some() {
                continue;
            }
            let pending = rows - base;
            let threshold = if legacy {
                10_000
            } else {
                default_threshold(base)
            };
            let elapsed = Duration::from_secs(((minute - completion_minute) * 60) as u64);
            if (legacy || rows > completed_rows)
                && regen::should_regen(true, pending, Some(elapsed), threshold, floor, None)
            {
                starts += 1;
                snapshot_rows = rows;
                finish = Some(minute + 150);
            }
        }
        starts
    }

    #[test]
    fn busy_day_rebuild_counts_use_the_finished_build_rest() {
        let old = simulate_days(7, 40_000, true);
        let new = simulate_days(7, 40_000, false);
        eprintln!(
            "40k/day, 7 days: old={old} new={new}; first-day old={} new={}",
            simulate_days(1, 40_000, true),
            simulate_days(1, 40_000, false)
        );
        assert_eq!(old, 27);
        assert_eq!(new, 6);
        assert_eq!(simulate_days(1, 40_000, true), 3);
        assert_eq!(simulate_days(1, 40_000, false), 1);
        assert_eq!(default_threshold(2_097_440), 38_136);
        assert_eq!(default_threshold(500), 10);
        assert_eq!(default_threshold(5_000), 91);
        let old = simulate_days(7, 86_900, true);
        let new = simulate_days(7, 86_900, false);
        eprintln!("86.9k/day extrapolated, 7 days: old={old} new={new}");
        assert_eq!((old, new), (56, 14));
    }
}

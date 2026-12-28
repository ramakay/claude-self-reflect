//! The provenance coverage block of `status`.
//!
//! The exact counts are two table scans (the span join and the receipt join),
//! about 6 s on a 980k-chunk store. The daemon measures them every 12 hours and stores
//! the result in `meta`; every status read that is not `--deep` serves that row
//! (or reports it unavailable) and prints its age on stderr, and `--deep`
//! measures live. The JSON keys are the same in every mode.

use anyhow::Result;
use serde::Serialize;

use super::{ArtifactTierCounts, ProvenanceCoverageStatus};
use crate::storage::Storage;

/// `meta` row holding the daemon's last [`ProvenanceCache`] measurement.
pub const PROVENANCE_CACHE_META_KEY: &str = "status_provenance_cache_v1";

/// What the cached read prints, measured by the daemon so a status refresh
/// never scans `chunks` or the receipt tables.
#[derive(Serialize, serde::Deserialize, Debug, PartialEq)]
struct ProvenanceCache {
    chunks_with_spans: i64,
    chunks_unknown: i64,
    chunks_total: i64,
    tool_result_share_mean: Option<f64>,
    source_missing: i64,
    source_unparsed: i64,
    source_unmatched: i64,
    measured_at: String,
}

/// Above this many chunks the periodic measurement gives no mean tool share, and `--deep` does: it
/// stands in the chunk's own row, behind its text, so the mean of all reads the whole table.
const MEAN_UP_TO: i64 = 100_000;

/// Measure the provenance coverage and store it in `meta` (daemon only; a
/// read-only handle measures and stores nothing). The counts go over whole
/// indexes, which is why status reads this row instead. `from` reads them: the
/// store itself, or a read-only handle of its file.
pub fn refresh_provenance_cache(storage: &Storage, from: &Storage) -> Result<()> {
    refresh_with_mean_up_to(storage, from, MEAN_UP_TO)
}

pub(super) fn refresh_with_mean_up_to(
    storage: &Storage,
    from: &Storage,
    mean_up_to: i64,
) -> Result<()> {
    let count = |sql: &str| -> Result<i64> {
        from.with_connection(|conn| Ok(conn.query_row(sql, [], |r| r.get(0))?))
    };
    let chunks_total = count("SELECT COUNT(*) FROM chunks")?;
    let chunks_unknown = count("SELECT COUNT(*) FROM chunks WHERE min_trust = 0")?;
    let chunks_with_spans = count(
        "SELECT COUNT(*) FROM chunks c
         WHERE EXISTS (SELECT 1 FROM chunk_spans s WHERE s.chunk_id = c.id)",
    )?;
    let tool_result_share_mean = if chunks_total <= mean_up_to {
        from.provenance_coverage()?.3
    } else {
        None
    };
    let [source_missing, source_unparsed, source_unmatched] = from.provenance_failure_counts()?;
    let cache = ProvenanceCache {
        chunks_with_spans,
        chunks_unknown,
        chunks_total,
        tool_result_share_mean,
        source_missing,
        source_unparsed,
        source_unmatched,
        measured_at: chrono::Utc::now().to_rfc3339(),
    };
    if !storage.with_connection(|conn| Ok(conn.is_readonly("main")?))? {
        storage.set_meta(PROVENANCE_CACHE_META_KEY, &serde_json::to_string(&cache)?)?;
    }
    Ok(())
}

/// How old the daemon's provenance measurement may be before status stops
/// serving it. The daemon refreshes after 12 hours, so a day-old row means the refresh
/// is failing while imports go on, and old counts would read as current.
const PROVENANCE_CACHE_MAX_AGE_HOURS: i64 = 24;

/// A single metadata read decides whether the daemon needs a fresh scan.
pub(crate) fn provenance_refresh_due(storage: &Storage) -> Result<bool> {
    let row = storage.get_meta(PROVENANCE_CACHE_META_KEY)?;
    Ok(parse_cache_at(row.as_deref(), chrono::Utc::now())
        .is_none_or(|(_, age)| age >= chrono::Duration::hours(12)))
}

/// Where a report's provenance counts came from. Not part of the JSON: the
/// report keeps its key set, and the age is printed on stderr by `handle`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum ProvenanceBasis {
    /// Measured by this call (`--deep`), or not measured at all (compact).
    #[default]
    Live,
    /// The daemon's stored measurement, however old.
    Stored { measured_at: String, age_secs: i64 },
    /// No usable stored measurement and no live scan was asked for.
    Unavailable,
}

impl ProvenanceBasis {
    /// The one stderr line that says where the counts came from, if any.
    pub fn note(&self) -> Option<String> {
        match self {
            ProvenanceBasis::Live => None,
            ProvenanceBasis::Stored {
                measured_at,
                age_secs,
            } => Some(format!(
                "provenance_coverage: stored measurement from {measured_at}, {age_secs} s old; `status --deep` measures it now"
            )),
            ProvenanceBasis::Unavailable => Some(
                "provenance_coverage: unavailable (the daemon has not stored a measurement); `status --deep` measures it now"
                    .to_string(),
            ),
        }
    }
}

/// The daemon's last measurement and its age in seconds, whatever the age, or
/// `None` when there is none, it does not parse, or `measured_at` is in the
/// future. No artifact histogram.
fn stored_coverage_at(
    storage: &Storage,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<(ProvenanceCoverageStatus, chrono::Duration)> {
    let row = storage.get_meta(PROVENANCE_CACHE_META_KEY).ok().flatten();
    let (cache, age) = parse_cache_at(row.as_deref(), now)?;
    let status = ProvenanceCoverageStatus {
        chunks_with_spans: cache.chunks_with_spans,
        chunks_unknown: cache.chunks_unknown,
        chunks_total: cache.chunks_total,
        tool_result_share_mean: cache.tool_result_share_mean,
        source_missing: cache.source_missing,
        source_unparsed: cache.source_unparsed,
        source_unmatched: cache.source_unmatched,
        artifacts: Vec::new(),
        basis: ProvenanceBasis::Stored {
            measured_at: cache.measured_at,
            age_secs: age.num_seconds(),
        },
    };
    Some((status, age))
}

fn parse_cache_at(
    row: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<(ProvenanceCache, chrono::Duration)> {
    let cache = serde_json::from_str::<ProvenanceCache>(row?).ok()?;
    let age = chrono::DateTime::parse_from_rfc3339(&cache.measured_at)
        .map(|at| now.signed_duration_since(at))
        .ok()
        .filter(|age| *age >= chrono::Duration::zero())?;
    Some((cache, age))
}

/// The compact line's coverage: the daemon's last measurement, or the empty
/// block (no `prov` segment) when there is none, when it is older than
/// [`PROVENANCE_CACHE_MAX_AGE_HOURS`], or when it is not servable.
pub(super) fn cached_provenance_coverage(storage: &Storage) -> ProvenanceCoverageStatus {
    stored_coverage_at(storage, chrono::Utc::now())
        .filter(|(_, age)| *age <= chrono::Duration::hours(PROVENANCE_CACHE_MAX_AGE_HOURS))
        .map(|(status, _)| status)
        .unwrap_or_default()
}

/// The full report's coverage. `--deep` measures live (exact counts). Without
/// it the daemon's last measurement is served whatever its age, and the age is
/// printed; with none, the block is empty and marked unavailable. Status never
/// scans `chunks` or the receipts unless asked, so a stopped daemon cannot make
/// it slow. The per-family artifact histogram reads small tables and is always
/// live.
pub(super) fn full_provenance_coverage(storage: &Storage, deep: bool) -> ProvenanceCoverageStatus {
    full_coverage_at(storage, deep, chrono::Utc::now())
}

fn full_coverage_at(
    storage: &Storage,
    deep: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> ProvenanceCoverageStatus {
    if deep {
        return gather_provenance_coverage(storage);
    }
    let served = stored_coverage_at(storage, now)
        .map(|(status, _)| status)
        .unwrap_or_else(|| ProvenanceCoverageStatus {
            basis: ProvenanceBasis::Unavailable,
            ..Default::default()
        });
    ProvenanceCoverageStatus {
        artifacts: artifact_tier_counts(storage),
        ..served
    }
}

fn artifact_tier_counts(storage: &Storage) -> Vec<ArtifactTierCounts> {
    storage
        .artifact_tier_histograms()
        .map(|rows| {
            rows.into_iter()
                .map(|(kind, c)| ArtifactTierCounts {
                    kind: kind.as_str().to_string(),
                    unknown: c[0],
                    external: c[1],
                    trusted_tool: c[2],
                    user_history: c[3],
                    user_confirmed: c[4],
                    system: c[5],
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The live provenance coverage block: scans every chunk and every receipt, so
/// only `--deep` reaches it.
fn gather_provenance_coverage(storage: &Storage) -> ProvenanceCoverageStatus {
    let [source_missing, source_unparsed, source_unmatched] =
        storage.provenance_failure_counts().unwrap_or_default();
    let artifacts = artifact_tier_counts(storage);
    storage
        .provenance_coverage()
        .map(
            |(chunks_with_spans, chunks_unknown, chunks_total, tool_result_share_mean)| {
                ProvenanceCoverageStatus {
                    chunks_with_spans,
                    chunks_unknown,
                    chunks_total,
                    tool_result_share_mean,
                    source_missing,
                    source_unparsed,
                    artifacts: artifacts.clone(),
                    source_unmatched,
                    basis: ProvenanceBasis::Live,
                }
            },
        )
        .unwrap_or_default()
}

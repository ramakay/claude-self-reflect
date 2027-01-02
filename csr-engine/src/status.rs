//! Status subcommand — fast system health check without EmbeddingEngine.
//!
//! `csr-engine status`            — JSON output (for tooling)
//! `csr-engine status --compact`  — One-line for statusline

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::import;
use crate::storage::Storage;

#[path = "dream_state.rs"]
pub(crate) mod dream_state;

#[path = "status/legacy_index.rs"]
mod legacy_index;
use legacy_index::legacy_index_status;
pub use legacy_index::LegacyIndexStatus;
#[path = "status/message_parts.rs"]
mod message_parts;

/// Status data gathered from SQLite and disk.
#[derive(Serialize)]
pub struct StatusReport {
    pub conversations: usize,
    pub projects: usize,
    pub chunks: usize,
    pub reflections: usize,
    pub imported_files: usize,
    pub total_jsonl_files: usize,
    pub import_percent: f64,
    /// Backward-compatible sum of the two split suppression counters below.
    pub csr_self_suppressed: i64,
    pub csr_tool_blocks_suppressed: i64,
    pub csr_hook_wrappers_scrubbed: i64,
    pub skill_bodies_suppressed: i64,
    /// Why the code-graph drain last failed (it lists projects that failed or a
    /// lock that cannot be opened); `None` while it runs clean.
    pub graph_drain_error: Option<String>,
    /// Credentials redacted from imported text before chunking. Counts only.
    pub secrets_redacted: SecretsRedactedStatus,
    pub secret_sweep: crate::secret_sweep::SweepStatus,
    /// The transcript mirror, read from its state table (no directory walk).
    pub mirror: MirrorStatus,
    /// The code map: what it holds and how stale it is. Read from its own
    /// tables; left at the default on `--compact`, which never reads it.
    pub codemap: CodemapStatusBlock,
    /// Conversations stored before the secret scrubber: placed, or waiting to be.
    pub legacy_frontier: LegacyFrontierStatus,
    /// Prompts typed while Claude was busy, which a transcript holds only as an
    /// attachment: how many are indexed.
    pub queued_prompts: QueuedPromptsStatus,
    /// Which index serves chunk kNN, and how the daemon keeps a generation's
    /// exact-scan delta bounded (rows, last regeneration, last error).
    pub vector_generation: VectorGenerationStatus,
    pub contamination: ContaminationStatus,
    /// Cached memory-health measurements and the current binary's canary.
    /// See [`MemoryHealthStatus`].
    pub memory_health: MemoryHealthStatus,
    pub provenance_coverage: ProvenanceCoverageStatus,
    pub enrichment: EnrichmentBreakdown,
    pub narratives: NarrativeStatus,
    pub story: serde_json::Value,
    pub ratification: RatificationStatus,
    pub newest_chunk: Option<String>,
    pub db_size_bytes: u64,
    pub legacy_index: Option<LegacyIndexStatus>,
    pub message_parts: Option<message_parts::MessagePartsStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline_ready: Option<String>,
    pub db_path: String,
    /// None until an integrity verdict has been cached or --deep has scanned.
    pub healthy: Option<bool>,
    /// `chunks_fts` rowids whose chunk is gone, counted with that verdict.
    pub fts_dangling_rowids: Option<u64>,
    /// True when any live `mcp_stdio` process in [`stale_processes`] is
    /// running a superseded binary. Derived from the run registry (one
    /// record per process — see `binary_identity`), not a single
    /// last-writer-wins stamp, so it reflects every live session rather
    /// than only the most recently started one. Says nothing about any
    /// particular session, so it stays out of the statusline.
    pub mcp_binary_stale: bool,
    /// Every live process (`csr-engine daemon` or an `mcp_stdio` server)
    /// whose recorded exe identity differs from the binary on disk right
    /// now — i.e. still running a build an install has since superseded —
    /// and, in the full report, the `companion_pane` and `companion_serve`
    /// processes whose mapped executable is not the one on disk (their start
    /// time is `"unknown"`). See `binary_identity::stale_processes` and
    /// `stale_report::stale_companions`.
    pub stale_processes: Vec<crate::binary_identity::StaleProcess>,
    /// Every live MCP server and what answers its vector calls: `daemon`,
    /// `in-process`, or `in-process (daemon unavailable)`; `null` for a
    /// server whose binary predates the field. See `search::vector_ipc`.
    pub mcp_servers: Vec<crate::binary_identity::McpServerPath>,
    /// Aux corpus coverage (session_registry vs chunks) — never injected into search.
    pub aux: AuxStatus,
    /// Native memory-file spine (`~/.claude/projects/*/memory/*.md`) — metadata
    /// only; bodies are never embedded or injected. See `gather_memory_registry`.
    pub memory_registry: MemoryRegistryStatus,
    /// v10 "dreaming" summary (`crate::dream`) — actual `dreams_v1` output,
    /// recent corrections, compatibility verdict totals, and demotions.
    pub dream: DreamStatus,
    /// The background daemon: whether a process holds its lock right now.
    pub daemon: DaemonStatus,
    /// Journal v3 Phase 1.5 "dream threads" summary (`crate::dream::threads`)
    /// — night-pass propose-verify extraction. See `gather_dream_threads`.
    pub dream_threads: DreamThreadStatus,
    /// Latest chronological trained re-ranker gate and runtime activation.
    pub trained_rerank: TrainedRerankStatus,
    /// Dream backfill pipeline (`.plans/dream-backfill-design.md`) — stage
    /// cursors, adjudication spend/discard rate, and drain queue depth.
    /// See `gather_backfill`.
    pub backfill: BackfillStatus,
    pub dreaming: Option<DreamingView>,
    /// Codex-rollout timestamp restamp + harness-strip re-import receipts.
    /// See [`CodexBackfillStatus`].
    pub codex_backfill: CodexBackfillStatus,
    /// Watcher busy-retry backoff + daemon catch-up sweep receipts (gap-G1).
    /// See [`ImportWatcherStatus`].
    pub import_watcher: ImportWatcherStatus,
    /// A maintenance run (`backfill scrub`) holding the database right now:
    /// imports wait or skip until it ends. See `crate::maintenance`.
    pub maintenance: Option<crate::maintenance::MaintenanceHolder>,
}

/// Receipts for the watcher's `database is locked` retry backoff
/// (`import::watcher::process_batch`) and the daemon's idle-gated
/// reconciliation sweep (`import::catchup::catchup_sweep`). Every field is
/// `None` — reported as unknown, not zero — until the corresponding
/// mechanism has actually run at least once; a real zero and "never ran" are
/// different facts and collapsing them hid gap-G1 in the first place.
#[derive(Serialize, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportWatcherStatus {
    /// Cumulative busy-retry attempts across every watcher batch
    /// (`watcher::BUSY_RETRIES_COUNTER`).
    pub watcher_import_busy_retries: Option<i64>,
    /// Cumulative files the watcher gave up on after exhausting the backoff
    /// schedule (`watcher::BUSY_GAVE_UP_COUNTER`).
    pub watcher_import_busy_gave_up: Option<i64>,
    /// Cumulative files the daemon's catch-up sweep re-imported
    /// (`catchup::CATCHUP_REIMPORTED_COUNTER`).
    pub import_catchup_reimported: Option<i64>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct DreamingView {
    pub elapsed_secs: u64,
}

/// One `backfill_state` checkpoint row (design §3 "Crash safety /
/// idempotency"). Only the `adjudicate` stage writes one today — Stages
/// 0-3 are cheap, idempotent full-rescans with nothing to checkpoint.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct BackfillStageCursor {
    pub stage: String,
    pub project: String,
    /// Opaque, stage-owned JSON payload (`backfill_state.cursor`).
    pub cursor: Option<String>,
    pub updated_at: String,
}

/// Dream backfill status block (design §4 / §8 D11: "Status: `backfill`
/// block in `csr-engine status` (stage cursors, calls spent, discard rate,
/// backlog count, dreams queued, canary flag)").
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct BackfillStatus {
    pub stage_cursors: Vec<BackfillStageCursor>,
    /// Adjudication (`claude -p`) calls spent to date across every backfill
    /// run, from `narrative_usage` (`call_site = 'dream_backfill_adjudicate'`).
    pub calls_spent: i64,
    /// `backfill_discards` rows / (discards + ever-witnessed relations).
    /// `None` until at least one candidate has ever been adjudicated — a
    /// rate computed from a zero denominator would read as a real 0%,
    /// which is not the same as "no adjudication has happened yet".
    pub discard_rate: Option<f64>,
    /// Candidates still awaiting adjudication (`dream_relations` rows with
    /// `status = 'queued' AND tier = 'unverified'`) — the resumable backlog
    /// [`crate::dream::backfill::adjudicate::queue_depth`] reports.
    pub backlog: usize,
    /// Verified relations ready to drain right now (`status = 'queued' AND
    /// tier = 'witnessed'`) — cheap SQL only; unlike `dream backfill
    /// --report`, this deliberately does NOT also re-run the Queue U scan
    /// (`unfinished::scan_unfinished`) on every `status` call, since that
    /// scan's cosine/tau-fit work is too heavy for a call meant to stay
    /// fast without an `EmbeddingEngine` — see this module's own doc.
    pub dreams_queued: usize,
    /// D5's canary: the last adjudication run's UNRELATED rate landed
    /// outside the healthy 10-40% band. `false` when no run has ever
    /// recorded a verdict.
    pub adjudicator_suspect: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct TrainedRerankStatus {
    pub requested: bool,
    pub active: bool,
    pub feature_schema: i64,
    pub model_id: Option<String>,
    pub active_model_id: Option<String>,
    pub gate_status: String,
    pub gate_reason: String,
    pub baseline_ndcg5: Option<f64>,
    pub trained_ndcg5: Option<f64>,
    pub baseline_mrr: Option<f64>,
    pub trained_mrr: Option<f64>,
    pub curated_baseline_score: Option<f64>,
    pub curated_trained_score: Option<f64>,
    pub curated_case_count: i64,
    pub curated_veto_epsilon: f64,
    pub train_impressions: i64,
    pub train_rows: i64,
    pub eval_impressions: i64,
    pub eval_rows: i64,
    pub eval_clusters: i64,
    pub cluster_wins: i64,
    pub cluster_losses: i64,
    pub cluster_ties: i64,
    pub cluster_receipts: Vec<crate::storage::trained_rerank::GateClusterReceipt>,
    pub cutoff_ts: Option<String>,
    pub train_window: Option<[String; 2]>,
    pub eval_window: Option<[String; 2]>,
    pub trained_at: Option<String>,
    pub model_age_days: Option<f64>,
}

/// Totals by verdict kind across every `witness_verdicts` event ever
/// recorded (not latest-per-witness — see
/// `storage::witness_verdicts::event_totals_by_verdict`).
#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct DreamVerdictTotals {
    pub obsolete: i64,
    pub superseded: i64,
    pub reinstated: i64,
}

mod suppressed;
pub use suppressed::{LegacyFrontierStatus, SecretsRedactedStatus};

#[path = "status/vector_generation.rs"]
mod vector_generation;
pub use vector_generation::VectorGenerationStatus;

/// Prompts the person typed while Claude was busy. A transcript holds each only
/// as a `queued_command` attachment; import indexes the human ones as chunk rows
/// of their own, and a backfill reads the transcripts imported before.
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub struct QueuedPromptsStatus {
    /// Prompts with chunk rows. On 2026-10-14 the corpus held about 531 human
    /// ones in 397 transcripts, so a finished backfill lands near that number
    /// (a prompt whose text also has a user row is not counted).
    pub indexed: i64,
    /// Conversations whose transcript has been read.
    pub scanned: i64,
    /// Imported conversations the backfill has not read yet.
    pub pending: i64,
}

impl QueuedPromptsStatus {
    pub fn read(storage: &Storage) -> Self {
        let counts = storage.queued_prompt_counts().unwrap_or_default();
        Self {
            indexed: counts.indexed,
            scanned: counts.scanned,
            pending: counts.pending,
        }
    }
}

/// The transcript mirror's footprint, summed from the `transcript_mirror`
/// state table. Never walks the mirror directory.
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct MirrorStatus {
    pub agent_capture: serde_json::Value,
    pub files: i64,
    pub source_bytes: i64,
    pub zst_bytes: i64,
    /// `source_bytes / zst_bytes`; 0 while the mirror is empty.
    pub ratio: f64,
    pub sealed: i64,
    pub sources_gone: i64,
    pub errors: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub last_sync: Option<String>,
    /// `CSR_NO_MIRROR=1` is set in the reporting process.
    pub disabled: bool,
}

impl MirrorStatus {
    fn read(storage: &Storage) -> Self {
        let totals = storage.mirror_totals().unwrap_or_default();
        let ratio = if totals.zst_bytes > 0 {
            ((totals.source_bytes as f64 / totals.zst_bytes as f64) * 100.0).round() / 100.0
        } else {
            0.0
        };
        Self {
            agent_capture: crate::bridge::runs::counts(storage),
            files: totals.files,
            source_bytes: totals.source_bytes,
            zst_bytes: totals.zst_bytes,
            ratio,
            sealed: totals.sealed,
            sources_gone: totals.sources_gone,
            errors: storage
                .get_meta_counter(crate::storage::transcript_mirror::MIRROR_ERRORS_KEY)
                .ok()
                .flatten()
                .unwrap_or(0),
            last_error: storage
                .get_meta(crate::storage::transcript_mirror::MIRROR_LAST_ERROR_KEY)
                .ok()
                .flatten(),
            last_sync: storage
                .get_meta(crate::storage::transcript_mirror::MIRROR_LAST_SYNC_KEY)
                .ok()
                .flatten(),
            disabled: crate::mirror::mirror_disabled(),
        }
    }

    pub fn for_cli(storage: &Storage) -> Self {
        Self::read(storage)
    }
}

/// What the code map holds and how stale it is, from [`crate::codemap::status_report`].
/// Read-only; a database without the code map tables reads as the default.
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct CodemapStatusBlock {
    /// The code map tables exist.
    pub initialised: bool,
    /// `CSR_NO_CODEMAP=1` is set in the reporting process.
    pub disabled: bool,
    /// Enabled (not removed) repos.
    pub repos: i64,
    pub views: i64,
    pub view_file_pairs: i64,
    pub unique_blobs: i64,
    pub defs: i64,
    /// Paths waiting for a partial rescan.
    pub queue_depth: i64,
    /// Views that hit the per-view file cap.
    pub views_truncated: i64,
    /// Views whose last scan did not end `ok`.
    pub views_in_error: i64,
    /// Enabled repos the daemon has not polled yet.
    pub repos_never_polled: i64,
    /// Seconds since the least recently polled enabled repo was polled.
    pub poll_lag_secs: Option<i64>,
    /// Seconds since the least recently scanned view was scanned.
    pub scan_lag_secs: Option<i64>,
    /// Repos the daemon leaves alone, with the reason (`protected-folder: mapped
    /// by session only`, `idle > <N>h`, `cap <N>`, `CSR_NO_CODEMAP`).
    pub skipped: Vec<crate::codemap::status::SkippedRepo>,
}

impl CodemapStatusBlock {
    fn read(storage: &Storage) -> Self {
        storage
            .with_connection(crate::codemap::status_report)
            .ok()
            .map(|report| Self::from_report(&report, chrono::Utc::now().timestamp()))
            .unwrap_or_default()
    }

    /// Fold a full report into the block. `now` is epoch seconds.
    pub(crate) fn from_report(report: &crate::codemap::CodemapStatus, now: i64) -> Self {
        if !report.initialised {
            return Self {
                disabled: report.disabled,
                ..Self::default()
            };
        }
        let enabled: Vec<_> = report.repos.iter().filter(|r| r.enabled).collect();
        let oldest_poll = enabled.iter().filter_map(|r| r.last_poll_at).min();
        let oldest_scan = report
            .repos
            .iter()
            .flat_map(|r| r.views.iter())
            .filter_map(|v| v.scanned_at)
            .min();
        Self {
            initialised: true,
            disabled: report.disabled,
            repos: enabled.len() as i64,
            views: report.totals.views,
            view_file_pairs: report.totals.view_file_pairs,
            unique_blobs: report.totals.unique_blobs,
            defs: report.totals.defs,
            queue_depth: report.totals.queue_depth,
            views_truncated: report.totals.truncated_views,
            views_in_error: report
                .repos
                .iter()
                .flat_map(|r| r.views.iter())
                .filter(|v| v.status != "ok")
                .count() as i64,
            repos_never_polled: enabled.iter().filter(|r| r.last_poll_at.is_none()).count() as i64,
            poll_lag_secs: oldest_poll.map(|t| (now - t).max(0)),
            scan_lag_secs: oldest_scan.map(|t| (now - t).max(0)),
            skipped: report.skipped.clone(),
        }
    }

    /// Plain-text lines for the human outputs. Empty when the code map has
    /// never been filled and is not switched off.
    fn text_lines(&self) -> Vec<String> {
        if !self.initialised {
            return if self.disabled {
                vec!["Code map: off (CSR_NO_CODEMAP=1)".to_string()]
            } else {
                Vec::new()
            };
        }
        let lag = |secs: Option<i64>| secs.map_or("n/a".to_string(), |s| format!("{s}s"));
        let off = if self.disabled {
            " [off: CSR_NO_CODEMAP=1]"
        } else {
            ""
        };
        let mut lines = vec![
            format!(
                "Code map: {} repos, {} views, {} view-file pairs, {} unique blobs, {} defs{off}",
                self.repos, self.views, self.view_file_pairs, self.unique_blobs, self.defs
            ),
            format!(
                "Queue {}, truncated views {}, views in error {}, repos never polled {}",
                self.queue_depth,
                self.views_truncated,
                self.views_in_error,
                self.repos_never_polled
            ),
            format!(
                "Freshness lag: oldest poll {}, oldest scan {}",
                lag(self.poll_lag_secs),
                lag(self.scan_lag_secs)
            ),
        ];
        // One line per reason, in the order the report lists them, with at most
        // three paths named; `codemap status` lists them all.
        let mut reasons: Vec<&str> = Vec::new();
        for k in &self.skipped {
            if !reasons.contains(&k.reason.as_str()) {
                reasons.push(k.reason.as_str());
            }
        }
        for reason in reasons {
            let paths: Vec<&str> = self
                .skipped
                .iter()
                .filter(|k| k.reason == reason)
                .map(|k| k.path.as_str())
                .collect();
            let more = paths.len().saturating_sub(3);
            let named = paths[..paths.len() - more].join(", ");
            let tail = if more > 0 {
                format!(", +{more} more")
            } else {
                String::new()
            };
            lines.push(format!("Skipped {} ({reason}): {named}{tail}", paths.len()));
        }
        lines
    }
}

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct ContaminationStatus {
    /// Conversations holding CSR text the detector labels.
    pub conversations: usize,
    /// Chunks labeled `[CSR text]` in search and skipped by hook injection.
    /// They are kept as they were written; nothing is removed.
    pub chunks: usize,
    pub total_conversations: usize,
    pub pct: f64,
    pub last_measured: Option<String>,
}

impl From<crate::storage::ContaminationMeasurement> for ContaminationStatus {
    fn from(measurement: crate::storage::ContaminationMeasurement) -> Self {
        Self {
            conversations: measurement.conversations,
            chunks: measurement.chunks,
            total_conversations: measurement.total_conversations,
            pct: measurement.pct,
            last_measured: Some(measurement.last_measured),
        }
    }
}

/// A measurement older than this is reported `stale` in the JSON. It never
/// raises the chip and never turns a stored result green.
const MEMORY_HEALTH_STALE_HOURS: i64 = 2 * crate::health::HEALTH_INTERVAL_HOURS;

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct MemoryCanaryStatus {
    /// Evaluated now, for the running binary: pure and database-free.
    pub passed: bool,
    pub detail: String,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct MemoryProbeStatus {
    /// `not_run`, `green`, `amber`, `red` or `abstain`: the latest COMPLETED
    /// probe. An errored attempt is `last_error`, never a state here.
    pub state: String,
    pub hits: Option<usize>,
    pub n: Option<usize>,
    pub invalidated: Option<usize>,
    pub sample_id: Option<String>,
    pub at: Option<String>,
    /// The last completed measurement is older than twelve hours.
    pub stale: bool,
    pub misses: Vec<crate::health::ProbeMiss>,
    pub last_error: Option<crate::health::ProbeReport>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct MemoryDuplicateStatus {
    /// `unavailable` until a measurement has run, then `measured`.
    pub state: String,
    /// Report only: never a warning.
    pub report: Option<crate::health::DuplicateReport>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct MemoryHealthStatus {
    pub canary: MemoryCanaryStatus,
    pub probe: MemoryProbeStatus,
    pub duplicates: MemoryDuplicateStatus,
    pub last_attempt_at: Option<String>,
    pub config: Option<String>,
    /// The compact-chip text when a memory warning is raised, else null.
    pub warning: Option<String>,
}

impl MemoryHealthStatus {
    /// Build the view from cached health meta and a canary verdict. Reads
    /// nothing else: no search, no embedding, no scan.
    pub fn from_cache(
        snapshot: &crate::health::HealthSnapshot,
        canary_passed: bool,
        canary_detail: String,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        let state = &snapshot.state;
        let probe = state.probe.as_ref();
        let stale = probe
            .and_then(|p| chrono::DateTime::parse_from_rfc3339(&p.at).ok())
            .is_some_and(|at| {
                now - at.with_timezone(&chrono::Utc)
                    >= chrono::Duration::hours(MEMORY_HEALTH_STALE_HOURS)
            });
        let probe_status = MemoryProbeStatus {
            state: probe.map_or("not_run", |p| p.grade.as_str()).to_string(),
            hits: probe.map(|p| p.hits),
            n: probe.map(|p| p.n),
            invalidated: probe.map(|p| p.invalidated),
            sample_id: probe.and_then(|p| p.sample_id.clone()),
            at: probe.map(|p| p.at.clone()),
            stale,
            misses: probe
                .map(|p| {
                    p.misses
                        .iter()
                        .take(crate::health::MISSES_PER_RUN)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            last_error: state.last_probe_error.clone(),
        };
        let mut status = Self {
            canary: MemoryCanaryStatus {
                passed: canary_passed,
                detail: canary_detail,
            },
            probe: probe_status,
            duplicates: MemoryDuplicateStatus {
                state: if state.duplicates.is_some() {
                    "measured"
                } else {
                    "unavailable"
                }
                .to_string(),
                report: state.duplicates.clone(),
            },
            last_attempt_at: state.last_attempt_at.clone(),
            config: state.config.clone(),
            warning: None,
        };
        status.warning = status.chip_text();
        status
    }

    /// The only two causes of a memory chip: the current canary fails, or the
    /// latest completed probe is red on at least ten cases and is not stale.
    /// Amber, abstain, unavailable, duplicates and a result older than
    /// [`MEMORY_HEALTH_STALE_HOURS`] never raise it: a red nobody has
    /// re-measured (the daemon loop is off, or stopped) must not warn forever.
    /// The JSON still reports it, as `stale`.
    fn chip_text(&self) -> Option<String> {
        let canary = (!self.canary.passed).then(|| "canary".to_string());
        let recall = (self.probe.state == "red"
            && !self.probe.stale
            && self
                .probe
                .n
                .is_some_and(|n| n >= crate::health::probe::SAMPLE_MIN))
        .then(|| {
            format!(
                "recall {}/{}",
                self.probe.hits.unwrap_or(0),
                self.probe.n.unwrap_or(0)
            )
        });
        let parts: Vec<String> = canary.into_iter().chain(recall).collect();
        (!parts.is_empty()).then(|| format!("⚠ mem: {}", parts.join(" · ")))
    }
}

/// The cached view for a database that exists. A read failure is an empty
/// cache (not measured), never a healthy-looking one.
fn gather_memory_health(storage: Option<&Storage>) -> MemoryHealthStatus {
    let canary = crate::eval::contamination::emitter_canary();
    let snapshot = storage
        .and_then(|storage| crate::health::load_health(storage).ok())
        .unwrap_or_default();
    MemoryHealthStatus::from_cache(&snapshot, canary.passed, canary.detail, chrono::Utc::now())
}

#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub struct DreamCategoryTotals {
    pub unfinished: i64,
    pub strategy: i64,
    pub supersession: i64,
}

#[path = "status/aux_unimported.rs"]
mod aux_unimported;
#[path = "status/daemon_block.rs"]
mod daemon_block;
#[path = "status/import_ratio.rs"]
mod import_ratio;
use daemon_block::gather_daemon_for_db;
pub use daemon_block::DaemonStatus;

/// How far back the compact line counts dreams. A dream older than this is
/// history, not something the status line should present as current.
const RECENT_DREAM_DAYS: i64 = 7;

/// Dreams produced inside the last [`RECENT_DREAM_DAYS`] days, by where they
/// are stored. `dreams` (all time) counts only `dreams_v1`; the companion's
/// what-if dreamer writes `csr-companion/dreams.jsonl` instead, so a count
/// that read only the table sat frozen while the live dreamer ran.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct DreamRecent {
    pub window_days: i64,
    /// `dreams_v1` rows created inside the window.
    pub stored: i64,
    /// Distinct companion dreams (`dreams.jsonl`) inside the window.
    pub companion: i64,
}

impl Default for DreamRecent {
    fn default() -> Self {
        Self {
            window_days: RECENT_DREAM_DAYS,
            stored: 0,
            companion: 0,
        }
    }
}

impl DreamRecent {
    fn total(&self) -> i64 {
        self.stored + self.companion
    }
}

/// v10 "dreaming" summary block. `last_run` is the `created_at` timestamp of
/// the globally newest `witness_verdicts` event (`None` if `dream` has never
/// run). `demoted_symbols` is the count on the `Demote` channel right now —
/// see `storage::witness_verdicts::all_demoted_symbols`.
///
/// `last_daemon_run`/`next_due` are the DAEMON's own cadence bookkeeping
/// (`daemon::dream_cadence`) — deliberately separate from `last_run`: a
/// daemon cycle that runs and writes zero new events (re-running at an
/// unchanged HEAD) still counts as "the daemon acted" and moves cadence
/// forward, but would leave `last_run` frozen since no event was written.
#[derive(Serialize, Debug, PartialEq)]
pub struct DreamStatus {
    /// Whether daemon dreaming is enabled by configuration.
    pub daemon_enabled: bool,
    pub last_run: Option<String>,
    /// Backward-compatible alias for `verdict_events_total`.
    pub events_total: i64,
    pub verdict_events_total: i64,
    pub by_verdict: DreamVerdictTotals,
    pub dreams: DreamCategoryTotals,
    /// Dreams inside the last week, stored and companion; the compact line
    /// shows this, not the all-time `dreams`.
    pub dreams_recent: DreamRecent,
    pub corrections_7d: i64,
    pub demoted_symbols: i64,
    /// Durable witnesses for a first dream cycle; `null` when not counted (after the first run).
    pub witnesses_ledgered: Option<i64>,
    /// Evidence-backed conversations carrying a release-ancestry cache row.
    pub ancestry_cached_conversations: i64,
    /// RFC3339 timestamp of the daemon's last COMPLETED dream cycle. `None`
    /// if the daemon dream loop has never completed one (never started,
    /// disabled via `CSR_NO_DREAMING`, or still waiting on its first
    /// cadence/catch-up window).
    pub last_daemon_run: Option<String>,
    /// RFC3339 timestamp of the next expected daemon cycle
    /// (`last_daemon_run + interval`). `None` when `last_daemon_run` is
    /// `None` or `daemon_enabled` is false — the exact first-cycle timing
    /// depends on daemon process-start state a stateless status read doesn't
    /// have (see `daemon::dream_cadence::first_cycle_due_at`).
    pub next_due: Option<String>,
    /// Journal v4 P5 cadence, spend policy and delivery state.
    pub cadence: DreamCadenceStatus,
    pub effort: DreamEffortStatus,
    pub badge: DreamBadgeStatus,
    /// Spend across every dreaming call site to date. `None` when no usage
    /// row exists — never a zero, which would read as "dreaming is free".
    pub spend: Option<DreamSpendStatus>,
    pub server: DreamServerStatus,
}

/// Cadence state (locked decision 5): idle trigger plus nightly floor.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct DreamCadenceStatus {
    /// Idleness required before an idle-triggered pass may start.
    pub idle_threshold_secs: u64,
    /// Local hour of the guaranteed nightly floor pass.
    pub floor_hour: u32,
    /// Newest session/transcript write CSR has observed. `None` when neither
    /// `import_state` nor `session_registry` holds a parseable timestamp.
    pub last_activity: Option<String>,
    /// Whether the machine is quiet enough for an idle pass right now.
    /// `false` when `last_activity` is `None` — unobserved is not idle.
    pub idle_now: bool,
    /// Which trigger started the last COMPLETED pass — `"idle"`,
    /// `"nightly_floor"` or `"overdue"`. `None` before any pass has completed.
    pub last_trigger: Option<String>,
    /// Whether the nightly floor pass is currently owed.
    pub floor_due: bool,
    /// The floor pass is owed AND the machine has not been witnessed idle,
    /// so it is deferred rather than started underneath a live session. This
    /// is the overdue state: the pass is still owed and runs at the next idle
    /// window. `idle_now = false` includes "no activity has been observed at
    /// all" — unobserved is never read as quiet, so a machine CSR cannot see
    /// defers rather than assuming it is safe to start work.
    pub floor_deferred_awaiting_idle: bool,
}

/// Effort tier and budget (locked decisions 8 and 14).
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct DreamEffortStatus {
    pub tier: String,
    pub reasoning_effort: String,
    pub episodes_per_pass: usize,
    /// Model the night actor runs at for this tier, unless
    /// `CSR_DREAM_THREAD_MODEL` overrides it.
    pub model: String,
    /// Invocation cap a pass starting now would get.
    pub budget_cap: usize,
    /// The last completed pass's measured budget usage. `None` before any
    /// pass has recorded one.
    pub last_pass: Option<DreamBudgetUsage>,
    /// Budget left over in that last pass (`cap - used`). `None` when there
    /// is no recorded pass to subtract from.
    pub last_pass_remaining: Option<usize>,
    /// How many invalid `CSR_DREAM_EFFORT` values have been seen. `None`
    /// when the counter was never written (not the same as zero observed).
    pub invalid_values: Option<i64>,
    /// Tonight's durable spend ledger (locked decision 8 — the cap is per
    /// NIGHT). `used` is what passes have debited from `cap` tonight.
    /// `None` when the ledger could not be read — an unreadable ledger is
    /// not the same as a night with nothing spent.
    pub night: Option<DreamNightBudget>,
    /// Invocations that started and whose spend was never measured — open
    /// usage reservations. `None` when the table could not be read; a
    /// non-zero value is a known unknown, never rounded to zero spend.
    pub unaccounted_invocations: Option<i64>,
    /// How many usage-accounting writes have failed. `None` when the counter
    /// was never written (not the same as zero observed).
    pub accounting_failures: Option<i64>,
}

/// Tonight's invocation allowance and what is left of it.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct DreamNightBudget {
    /// The local-night bucket these numbers belong to.
    pub night: String,
    /// The nightly cap a pass starting now would draw from.
    pub cap: usize,
    /// Invocations already claimed tonight, from the durable ledger.
    pub used: usize,
    /// `cap - used`.
    pub remaining: usize,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Default)]
pub struct DreamBudgetUsage {
    pub cap: usize,
    pub used: usize,
    /// Candidates left for the next pass because the cap was reached.
    pub queued: usize,
}

impl DreamBudgetUsage {
    /// Budget still available in the last pass — a subtraction of two
    /// measured numbers, not an estimate.
    pub fn remaining(&self) -> usize {
        self.cap.saturating_sub(self.used)
    }
}

/// Statusline badge state (delivery channel (a)).
#[derive(Serialize, Debug, PartialEq, Eq, Default)]
pub struct DreamBadgeStatus {
    /// Dreams the journal page lists as active that the last pass measured
    /// as undelivered, minus those delivered since. `None` until a pass has measured a baseline — the
    /// statusline then shows no badge at all rather than a fabricated zero.
    pub unread: Option<i64>,
    /// When that baseline was measured.
    pub measured_at: Option<String>,
}

pub use crate::journal::composer::DreamSpendStatus;

/// The journal server (locked decision 7) — where it is and whether anything
/// answers there.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct DreamServerStatus {
    /// `None` when `CSR_NO_JOURNAL_SERVER` disables it.
    pub url: Option<String>,
    /// Whether a loopback TCP connect to the configured port succeeded just
    /// now. This proves something is listening there — it does not prove it
    /// is this binary's journal, so the field is named for what was
    /// measured.
    pub port_reachable: bool,
}

impl Default for DreamStatus {
    fn default() -> Self {
        Self {
            daemon_enabled: true,
            last_run: None,
            events_total: 0,
            verdict_events_total: 0,
            by_verdict: DreamVerdictTotals::default(),
            dreams: DreamCategoryTotals::default(),
            dreams_recent: DreamRecent::default(),
            corrections_7d: 0,
            demoted_symbols: 0,
            witnesses_ledgered: None,
            ancestry_cached_conversations: 0,
            last_daemon_run: None,
            next_due: None,
            cadence: DreamCadenceStatus {
                idle_threshold_secs: crate::daemon::dream_cadence::DEFAULT_IDLE_MINS * 60,
                floor_hour: crate::daemon::dream_cadence::DEFAULT_FLOOR_HOUR,
                last_activity: None,
                idle_now: false,
                last_trigger: None,
                floor_due: true,
                // Owed and not witnessed idle, but a machine that never
                // dreamed is overdue, and an overdue pass does not wait.
                floor_deferred_awaiting_idle: false,
            },
            effort: DreamEffortStatus::default(),
            badge: DreamBadgeStatus::default(),
            spend: None,
            server: DreamServerStatus {
                url: None,
                port_reachable: false,
            },
        }
    }
}

impl Default for DreamEffortStatus {
    fn default() -> Self {
        let tier = crate::dream::policy::effort_tier();
        Self {
            tier: tier.as_str().to_string(),
            reasoning_effort: tier.reasoning_effort().to_string(),
            episodes_per_pass: tier.episodes_per_pass(),
            model: crate::dream::threads::primary_thread_model(),
            budget_cap: crate::dream::policy::budget_cap(tier),
            last_pass: None,
            last_pass_remaining: None,
            invalid_values: None,
            night: Some(DreamNightBudget {
                night: crate::dream::policy::current_night_key(),
                cap: crate::dream::policy::budget_cap(tier),
                used: 0,
                remaining: crate::dream::policy::budget_cap(tier),
            }),
            unaccounted_invocations: None,
            accounting_failures: None,
        }
    }
}

/// Per-tier counts of stored (non-sentinel) `dream_threads` rows.
#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct DreamThreadTierCounts {
    pub verdict: i64,
    pub witnessed: i64,
    pub unverified: i64,
}

/// Journal v3 Phase 1.5 status block. `enabled` mirrors the
/// `CSR_DREAM_THREADS` opt-in gate (default off — this is a NEW spend
/// surface layered on the zero-LLM `dream` pass). `converged` is `None`
/// until a pass has ever completed; `Some(true)` means the last pass added
/// zero new rows (real threads or sentinels) — a frozen corpus costing zero
/// further spend, per `dream::threads`'s convergence-by-construction design.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct DreamThreadStatus {
    pub enabled: bool,
    pub total: i64,
    pub by_tier: DreamThreadTierCounts,
    pub last_run: Option<String>,
    pub converged: Option<bool>,
    /// The configured target model (`CSR_DREAM_THREAD_MODEL` override or the
    /// default) — see `dream::threads::primary_thread_model`.
    pub model: String,
    /// Whether a non-Claude night actor is configured via
    /// `CSR_NIGHT_ACTOR_CMD`.
    pub actor_cmd_configured: bool,
}

impl Default for DreamThreadStatus {
    fn default() -> Self {
        Self {
            enabled: crate::dream::threads::threads_enabled(),
            total: 0,
            by_tier: DreamThreadTierCounts::default(),
            last_run: None,
            converged: None,
            model: crate::dream::threads::primary_thread_model(),
            actor_cmd_configured: crate::dream::threads::night_actor_cmd_configured(),
        }
    }
}

#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct CoverageStats {
    pub sessions_seen: i64,
    pub sessions_imported: i64,
    pub gap: i64,
}

#[derive(Serialize, Default, Debug, PartialEq)]
pub struct ProvenanceCoverageStatus {
    pub chunks_with_spans: i64,
    pub chunks_unknown: i64,
    pub chunks_total: i64,
    pub tool_result_share_mean: Option<f64>,
    pub source_missing: i64,
    pub source_unparsed: i64,
    pub source_unmatched: i64,
    /// Per-family tier histogram over cached artifact floors. Empty only when
    /// the histogram query failed; a family with no rows still appears with
    /// zero counts so the Unknown share is visible rather than assumed.
    pub artifacts: Vec<ArtifactTierCounts>,
    /// Where the counts came from (live, the daemon's stored measurement with
    /// its age, or unavailable). Never serialized, so the JSON keys stay the
    /// same in every mode; `handle` prints it on stderr.
    #[serde(skip)]
    pub basis: ProvenanceBasis,
}

#[derive(Serialize, Default, Debug, PartialEq, Eq, Clone)]
pub struct ArtifactTierCounts {
    pub kind: String,
    pub unknown: i64,
    pub external: i64,
    pub trusted_tool: i64,
    pub user_history: i64,
    pub user_confirmed: i64,
    pub system: i64,
}

impl ArtifactTierCounts {
    pub fn total(&self) -> i64 {
        self.unknown
            + self.external
            + self.trusted_tool
            + self.user_history
            + self.user_confirmed
            + self.system
    }
}

#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct SchemaMissCounts {
    pub tasks: i64,
    pub plans: i64,
    pub history: i64,
}

/// Positive per-source corpus counts (v9.4 multi-source adapters).
/// `schema_misses` says what failed to parse; this says what actually landed.
#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct SourceCounts {
    pub plan_docs: i64,
    pub plan_chunks: i64,
    pub plan_unscoped_docs: i64,
    pub registry_sessions: i64,
    pub task_sessions_on_disk: usize,
    pub resolution_proposals: i64,
    pub resolution_verdicts: i64,
    pub resolution_verdicts_agent: i64,
    pub resolution_verdicts_user_confirmed: i64,
}

#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct AuxStatus {
    pub coverage: CoverageStats,
    pub file_history_sessions: usize,
    /// The one-time replay of Bash-written files into file history: `done`,
    /// `pending`, or `waiting_on_hook` (the installed PostToolUse hook does not
    /// record Bash, so file history lacks Bash edits; run `hook install --apply`).
    pub bash_file_history: &'static str,
    pub transcripts_unindexed: usize,
    /// Settled transcripts on disk the importer never recorded (see `status/aux_unimported.rs`).
    pub unimported_transcripts: Option<i64>,
    pub schema_misses: SchemaMissCounts,
    pub sources: SourceCounts,
}

/// Native harness file-based memory spine (`~/.claude/projects/*/memory/*.md`) —
/// metadata only, bodies are never embedded or injected. See
/// `crate::import::memory_registry::scan_memory_dirs`.
#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct MemoryRegistryStatus {
    pub files: i64,
    pub projects: i64,
    pub with_origin_session: i64,
    pub last_scan_ts: Option<String>,
    pub schema_misses: i64,
}

/// Codex-rollout chunk-timestamp restamp (`crate::import::codex_rollout::
/// restamp_codex_chunk_timestamps`) — versioned, bounded-retry one-shot.
/// Read from `RESTAMP_META_KEY` / `RESTAMP_PROGRESS_META_KEY`; see that
/// function's doc for what each count means. Harness-polluted conversations
/// are skipped by design (see `conversations_skipped_polluted`) — that
/// pollution is [`CodexHarnessStripStatus`]'s job, not this restamp's.
#[derive(Serialize, Debug, Default, Clone, PartialEq)]
pub struct CodexRestampStatus {
    /// `RESTAMP_META_KEY` is set: a pass has left zero unmatched
    /// conversations/chunks. Never un-set once true.
    pub done: bool,
    /// This attempt count is bounded by `RESTAMP_MAX_ATTEMPTS`.
    pub attempts: usize,
    /// `RESTAMP_MAX_ATTEMPTS` reached with `done` still `false` — the
    /// daemon has stopped retrying a permanently drifted file, but the
    /// corpus is not considered clean.
    pub attempts_exhausted: bool,
    pub conversations_considered: usize,
    pub conversations_updated: usize,
    pub conversations_unmatched: usize,
    pub conversations_missing_file: usize,
    pub conversations_skipped_polluted: usize,
    pub conversations_pending_import: usize,
    pub chunks_updated: usize,
    pub chunks_unmatched: usize,
}

/// Daemon-owned codex harness-strip re-import
/// (`crate::import::codex_rollout::harness_strip_batch`) — idle-gated,
/// batched, resumable, keyed `codex_harness_strip_v2`. Read from
/// `HARNESS_STRIP_V2_META_KEY` / `HARNESS_STRIP_V2_PROGRESS_META_KEY`.
#[derive(Serialize, Debug, Default, Clone, PartialEq)]
pub struct CodexHarnessStripStatus {
    /// `HARNESS_STRIP_V2_META_KEY` is set: zero file-having polluted
    /// conversations remain. Conversations whose source file is gone stay
    /// polluted forever and never block this.
    pub done: bool,
    /// File-having polluted conversations left to reimport, as of the most
    /// recent batch. `Some(0)` once `done`; `None` when no batch has run yet
    /// (genuinely unknown — never fabricated as zero). Read straight from
    /// the persisted [`crate::import::codex_rollout::HarnessStripProgress`]
    /// — never a live query, so this never adds cost to `csr-engine status`
    /// (including the `--compact` statusline refresh).
    pub polluted_remaining: Option<usize>,
    pub reimported: usize,
    pub missing_file: usize,
    pub failed: usize,
    pub last_batch_at: Option<String>,
    pub last_batch_chunks: usize,
    pub last_batch_secs: f64,
    /// `last_batch_chunks / last_batch_secs` from the most recent batch —
    /// `None` before any batch has run, or when that batch's timing was too
    /// small to divide by meaningfully.
    pub throughput_chunks_per_sec: Option<f64>,
}

/// Combined codex-rollout backfill status block — see
/// [`CodexRestampStatus`] and [`CodexHarnessStripStatus`].
#[derive(Serialize, Debug, Default, Clone, PartialEq)]
pub struct CodexBackfillStatus {
    pub restamp: CodexRestampStatus,
    pub harness_strip: CodexHarnessStripStatus,
}

#[derive(Serialize, Default)]
pub struct EnrichmentBreakdown {
    pub heuristic_completed: usize,
    pub heuristic_failed: usize,
    pub extracted_v3_completed: usize,
    pub extracted_v3_failed: usize,
    pub ai_narrative_completed: usize,
    pub ai_narrative_failed: usize,
    pub ai_narrative_processing: usize,
}

#[derive(Serialize, Default)]
pub struct NarrativeStatus {
    pub calls_today: i64,
    pub tokens_today: i64,
    pub calls_total: i64,
    pub tokens_total: i64,
    pub cache_tokens_today: i64,
    pub cache_tokens_total: i64,
    pub last_model: Option<String>,
    pub disabled: bool,
}

#[derive(Serialize, Default)]
pub struct RatificationStatus {
    pub count: i64,
    pub avg_score: f64,
    pub coverage_pct: f64, // scored / distinct conversation_ids in chunks table, 0-100
}

#[path = "status/cli.rs"]
mod cli;
pub use cli::handle;

#[path = "status/narratives.rs"]
mod narrative_status;
#[path = "status/process_registry.rs"]
mod process_registry;
use narrative_status::gather_narratives;
pub use process_registry::handle_stale;
use process_registry::{mcp_binary_stale_from, stale_processes_for};

/// Public wrapper for `gather_status` — used by the telemetry module to embed
/// a fresh status snapshot in its report without re-implementing the gather logic.
pub fn gather_status_public(db_path: &Path, projects_dir: &Path) -> Result<StatusReport> {
    gather_status(db_path, projects_dir, false)
}

/// Gather status data from SQLite and disk. The process registry is the
/// installation's own run directory.
fn gather_status(db_path: &Path, projects_dir: &Path, deep: bool) -> Result<StatusReport> {
    gather_status_with(
        db_path,
        projects_dir,
        deep,
        Scope::Full,
        crate::binary_identity::default_run_dir().as_deref(),
        crate::hooks::install::default_settings_path().as_deref(),
        dirs::home_dir().as_deref(),
    )
}

/// How much of the report a gather fills in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// Every block, live (the JSON report and the swiftbar view).
    Full,
    /// Only what [`format_compact`] prints, read from cheap state: indexed
    /// counts, `meta` rows and file stats. The statusline runs this on every
    /// refresh, so it never runs a table scan, the integrity check, or anything
    /// that loads the HNSW index or the embedding model. Blocks the line does
    /// not print stay at their defaults; the provenance coverage comes from the
    /// daemon-written [`PROVENANCE_CACHE_META_KEY`] row (absent until the
    /// daemon has measured it, and then the line drops that segment). `deep`
    /// is ignored: the integrity check is never run from the statusline.
    Compact,
}

/// [`gather_status`] with the amount gathered switchable (`--compact` passes
/// [`Scope::Compact`]) and the process registry's run directory, Claude Code
/// settings file, and daemon home passed in, so a test reads its own.
fn gather_status_with(
    db_path: &Path,
    projects_dir: &Path,
    deep: bool,
    scope: Scope,
    run_dir: Option<&Path>,
    settings: Option<&Path>,
    home: Option<&Path>,
) -> Result<StatusReport> {
    let now = chrono::Utc::now();
    let dreaming = dream_state::read_active_marker(now).map(|marker| DreamingView {
        elapsed_secs: (now - marker.started_at).num_seconds().max(0) as u64,
    });
    // Count total JSONL files on disk
    let transcripts = import_ratio::transcripts_on_disk(projects_dir);
    let total_jsonl = transcripts.len();
    let stale_processes = stale_processes_for(run_dir, scope);
    let mcp_binary_stale = mcp_binary_stale_from(&stale_processes);
    let mcp_servers = run_dir
        .map(crate::binary_identity::live_mcp_servers)
        .unwrap_or_default();
    let maintenance = db_path.parent().and_then(crate::maintenance::active);
    let daemon = gather_daemon_for_db(home, scope == Scope::Full, now, db_path);
    let offline_ready =
        (scope == Scope::Full).then(|| message_parts::offline_ready(db_path, daemon.up));

    if !db_path.exists() {
        return Ok(StatusReport {
            mcp_binary_stale,
            stale_processes,
            mcp_servers: mcp_servers.clone(),
            conversations: 0,
            projects: 0,
            chunks: 0,
            reflections: 0,
            imported_files: 0,
            total_jsonl_files: total_jsonl,
            import_percent: 0.0,
            csr_self_suppressed: 0,
            csr_tool_blocks_suppressed: 0,
            csr_hook_wrappers_scrubbed: 0,
            skill_bodies_suppressed: 0,
            graph_drain_error: None,
            secrets_redacted: SecretsRedactedStatus::default(),
            secret_sweep: Default::default(),
            mirror: MirrorStatus::default(),
            codemap: CodemapStatusBlock {
                disabled: crate::codemap::disabled(),
                ..Default::default()
            },
            legacy_frontier: LegacyFrontierStatus::default(),
            queued_prompts: QueuedPromptsStatus::default(),
            vector_generation: VectorGenerationStatus::default(),
            contamination: ContaminationStatus::default(),
            memory_health: gather_memory_health(None),
            provenance_coverage: ProvenanceCoverageStatus::default(),
            enrichment: EnrichmentBreakdown::default(),
            narratives: NarrativeStatus {
                disabled: crate::narrative::narratives_disabled(),
                ..Default::default()
            },
            ratification: RatificationStatus::default(),
            story: serde_json::Value::Null,
            newest_chunk: None,
            db_size_bytes: 0,
            legacy_index: legacy_index_status(db_path),
            message_parts: None,
            offline_ready,
            db_path: db_path.to_string_lossy().to_string(),
            healthy: None,
            fts_dangling_rowids: None,
            aux: AuxStatus::default(),
            memory_registry: MemoryRegistryStatus::default(),
            dream: DreamStatus::default(),
            daemon,
            dream_threads: DreamThreadStatus::default(),
            trained_rerank: empty_trained_rerank_status(),
            backfill: BackfillStatus::default(),
            dreaming,
            maintenance: maintenance.clone(),
            codex_backfill: CodexBackfillStatus::default(),
            import_watcher: ImportWatcherStatus::default(),
        });
    }

    let storage = Storage::open_read_only(db_path)?;
    let compact = scope == Scope::Compact;
    // The statusline never runs the integrity check, even with `--deep`.
    let deep = deep && !compact;
    let narratives = gather_narratives(&storage);

    let conversations = storage.count_conversations().unwrap_or(0);
    let ratification = if compact {
        RatificationStatus::default()
    } else {
        gather_ratification(&storage, conversations)
    };
    let projects = storage.count_projects().unwrap_or(0);
    let chunks = if compact {
        0
    } else {
        storage.count_chunk_embeddings().unwrap_or(0)
    };
    let reflections = storage.count_reflection_embeddings().unwrap_or(0);
    let imported_files = import_ratio::imported_of(&storage, &transcripts);
    let csr_self_suppressed = storage.get_csr_self_suppressed().unwrap_or(0);
    let csr_tool_blocks_suppressed = storage.get_csr_tool_blocks_suppressed().unwrap_or(0);
    let csr_hook_wrappers_scrubbed = storage.get_csr_hook_wrappers_scrubbed().unwrap_or(0);
    let skill_bodies_suppressed = suppressed::skill_bodies(&storage);
    let graph_drain_error = storage
        .get_meta(crate::extraction::graph_drain::ERROR_KEY)
        .ok()
        .flatten()
        .filter(|e| !e.is_empty());
    // The compact line prints none of the blocks below.
    let (secrets_redacted, mirror, codemap, legacy_frontier, queued_prompts) = if compact {
        Default::default()
    } else {
        (
            SecretsRedactedStatus::read(&storage),
            MirrorStatus::read(&storage),
            CodemapStatusBlock::read(&storage),
            LegacyFrontierStatus::read(&storage),
            QueuedPromptsStatus::read(&storage),
        )
    };
    let contamination = if deep {
        storage.refresh_contamination_cache().ok()
    } else {
        storage.cached_contamination().unwrap_or(None)
    }
    .map(ContaminationStatus::from)
    .unwrap_or_default();
    let index_dir = db_path.parent().unwrap_or(Path::new(".")).join("index-v3");
    let vector_generation = VectorGenerationStatus::read(&storage, &index_dir, !compact);
    let memory_health = gather_memory_health(Some(&storage));
    // Two table scans (the span join and the receipt join), 6 s on a 900k-chunk
    // store: only `--deep` measures them live. Every other read serves the
    // daemon's last measurement, or reports it unavailable.
    let provenance_coverage = if compact {
        cached_provenance_coverage(&storage)
    } else {
        full_provenance_coverage(&storage, deep)
    };
    let newest_chunk = if compact {
        None
    } else {
        storage.get_newest_chunk_timestamp().unwrap_or(None)
    };
    let db_size_bytes = storage.get_db_size().unwrap_or(0);
    // Ordinary status is read-only and never scans, even on a cache miss.
    let (healthy, fts_dangling_rowids) = storage.status_integrity(db_path, deep);

    // No clamp: `imported_files` counts a subset of the same transcripts.
    let import_percent = import_ratio::percent(imported_files, total_jsonl);

    // Enrichment breakdown (the compact line prints none of it)
    let mut enrichment = EnrichmentBreakdown::default();
    let breakdown = if compact {
        Vec::new()
    } else {
        storage.get_enrichment_breakdown().unwrap_or_default()
    };
    {
        for (etype, status, count) in &breakdown {
            match (etype.as_str(), status.as_str()) {
                ("heuristic", "completed") => enrichment.heuristic_completed = *count,
                ("heuristic", "failed") => enrichment.heuristic_failed = *count,
                ("extracted_v3", "completed") => enrichment.extracted_v3_completed = *count,
                ("extracted_v3", "failed") => enrichment.extracted_v3_failed = *count,
                ("ai_narrative", "completed") => enrichment.ai_narrative_completed = *count,
                ("ai_narrative", "failed") => enrichment.ai_narrative_failed = *count,
                ("ai_narrative", "processing") => enrichment.ai_narrative_processing = *count,
                _ => {}
            }
        }
    }

    let mut dream = gather_dream(&storage);
    dream.dreams_recent = gather_recent_dreams(&storage, db_path);
    // The blocks below are not on the compact line.
    let (
        aux,
        dream_threads,
        memory_registry,
        trained_rerank,
        backfill,
        codex_backfill,
        import_watcher,
    ) = if compact {
        (
            AuxStatus::default(),
            DreamThreadStatus::default(),
            MemoryRegistryStatus::default(),
            empty_trained_rerank_status(),
            BackfillStatus::default(),
            CodexBackfillStatus::default(),
            ImportWatcherStatus::default(),
        )
    } else {
        (
            gather_aux(&storage, projects_dir, settings),
            gather_dream_threads(&storage),
            gather_memory_registry(&storage),
            gather_trained_rerank(&storage),
            gather_backfill(&storage),
            gather_codex_backfill(&storage),
            gather_import_watcher(&storage),
        )
    };

    Ok(StatusReport {
        mcp_binary_stale,
        stale_processes,
        mcp_servers,
        conversations,
        projects,
        chunks,
        reflections,
        imported_files,
        total_jsonl_files: total_jsonl,
        import_percent,
        csr_self_suppressed,
        csr_tool_blocks_suppressed,
        csr_hook_wrappers_scrubbed,
        skill_bodies_suppressed,
        graph_drain_error,
        secrets_redacted,
        secret_sweep: if compact {
            Default::default()
        } else {
            crate::secret_sweep::status(&storage).unwrap_or_default()
        },
        mirror,
        codemap,
        legacy_frontier,
        queued_prompts,
        vector_generation,
        contamination,
        memory_health,
        provenance_coverage,
        enrichment,
        narratives,
        story: if compact {
            serde_json::Value::Null
        } else {
            narrative_status::story(db_path)
        },
        ratification,
        newest_chunk,
        db_size_bytes,
        legacy_index: if compact {
            None
        } else {
            legacy_index_status(db_path)
        },
        message_parts: (!compact).then(|| message_parts::gather(db_path)).flatten(),
        offline_ready,
        db_path: db_path.to_string_lossy().to_string(),
        healthy,
        fts_dangling_rowids,
        aux,
        memory_registry,
        dream,
        daemon,
        dream_threads,
        trained_rerank,
        backfill,
        dreaming,
        maintenance,
        codex_backfill,
        import_watcher,
    })
}

#[path = "status/provenance.rs"]
pub(crate) mod provenance;
use provenance::{cached_provenance_coverage, full_provenance_coverage, ProvenanceBasis};
pub use provenance::{refresh_provenance_cache, PROVENANCE_CACHE_META_KEY};

/// Assemble the codex-rollout backfill status block. Fail-soft to defaults
/// on any read/parse error — a malformed or absent progress-meta JSON value
/// must never break `csr-engine status`.
fn gather_import_watcher(storage: &Storage) -> ImportWatcherStatus {
    use crate::import::catchup::CATCHUP_REIMPORTED_COUNTER;
    use crate::import::watcher::{BUSY_GAVE_UP_COUNTER, BUSY_RETRIES_COUNTER};

    ImportWatcherStatus {
        watcher_import_busy_retries: storage
            .get_meta_counter(BUSY_RETRIES_COUNTER)
            .unwrap_or(None),
        watcher_import_busy_gave_up: storage
            .get_meta_counter(BUSY_GAVE_UP_COUNTER)
            .unwrap_or(None),
        import_catchup_reimported: storage
            .get_meta_counter(CATCHUP_REIMPORTED_COUNTER)
            .unwrap_or(None),
    }
}

fn gather_codex_backfill(storage: &Storage) -> CodexBackfillStatus {
    use crate::import::codex_rollout::{
        HarnessStripProgress, RestampProgress, HARNESS_STRIP_V2_META_KEY,
        HARNESS_STRIP_V2_PROGRESS_META_KEY, RESTAMP_META_KEY, RESTAMP_PROGRESS_META_KEY,
    };

    let restamp_done = storage.get_meta(RESTAMP_META_KEY).unwrap_or(None).is_some();
    let restamp_progress: RestampProgress = storage
        .get_meta(RESTAMP_PROGRESS_META_KEY)
        .unwrap_or(None)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let restamp = CodexRestampStatus {
        done: restamp_done,
        attempts: restamp_progress.attempts,
        attempts_exhausted: !restamp_done
            && restamp_progress.attempts >= crate::import::codex_rollout::RESTAMP_MAX_ATTEMPTS,
        conversations_considered: restamp_progress.conversations_considered,
        conversations_updated: restamp_progress.conversations_updated,
        conversations_unmatched: restamp_progress.conversations_unmatched,
        conversations_missing_file: restamp_progress.conversations_missing_file,
        conversations_skipped_polluted: restamp_progress.conversations_skipped_polluted,
        conversations_pending_import: restamp_progress.conversations_pending_import,
        chunks_updated: restamp_progress.chunks_updated,
        chunks_unmatched: restamp_progress.chunks_unmatched,
    };

    let harness_strip_done = storage
        .get_meta(HARNESS_STRIP_V2_META_KEY)
        .unwrap_or(None)
        .is_some();
    let harness_progress: HarnessStripProgress = storage
        .get_meta(HARNESS_STRIP_V2_PROGRESS_META_KEY)
        .unwrap_or(None)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let throughput_chunks_per_sec = if harness_progress.last_batch_secs > 0.001 {
        Some(harness_progress.last_batch_chunks as f64 / harness_progress.last_batch_secs)
    } else {
        None
    };
    // Persisted count from the most recent batch — never a live query here.
    // `polluted_codex_rows_by_file_presence` is a full `chunks` scan; running
    // it on every `csr-engine status` call (the `--compact` statusline
    // refresh shells out on a tight interval) cost 2x+ the warm status
    // latency for a value the compact line doesn't even print. `Some(0)`
    // once `done`, `None` (unknown, not fabricated as zero) before the first
    // batch has ever run.
    let polluted_remaining = if harness_strip_done {
        Some(0)
    } else {
        harness_progress.polluted_remaining
    };
    let harness_strip = CodexHarnessStripStatus {
        done: harness_strip_done,
        polluted_remaining,
        reimported: harness_progress.reimported_total,
        missing_file: harness_progress.missing_file_total,
        failed: harness_progress.failed_total,
        last_batch_at: harness_progress.last_batch_at,
        last_batch_chunks: harness_progress.last_batch_chunks,
        last_batch_secs: harness_progress.last_batch_secs,
        throughput_chunks_per_sec,
    };

    CodexBackfillStatus {
        restamp,
        harness_strip,
    }
}

fn empty_trained_rerank_status() -> TrainedRerankStatus {
    TrainedRerankStatus {
        requested: crate::search::trained_rerank::trained_rerank_requested(),
        feature_schema: crate::search::trained_rerank::FEATURE_SCHEMA,
        gate_status: "never_run".into(),
        gate_reason: "no persisted training attempt".into(),
        curated_veto_epsilon: crate::storage::trained_rerank::CURATED_VETO_EPSILON,
        ..Default::default()
    }
}

fn model_age_days_at(trained_at: &str, now: chrono::DateTime<chrono::Utc>) -> Option<f64> {
    let trained_at = crate::temporal::parse_timestamp(trained_at)?;
    Some((now - trained_at).num_seconds().max(0) as f64 / 86_400.0)
}

fn gather_trained_rerank(storage: &Storage) -> TrainedRerankStatus {
    let mut status = empty_trained_rerank_status();
    let attempt = match storage.latest_rerank_model_attempt() {
        Ok(Some(attempt)) => attempt,
        Ok(None) => return status,
        Err(error) => {
            status.gate_status = "error".into();
            status.gate_reason = format!("gate read failed: {error}");
            return status;
        }
    };
    status.model_id = Some(attempt.model_id.clone());
    status.gate_status = attempt.gate_status.clone();
    status.gate_reason = attempt.gate_reason.clone();
    status.baseline_ndcg5 = attempt.baseline_ndcg5;
    status.trained_ndcg5 = attempt.trained_ndcg5;
    status.baseline_mrr = attempt.baseline_mrr;
    status.trained_mrr = attempt.trained_mrr;
    status.curated_baseline_score = attempt.curated_baseline_score;
    status.curated_trained_score = attempt.curated_trained_score;
    status.curated_case_count = attempt.curated_case_count;
    status.curated_veto_epsilon = attempt.curated_veto_epsilon;
    status.train_impressions = attempt.train_impressions;
    status.train_rows = attempt.train_rows;
    status.eval_impressions = attempt.eval_impressions;
    status.eval_rows = attempt.eval_rows;
    status.eval_clusters = attempt.eval_clusters;
    status.cluster_wins = attempt.cluster_wins;
    status.cluster_losses = attempt.cluster_losses;
    status.cluster_ties = attempt.cluster_ties;
    match storage.rerank_gate_clusters(&attempt.model_id) {
        Ok(receipts) => status.cluster_receipts = receipts,
        Err(error) => {
            status.active = false;
            status.gate_status = "error".into();
            status.gate_reason = format!("cluster receipt read failed: {error}");
            return status;
        }
    }
    status.cutoff_ts = attempt.cutoff_ts.clone();
    status.train_window = attempt
        .train_start_ts
        .clone()
        .zip(attempt.train_end_ts.clone())
        .map(|(start, end)| [start, end]);
    status.eval_window = attempt
        .eval_start_ts
        .clone()
        .zip(attempt.eval_end_ts.clone())
        .map(|(start, end)| [start, end]);
    status.trained_at = Some(attempt.trained_at.clone());
    match crate::search::trained_rerank::latest_compatible_model(storage) {
        Ok(Some((active_attempt, _))) => {
            status.model_age_days =
                model_age_days_at(&active_attempt.trained_at, chrono::Utc::now());
            status.active_model_id = Some(active_attempt.model_id);
            status.active = status.requested;
        }
        Ok(None) => {}
        Err(error) if attempt.gate_status == "passed" => {
            status.gate_reason = format!("{}; model load failed: {error}", status.gate_reason);
        }
        Err(_) => {}
    }
    status
}

/// Assemble the memory-registry status block. Fail-soft to defaults — must
/// never fail on a pre-migration schema gap (mirrors `gather_dream_threads`).
/// `schema_misses` reads the same `aux_schema_miss:memory_frontmatter` counter
/// that `crate::import::memory_registry::scan_memory_dirs` bumps via
/// `Storage::bump_aux_counter_by` — see that convention via `grep aux_schema_miss`.
fn gather_memory_registry(storage: &Storage) -> MemoryRegistryStatus {
    let (files, projects, with_origin_session) = storage
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*), COUNT(DISTINCT project),
                        COALESCE(SUM(CASE WHEN origin_session_id IS NOT NULL THEN 1 ELSE 0 END), 0)
                 FROM memory_registry",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(Into::into)
        })
        .unwrap_or((0, 0, 0));

    let last_scan_ts = storage
        .get_meta(crate::import::memory_registry::META_LAST_SCAN_TS)
        .unwrap_or(None);

    let schema_misses = storage
        .get_aux_counters()
        .unwrap_or_default()
        .into_iter()
        .find(|(source, _)| source == "memory_frontmatter")
        .map(|(_, count)| count)
        .unwrap_or(0);

    MemoryRegistryStatus {
        files,
        projects,
        with_origin_session,
        last_scan_ts,
        schema_misses,
    }
}

/// Assemble the Journal v3 Phase 1.5 "dream threads" status block. Fail-soft
/// to defaults — must never fail on a pre-migration schema gap (mirrors
/// `gather_dream`).
fn gather_dream_threads(storage: &Storage) -> DreamThreadStatus {
    let (total, verdict, witnessed, unverified) = storage
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*),
                        COALESCE(SUM(CASE WHEN receipt_tier = 'verdict' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN receipt_tier = 'witnessed' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN receipt_tier = 'unverified' THEN 1 ELSE 0 END), 0)
                 FROM dream_threads WHERE thread != ''",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .map_err(Into::into)
        })
        .unwrap_or((0, 0, 0, 0));

    let last_run = storage
        .get_meta(crate::dream::threads::META_LAST_RUN_AT)
        .unwrap_or(None);
    let converged = storage
        .get_meta(crate::dream::threads::META_LAST_CONVERGED)
        .unwrap_or(None)
        .map(|v| v == "1");

    DreamThreadStatus {
        enabled: crate::dream::threads::threads_enabled(),
        total,
        by_tier: DreamThreadTierCounts {
            verdict,
            witnessed,
            unverified,
        },
        last_run,
        converged,
        model: crate::dream::threads::primary_thread_model(),
        actor_cmd_configured: crate::dream::threads::night_actor_cmd_configured(),
    }
}

/// Assemble the dream backfill status block (design §4 / §8 D11). Fail-soft
/// to defaults — must never fail on a pre-migration schema gap (mirrors
/// `gather_dream_threads`).
fn gather_backfill(storage: &Storage) -> BackfillStatus {
    let stage_cursors = storage
        .with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT stage, project, cursor, updated_at FROM backfill_state ORDER BY stage, project",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(BackfillStageCursor {
                    stage: r.get(0)?,
                    project: r.get(1)?,
                    cursor: r.get(2)?,
                    updated_at: r.get(3)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(anyhow::Error::from)
        })
        .unwrap_or_default();

    let calls_spent = storage
        .with_connection(|conn| {
            crate::storage::queries::narrative_usage_for_call_sites(
                conn,
                &[crate::dream::backfill::adjudicate::ADJUDICATE_CALL_SITE],
            )
        })
        .unwrap_or_default()
        .iter()
        .map(|m| m.calls)
        .sum();

    let (discards, witnessed) = storage
        .with_connection(|conn| {
            let discards: i64 =
                conn.query_row("SELECT COUNT(*) FROM backfill_discards", [], |r| r.get(0))?;
            let witnessed: i64 = conn.query_row(
                "SELECT COUNT(*) FROM dream_relations WHERE tier = 'witnessed'",
                [],
                |r| r.get(0),
            )?;
            Ok((discards, witnessed))
        })
        .unwrap_or((0, 0));
    let discard_rate = if discards + witnessed == 0 {
        None
    } else {
        Some(discards as f64 / (discards + witnessed) as f64)
    };

    let backlog = storage
        .with_connection(crate::dream::backfill::adjudicate::queue_depth)
        .unwrap_or(0);

    let dreams_queued: i64 = storage
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM dream_relations WHERE status = 'queued' AND tier = 'witnessed'",
                [],
                |r| r.get(0),
            )
            .map_err(anyhow::Error::from)
        })
        .unwrap_or(0);

    let adjudicator_suspect = storage
        .with_connection(crate::dream::backfill::adjudicate::read_backfill_state)
        .unwrap_or(None)
        .and_then(|cursor| serde_json::from_str::<serde_json::Value>(&cursor).ok())
        .and_then(|v| v.get("adjudicator_suspect").and_then(|b| b.as_bool()))
        .unwrap_or(false);

    BackfillStatus {
        stage_cursors,
        calls_spent,
        discard_rate,
        backlog,
        dreams_queued: dreams_queued.max(0) as usize,
        adjudicator_suspect,
    }
}

/// Assemble the v10 "dreaming" status block. Fail-soft to defaults —
/// `status` opens SQLite directly and must never fail on a pre-migration
/// schema gap (mirrors `gather_narratives`).
fn gather_dream(storage: &Storage) -> DreamStatus {
    gather_dream_with(
        storage,
        crate::storage::recap_feeds::dream_consumption_mode(),
    )
}

fn gather_dream_with(
    storage: &Storage,
    consumption_mode: crate::storage::recap_feeds::ConsumptionMode,
) -> DreamStatus {
    let last_run = storage
        .last_dream_run()
        .unwrap_or(None)
        .map(|(_head_oid, created_at)| created_at);
    // I6: ConsumptionMode defaults to AnnotateOnly — verdict counts are
    // user-facing by default; only an explicit Off suppresses them, and the
    // Demote-channel forgotten count additionally requires Full. The
    // daemon's own operational bookkeeping below (whether it's enabled, when
    // it last ran, when it's next due) is NOT verdict content and stays
    // visible in every mode; gating skips the underlying queries entirely
    // rather than computing real totals and hiding them.
    let (obsolete, superseded, reinstated) =
        if consumption_mode != crate::storage::recap_feeds::ConsumptionMode::Off {
            storage.dream_event_totals().unwrap_or((0, 0, 0))
        } else {
            (0, 0, 0)
        };
    let demoted_symbols = if consumption_mode == crate::storage::recap_feeds::ConsumptionMode::Full
    {
        storage
            .all_demoted_symbols()
            .map(|v| v.len() as i64)
            .unwrap_or(0)
    } else {
        0
    };
    let (unfinished, strategy, supersession_dreams) =
        storage.dream_counts_by_category().unwrap_or((0, 0, 0));
    let corrections_since = (chrono::Utc::now() - chrono::Duration::days(7)).to_rfc3339();
    let corrections_7d = storage
        .count_correction_redirect_events_since(&corrections_since)
        .unwrap_or(0);
    let last_daemon_run_dt = crate::daemon::dream_cadence::read_last_run(storage);
    let last_daemon_run = last_daemon_run_dt.map(|t| t.to_rfc3339());
    let daemon_enabled = !crate::daemon::dream_cadence::dreaming_disabled()
        && !crate::daemon::dream_cadence::consent_declined(storage);
    // The TUI only renders this count for the enabled/never-run state, so keep
    // the extra COUNT query off the steady-state refresh path.
    let witnesses_ledgered = (daemon_enabled && last_daemon_run_dt.is_none())
        .then(|| {
            storage
                .with_connection(crate::storage::witness_ledger::count_all)
                .ok()
        })
        .flatten();
    let next_due = daemon_enabled
        .then(|| {
            crate::daemon::dream_cadence::next_due(
                last_daemon_run_dt,
                crate::daemon::dream_cadence::interval_secs(),
            )
        })
        .flatten()
        .map(|t| t.to_rfc3339());

    let verdict_events_total = obsolete + superseded + reinstated;
    DreamStatus {
        daemon_enabled,
        last_run,
        events_total: verdict_events_total,
        verdict_events_total,
        by_verdict: DreamVerdictTotals {
            obsolete,
            superseded,
            reinstated,
        },
        dreams: DreamCategoryTotals {
            unfinished,
            strategy,
            supersession: supersession_dreams,
        },
        // Filled by `gather_status_with`, which knows the data directory.
        dreams_recent: DreamRecent::default(),
        corrections_7d,
        demoted_symbols,
        witnesses_ledgered,
        ancestry_cached_conversations: storage.ancestry_cache_count().unwrap_or(0),
        last_daemon_run,
        next_due,
        cadence: gather_cadence(storage, last_daemon_run_dt),
        effort: gather_effort(storage),
        badge: DreamBadgeStatus {
            unread: crate::storage::dream_delivery::badge_unread(storage),
            measured_at: crate::storage::dream_delivery::badge_measured_at(storage),
        },
        spend: gather_dream_spend(storage),
        server: gather_journal_server(),
    }
}

/// Count the dreams of the last [`RECENT_DREAM_DAYS`] days: `dreams_v1` rows
/// plus the companion dreamer's log. The log sits next to the database, so a
/// test database or `--db-path` reads its own companion data. The former
/// `csr-shifts/dreams.jsonl` is read too, as the companion itself does.
fn gather_recent_dreams(storage: &Storage, db_path: &Path) -> DreamRecent {
    let since = chrono::Utc::now() - chrono::Duration::days(RECENT_DREAM_DAYS);
    let stored = storage
        .count_dreams_since(&since.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or(0);
    let data_dir = db_path.parent().unwrap_or(Path::new("."));
    let logs = [
        data_dir.join("csr-companion/dreams.jsonl"),
        data_dir.join("csr-shifts/dreams.jsonl"),
    ];
    DreamRecent {
        window_days: RECENT_DREAM_DAYS,
        stored,
        companion: companion_dreams_since(&logs, since.timestamp() as f64),
    }
}

/// A dream or batch record, with or without spaces around the separators:
/// older lines of the log were written with them, newer ones without.
static DREAM_KIND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#""kind"\s*:\s*"(?:dream|batch)""#).expect("a fixed pattern")
});

/// Visit the non-empty lines of `path` from the last to the first, reading
/// `chunk` bytes at a time from the end. `visit` returns false to stop, so a
/// reader that only wants the recent tail never touches the rest of the file.
fn lines_from_end(path: &Path, chunk: usize, mut visit: impl FnMut(&[u8]) -> bool) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return;
    };
    let Ok(mut pos) = file.seek(SeekFrom::End(0)) else {
        return;
    };
    // Bytes after the newline that ended the previous chunk's first line: the
    // start of a line whose beginning is still earlier in the file.
    let mut pending: Vec<u8> = Vec::new();
    let chunk = chunk.max(1) as u64;
    while pos > 0 {
        let take = chunk.min(pos);
        pos -= take;
        let mut buf = vec![0u8; take as usize];
        if file.seek(SeekFrom::Start(pos)).is_err() || file.read_exact(&mut buf).is_err() {
            return;
        }
        buf.extend_from_slice(&pending);
        let mut pieces = buf.split(|b| *b == b'\n');
        // The first piece may be the tail of a line that began earlier.
        let first = pieces.next().unwrap_or_default().to_vec();
        let rest: Vec<&[u8]> = pieces.collect();
        for line in rest.iter().rev() {
            if !line.is_empty() && !visit(line) {
                return;
            }
        }
        pending = first;
    }
    if !pending.is_empty() {
        visit(&pending);
    }
}

/// `"at": 1234.5` somewhere in a record, with or without spaces. Only a hint
/// for where to stop reading; the exact test happens after parsing.
static AT_FIELD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#""at"\s*:\s*(-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)"#)
        .expect("a fixed pattern")
});

/// Lines this much older than the cutoff count towards ending the backward
/// read. The logs are append-only and written as things happen, so time runs
/// forward in them; the margin absorbs a record written a little out of order
/// (a batch stamped when it started, a late answer).
const SCAN_SLACK_SECS: f64 = 86_400.0;

/// How many such old lines in a row end the read. One is not enough: the live
/// log holds stray records with a fixed old stamp (a test fixture wrote them,
/// 251 hours older than their neighbours) among current ones. A real boundary
/// is thousands of old lines; a stray is one or two.
const SCAN_OLD_RUN: usize = 64;

/// Distinct companion dreams at or after `since` (epoch seconds), counted the
/// way the pane counts them (`companion::dreams::load_dream_log`: batches
/// expanded, one entry per id). Lines that cannot be a dream are skipped
/// before parsing, because the log holds thousands of other records and this
/// runs on the statusline's refresh.
fn companion_dreams_since(logs: &[std::path::PathBuf], since: f64) -> i64 {
    companion_dreams_scan(logs, since).0
}

/// [`companion_dreams_since`] plus how many log lines were looked at.
fn companion_dreams_scan(logs: &[std::path::PathBuf], since: f64) -> (i64, usize) {
    let mut records = Vec::new();
    let mut visited = 0;
    for log in logs {
        // Newest first; the dream index applies records in order, so this log's
        // slice is turned around before it is added.
        let mut newest_first = Vec::new();
        let mut old_run = 0;
        lines_from_end(log, 256 * 1024, |bytes| {
            visited += 1;
            let line = String::from_utf8_lossy(bytes);
            let stamp = AT_FIELD
                .captures(&line)
                .and_then(|c| c[1].parse::<f64>().ok());
            match stamp {
                Some(at) if at < since - SCAN_SLACK_SECS => {
                    old_run += 1;
                    if old_run >= SCAN_OLD_RUN {
                        return false;
                    }
                }
                Some(_) => old_run = 0,
                None => {}
            }
            if DREAM_KIND.is_match(&line) {
                if let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) {
                    newest_first.push(row);
                }
            }
            true
        });
        records.extend(newest_first.into_iter().rev());
    }
    let count = crate::companion::dreams::load_dream_log(&records, "")
        .iter()
        .filter(|d| d["at"].as_f64().unwrap_or(0.) >= since)
        .count() as i64;
    (count, visited)
}

/// Journal v4 P5 cadence block. Every field is either a configured value or
/// something measured from storage; nothing is inferred from absence.
fn gather_cadence(
    storage: &Storage,
    last_daemon_run: Option<chrono::DateTime<chrono::Utc>>,
) -> DreamCadenceStatus {
    use crate::daemon::dream_cadence as cadence;
    let now = chrono::Utc::now();
    let idle_threshold_secs = cadence::idle_secs();
    let floor_hour = cadence::floor_hour();
    let last_activity = cadence::last_activity_at(storage);
    let last_run_local = last_daemon_run.map(|t| t.with_timezone(&chrono::Local).naive_local());
    let now_local = now.with_timezone(&chrono::Local).naive_local();
    DreamCadenceStatus {
        idle_threshold_secs,
        floor_hour,
        idle_now: cadence::is_idle(last_activity, now, idle_threshold_secs),
        last_activity: last_activity.map(|t| t.to_rfc3339()),
        last_trigger: storage.get_meta(cadence::META_LAST_TRIGGER).unwrap_or(None),
        floor_due: cadence::floor_due(last_run_local, now_local, floor_hour),
        floor_deferred_awaiting_idle: cadence::floor_deferred_for_activity(
            last_activity,
            last_daemon_run,
            last_run_local,
            now,
            now_local,
            cadence::CadenceConfig::from_env(),
        ),
    }
}

/// Effort tier + budget block. `last_pass` is parsed from the meta row the
/// last completed cycle wrote; an unparseable row reads as `None` rather
/// than as zeros.
fn gather_effort(storage: &Storage) -> DreamEffortStatus {
    let tier = crate::dream::policy::effort_tier();
    let last_pass = storage
        .get_meta(crate::daemon::dream_cadence::META_LAST_BUDGET)
        .unwrap_or(None)
        .and_then(|raw| serde_json::from_str::<DreamBudgetUsage>(&raw).ok());
    let night = crate::dream::policy::current_night_key();
    let nightly_cap = crate::dream::policy::budget_cap(tier);
    DreamEffortStatus {
        night: crate::dream::policy::night_claimed(storage, &night)
            .ok()
            .map(|used| DreamNightBudget {
                cap: nightly_cap,
                used,
                remaining: nightly_cap.saturating_sub(used),
                night,
            }),
        unaccounted_invocations: crate::dream::policy::unaccounted_invocations(storage),
        accounting_failures: crate::dream::policy::accounting_failure_count(storage),
        tier: tier.as_str().to_string(),
        reasoning_effort: tier.reasoning_effort().to_string(),
        episodes_per_pass: tier.episodes_per_pass(),
        model: crate::dream::threads::primary_thread_model(),
        budget_cap: crate::dream::policy::budget_cap(tier),
        last_pass_remaining: last_pass.as_ref().map(DreamBudgetUsage::remaining),
        last_pass,
        invalid_values: crate::dream::policy::invalid_effort_count(storage),
    }
}

/// Spend to date across dreaming's model call sites (`dream_threads`,
/// `dream_plan`). `None` when nothing was ever recorded.
fn gather_dream_spend(storage: &Storage) -> Option<DreamSpendStatus> {
    let rows = storage
        .with_connection(|conn| {
            crate::storage::queries::narrative_usage_for_call_sites(
                conn,
                &["dream_threads", "dream_plan"],
            )
        })
        .unwrap_or_default();
    let spend = crate::journal::composer::DreamSpend::from_rows(&rows)?;
    let (cost_usd, unpriced_reason) = spend.status_cost();
    Some(DreamSpendStatus {
        calls: spend.calls,
        input_tokens: spend.input_tokens,
        output_tokens: spend.output_tokens,
        cost_usd,
        unpriced_reason,
        unpriced_models: spend.unpriced_models.clone(),
    })
}

/// Where the journal server is, and whether anything answers there right
/// now. The probe is a bounded loopback TCP connect — it proves a listener
/// exists, which is why the field is `port_reachable` and not `serving`.
fn gather_journal_server() -> DreamServerStatus {
    use std::net::TcpStream;
    if crate::journal::server_disabled() {
        return DreamServerStatus {
            url: None,
            port_reachable: false,
        };
    }
    let addr = crate::journal::loopback_addr(crate::journal::configured_port());
    let port_reachable =
        TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(150)).is_ok();
    DreamServerStatus {
        url: Some(crate::journal::url_for(addr)),
        port_reachable,
    }
}

/// Assemble aux coverage / file-history / transcript gap stats. Fail-soft to zeros.
fn gather_aux(storage: &Storage, projects_dir: &Path, settings: Option<&Path>) -> AuxStatus {
    let (seen, imported, gap) = storage.coverage_stats().unwrap_or((0, 0, 0));
    let claude_dir = projects_dir.parent();

    let file_history_sessions = claude_dir
        .map(|d| d.join("file-history"))
        .filter(|p| p.is_dir())
        .and_then(|p| std::fs::read_dir(p).ok())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .count()
        })
        .unwrap_or(0);

    let transcripts_unindexed = aux_unimported::count_unindexed_transcripts(storage, claude_dir);

    let counters = storage.get_aux_counters().unwrap_or_default();
    let mut schema_misses = SchemaMissCounts::default();
    for (source, count) in counters {
        match source.as_str() {
            "tasks" => schema_misses.tasks = count,
            "plans" => schema_misses.plans = count,
            "history" => schema_misses.history = count,
            _ => {}
        }
    }

    let (plan_docs, plan_chunks, plan_unscoped_docs) =
        storage.plan_source_counts().unwrap_or((0, 0, 0));
    let task_sessions_on_disk = claude_dir
        .map(|d| d.join("tasks"))
        .filter(|p| p.is_dir())
        .and_then(|p| std::fs::read_dir(p).ok())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .count()
        })
        .unwrap_or(0);
    let (resolution_verdicts_agent, resolution_verdicts_user_confirmed) = storage
        .count_resolution_verdicts_by_source()
        .unwrap_or((0, 0));

    AuxStatus {
        coverage: CoverageStats {
            sessions_seen: seen,
            sessions_imported: imported,
            gap,
        },
        file_history_sessions,
        bash_file_history: settings.map_or("waiting_on_hook", |settings| {
            import::coedit_backfill::bash_replay_state(storage, settings)
        }),
        transcripts_unindexed,
        unimported_transcripts: aux_unimported::count(
            storage,
            projects_dir,
            std::time::SystemTime::now(),
        ),
        schema_misses,
        sources: SourceCounts {
            plan_docs,
            plan_chunks,
            plan_unscoped_docs,
            registry_sessions: seen,
            task_sessions_on_disk,
            resolution_proposals: storage.count_resolution_proposals().unwrap_or(0),
            resolution_verdicts: resolution_verdicts_agent + resolution_verdicts_user_confirmed,
            resolution_verdicts_agent,
            resolution_verdicts_user_confirmed,
        },
    }
}

fn gather_ratification(storage: &Storage, total_conversations: usize) -> RatificationStatus {
    let (count, avg_score) = storage.ratification_summary().unwrap_or((0, 0.0));
    let coverage_pct = if total_conversations > 0 {
        (count as f64 / total_conversations as f64) * 100.0
    } else {
        0.0
    };
    RatificationStatus {
        count,
        avg_score,
        coverage_pct,
    }
}

fn format_narrative_segment(n: &NarrativeStatus) -> String {
    if n.disabled {
        return "AI off".to_string();
    }
    if n.calls_today == 0 {
        return "AI 0c today".to_string();
    }
    let tok = if n.tokens_today >= 1000 {
        format!("{:.1}k", n.tokens_today as f64 / 1000.0)
    } else {
        n.tokens_today.to_string()
    };
    format!("AI {}c/{} tok today", n.calls_today, tok)
}

/// Count total JSONL files across all project directories.
/// Print SwiftBar-compatible output for macOS menu bar.
///
/// SwiftBar format:
/// - First line = menu bar title (always visible)
/// - `---` = separator between title and dropdown
/// - Subsequent lines = dropdown items
/// - `| color=...` = styling
/// - `| href=...` = clickable URL
/// - `--` prefix = submenu item
fn print_swiftbar(report: &StatusReport) {
    // Menu bar title: health indicator + chunk count
    let icon = if report.healthy == Some(true) {
        "🧠"
    } else {
        "⚠️"
    };
    let focus = Path::new(&report.db_path)
        .parent()
        .and_then(read_current_focus)
        .unwrap_or_default();
    if focus.is_empty() {
        println!("{} {}c {}r", icon, report.chunks, report.reflections);
    } else {
        // Truncate focus to 30 chars for menu bar
        let short: String = focus.chars().take(30).collect();
        println!("{} {}", icon, short);
    }

    println!("---");

    // Section: Index Stats
    println!("Index | size=14 color=#888888");
    println!("--Chunks: {} | font=Menlo", report.chunks);
    println!("--Reflections: {} | font=Menlo", report.reflections);
    println!("--Conversations: {} | font=Menlo", report.conversations);
    println!("--Projects: {} | font=Menlo", report.projects);
    println!(
        "--Provenance: {}/{} spans, {} unknown; missing={} unparsed={} unmatched={} | font=Menlo",
        report.provenance_coverage.chunks_with_spans,
        report.provenance_coverage.chunks_total,
        report.provenance_coverage.chunks_unknown,
        report.provenance_coverage.source_missing,
        report.provenance_coverage.source_unparsed,
        report.provenance_coverage.source_unmatched,
    );

    // Section: Import Progress
    let bar_filled = (report.import_percent / 10.0).round() as usize;
    let bar_empty = 10_usize.saturating_sub(bar_filled);
    let bar: String = "█".repeat(bar_filled) + &"░".repeat(bar_empty);
    println!("---");
    println!(
        "Import: {} {:.0}% ({}/{}) | font=Menlo",
        bar, report.import_percent, report.imported_files, report.total_jsonl_files
    );

    // Section: Enrichment
    let total_enriched = report.enrichment.heuristic_completed
        + report.enrichment.extracted_v3_completed
        + report.enrichment.ai_narrative_completed;
    if total_enriched > 0 {
        println!("---");
        println!("Enrichment | size=14 color=#888888");
        println!(
            "--Heuristic: {} | font=Menlo",
            report.enrichment.heuristic_completed
        );
        println!(
            "--V3 Extraction: {} | font=Menlo",
            report.enrichment.extracted_v3_completed
        );
        println!(
            "--AI Narrative: {} | font=Menlo",
            report.enrichment.ai_narrative_completed
        );
        if report.enrichment.ai_narrative_processing > 0 {
            println!(
                "--Processing: {} | font=Menlo color=orange",
                report.enrichment.ai_narrative_processing
            );
        }
    }

    // Section: Code map (nothing printed until the map has been filled)
    let codemap_lines = report.codemap.text_lines();
    if !codemap_lines.is_empty() {
        println!("---");
        for (i, line) in codemap_lines.iter().enumerate() {
            if i == 0 {
                println!("{line} | font=Menlo");
            } else {
                println!("--{line} | font=Menlo");
            }
        }
    }

    // Section: Health. The same one-word state as `status` JSON, then the database verdict.
    println!("---");
    let value = serde_json::to_value(report).unwrap_or_default();
    let signals = crate::telemetry::degraded::signals_for_report(&value);
    for line in crate::telemetry::degraded::swiftbar_lines(report.healthy, &signals) {
        println!("{line}");
    }
    let db_mb = report.db_size_bytes as f64 / 1_048_576.0;
    println!("Size: {:.1} MB | font=Menlo", db_mb);
    if let Some(ref ts) = report.newest_chunk {
        let age = format_age(ts);
        println!("Latest: {} | font=Menlo", age);
    }

    // Section: Current Focus (from session_start hook)
    if !focus.is_empty() {
        println!("---");
        println!("Focus: {} | font=Menlo", focus);
    }

    // Section: Quick Actions
    println!("---");
    println!("Refresh | refresh=true");
    println!(
        "Open DB in Terminal | bash=sqlite3 param1=\"{}\" terminal=true",
        report.db_path
    );
}

/// Read the current focus file the session_start hook writes beside the database.
/// Strips framing prefixes like "[project] SESSION CONTINUITY..." to extract clean focus.
fn read_current_focus(data_dir: &Path) -> Option<String> {
    let path = data_dir.join("current-focus.txt");
    let content = std::fs::read_to_string(&path).ok()?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip "[project] " prefix if present
    let clean = if let Some(pos) = trimmed.find("] ") {
        &trimmed[pos + 2..]
    } else {
        trimmed
    };
    // Skip session framing noise
    let skip_prefixes = [
        "SESSION CONTINUITY",
        "RECENT SESSIONS",
        "CSR engine ready",
        "CSR:",
    ];
    if skip_prefixes.iter().any(|p| clean.starts_with(p)) {
        return None;
    }
    Some(clean.to_string())
}

/// Format a timestamp as a human-readable age string.
fn format_age(timestamp: &str) -> String {
    let ts = match crate::temporal::parse_timestamp(timestamp) {
        Some(t) => t,
        None => return timestamp.to_string(),
    };
    let age = chrono::Utc::now() - ts;
    let mins = age.num_minutes();
    if mins < 1 {
        "just now".to_string()
    } else if mins < 60 {
        format!("{}m ago", mins)
    } else if mins < 1440 {
        format!("{}h ago", mins / 60)
    } else {
        format!("{}d ago", mins / 1440)
    }
}

/// Print compact one-line status for statusline integration.
fn print_compact(report: &StatusReport) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    print!("{}", format_compact(report, now_ms));
}

/// Pure formatter for the compact one-line statusline — separated from
/// `print_compact` so tests can assert on the string directly (same split
/// `format_narrative_segment` uses).
fn format_compact(report: &StatusReport, now_ms: u128) -> String {
    // Format: [████████░░ 82%] [✓ 909c 54r] [3 projects]
    let bar_filled = (report.import_percent / 10.0).round() as usize;
    let bar_empty = 10_usize.saturating_sub(bar_filled);
    let bar: String = "█".repeat(bar_filled) + &"░".repeat(bar_empty);

    let health = match report.healthy {
        Some(true) => "ok",
        Some(false) => "!!",
        None => "integrity unknown",
    };

    let mut out = format!(
        "[{} {:.0}%] [{}] {}c {}r | {}p | {}",
        bar,
        report.import_percent,
        health,
        report.conversations,
        report.reflections,
        report.projects,
        format_narrative_segment(&report.narratives),
    );
    if report.provenance_coverage.chunks_total > 0 {
        out.push_str(&format!(
            " | prov {}/{} ?{} missing={} unparsed={} unmatched={}",
            report.provenance_coverage.chunks_with_spans,
            report.provenance_coverage.chunks_total,
            report.provenance_coverage.chunks_unknown,
            report.provenance_coverage.source_missing,
            report.provenance_coverage.source_unparsed,
            report.provenance_coverage.source_unmatched,
        ));
    }
    let dream_total = report.dream.dreams_recent.total();
    let dream_segment_open = dream_total > 0 || report.dream.corrections_7d > 0;
    if dream_segment_open {
        out.push_str(&format!(" | ☾ {dream_total} dreams"));
        if report.dream.corrections_7d > 0 {
            out.push_str(&format!(" · {} corrections", report.dream.corrections_7d));
        }
    } else if report.dream.daemon_enabled
        && report
            .dream
            .next_due
            .as_deref()
            .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
            .is_some_and(|due| due.timestamp_millis() < now_ms.min(i64::MAX as u128) as i64)
    {
        out.push_str(" | ☾ due");
    }
    // Journal v4 P5 delivery channel (a): unread dreams and where to read
    // them. `None` (no pass has ever measured a baseline) prints nothing at
    // all — a `0` here would claim "nothing new" on evidence nobody
    // gathered. A measured 0 is also silent: the badge exists to point at
    // something unread. It joins the dreams segment when one is open — one
    // moon per line, not two.
    if let Some(unread) = report.dream.badge.unread.filter(|&count| count > 0) {
        // The unread count is the journal's (verdict findings), a different
        // unit from the dreams counted before it; say so when they share a segment.
        out.push_str(if dream_segment_open {
            " · journal: "
        } else {
            " | ☾ "
        });
        out.push_str(&format!("{unread} unread"));
        if let Some(url) = report.dream.server.url.as_deref() {
            out.push_str(&format!(" {url}"));
        }
    }
    // v10 "dreaming" Full channel: only speak up when there's something to
    // forget — terse by design, matching the rest of this line's style.
    if report.dream.demoted_symbols > 0 {
        out.push_str(&format!(" | ☾ {} forgotten", report.dream.demoted_symbols));
    }
    if let Some(dreaming) = &report.dreaming {
        const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let frame = ((now_ms / 100) % 10) as usize;
        out.push_str(&format!(
            " | ☾ dreaming {} {}",
            SPINNER[frame],
            format_dreaming_elapsed(dreaming.elapsed_secs)
        ));
    }
    // Memory health: only a failing canary or a red probe (n >= 10) speaks up.
    if let Some(warning) = &report.memory_health.warning {
        out.push_str(&format!(" | {warning}"));
    }
    // CSR's own text found in the conversation record: labeled in search and
    // skipped by hook injection, never removed.
    if report.contamination.chunks > 0 {
        out.push_str(&format!(
            " | {} CSR-text chunks labeled",
            report.contamination.chunks
        ));
    }
    if let Some(holder) = &report.maintenance {
        out.push_str(&format!(" | maintenance (pid {})", holder.pid));
    }
    // Only a down daemon speaks up; the dreams and enrichment it runs stop
    // while it is down, and the line would otherwise look healthy.
    if !report.daemon.up {
        out.push_str(if report.daemon.agent_installed {
            " | daemon down"
        } else {
            " | daemon down (run: csr-engine setup)"
        });
    }
    // `mcp_binary_stale` is deliberately not rendered here. The stamp behind it
    // is one file shared by every session's MCP server, last writer wins, so
    // the marker lit up in every session on each local reinstall and cleared
    // in all of them the moment any one reconnected, while the rest still ran
    // the old build. A statusline prompt has to be true for the session
    // showing it; this one could not be. It stays in the JSON report.
    out
}

fn format_dreaming_elapsed(elapsed_secs: u64) -> String {
    if elapsed_secs < 60 {
        format!("{elapsed_secs}s")
    } else {
        format!("{}m{:02}s", elapsed_secs / 60, elapsed_secs % 60)
    }
}

#[cfg(test)]
mod codemap_tests;

#[cfg(test)]
mod compact_tests;

/// The run directory a status test reads: beside its database, never the
/// installation's `~/.claude-self-reflect/run` (whose dead-pid records
/// `stale_processes` deletes).
#[cfg(test)]
use compact_tests::{test_run_dir, test_settings};

#[cfg(test)]
mod tests {
    use super::*;

    /// Shadows the production `gather_status` for every test in this module:
    /// the same gather over the test's own run directory.
    fn gather_status(db_path: &Path, projects_dir: &Path, deep: bool) -> Result<StatusReport> {
        gather_status_with(
            db_path,
            projects_dir,
            deep,
            Scope::Full,
            Some(&test_run_dir(db_path)),
            Some(&test_settings(db_path)),
            db_path.parent(),
        )
    }

    // --- memory health: cached measurements, the chip, no embedding ---

    fn probe_report(
        grade: crate::health::ProbeGrade,
        hits: usize,
        n: usize,
    ) -> crate::health::ProbeReport {
        crate::health::ProbeReport {
            at: "2026-10-13T10:00:00Z".into(),
            sample_id: Some("ps-test".into()),
            hits,
            n,
            invalidated: 0,
            grade,
            misses: Vec::new(),
            error: None,
        }
    }

    fn health_snapshot(probe: Option<crate::health::ProbeReport>) -> crate::health::HealthSnapshot {
        let mut snapshot = crate::health::HealthSnapshot::default();
        snapshot.state.version = 1;
        snapshot.state.last_attempt_at = Some("2026-10-13T10:00:00Z".into());
        snapshot.state.probe = probe;
        snapshot
    }

    #[test]
    fn fresh_install_memory_health_is_not_claimed_green() {
        let _guard = crate::daemon::dream_cadence::env_test_guard();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        // no database at all
        let missing = gather_status(&db, dir.path(), false).unwrap().memory_health;
        assert_eq!(missing.probe.state, "not_run");
        // an opened, empty database that never measured
        drop(Storage::open(&db).unwrap());
        let report = gather_status(&db, dir.path(), false).unwrap();
        let fresh = &report.memory_health;
        assert_eq!(fresh.probe.state, "not_run");
        assert_eq!(fresh.duplicates.state, "unavailable");
        assert!(fresh.canary.passed, "{}", fresh.canary.detail);
        assert_eq!(fresh.warning, None);
        let json = serde_json::to_string(&report.memory_health).unwrap();
        assert!(!json.contains("green"), "{json}");
        assert!(!format_compact(&report, 0).contains("mem"));

        // after an empty-database measurement: abstain with n=0, never 100%
        let storage = Storage::open(&db).unwrap();
        let mut snapshot =
            health_snapshot(Some(probe_report(crate::health::ProbeGrade::Abstain, 0, 0)));
        snapshot.state.duplicates = Some(crate::health::DuplicateReport {
            at: "2026-10-13T10:00:00Z".into(),
            total: 0,
            distinct: 0,
            duplicate_rows: 0,
            rate: None,
        });
        crate::health::save_health(&storage, &snapshot).unwrap();
        let after = gather_status(&db, dir.path(), false).unwrap();
        assert_eq!(after.memory_health.probe.state, "abstain");
        assert_eq!(after.memory_health.probe.n, Some(0));
        assert!(after
            .memory_health
            .duplicates
            .report
            .as_ref()
            .unwrap()
            .rate
            .is_none());
        assert_eq!(after.memory_health.warning, None);
    }

    #[test]
    fn status_reads_cached_probe_without_embedding() {
        let _guard = crate::daemon::dream_cadence::env_test_guard();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        let storage = Storage::open(&db).unwrap();
        // eligible-looking chunks exist; status must not enroll a sample from them
        for i in 0..12 {
            let chunk = import::ConversationChunk {
                id: format!("c{i}"),
                conversation_id: format!("conv-{i}"),
                project_name: "p".into(),
                timestamp: "2026-10-12T00:00:00Z".into(),
                content: "x".repeat(300),
                message_count: 1,
                summary: None,
                author: crate::provenance::Speaker::User,
                seq: 0,
                is_sidechain: false,
            };
            storage.insert_chunk(&chunk, &[0.0; 4]).unwrap();
        }
        // measured just now: a red result older than the stale window raises no chip
        let mut fresh_red = probe_report(crate::health::ProbeGrade::Red, 6, 20);
        fresh_red.at = chrono::Utc::now().to_rfc3339();
        let snapshot = health_snapshot(Some(fresh_red));
        crate::health::save_health(&storage, &snapshot).unwrap();
        let before = (
            storage.get_meta(crate::health::META_HEALTH).unwrap(),
            storage.get_meta(crate::health::META_RUNS).unwrap(),
            storage.get_meta(crate::health::META_SAMPLE).unwrap(),
        );
        assert!(before.2.is_none());

        let report = gather_status(&db, dir.path(), false).unwrap();
        assert_eq!(report.memory_health.probe.state, "red");
        assert_eq!(
            (
                report.memory_health.probe.hits,
                report.memory_health.probe.n
            ),
            (Some(6), Some(20))
        );
        assert_eq!(
            report.memory_health.warning.as_deref(),
            Some("⚠ mem: recall 6/20")
        );
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["memory_health"]["probe"]["state"], "red");
        assert_eq!(value["memory_health"]["duplicates"]["state"], "unavailable");

        // reading changed nothing and built no sample
        let after = (
            storage.get_meta(crate::health::META_HEALTH).unwrap(),
            storage.get_meta(crate::health::META_RUNS).unwrap(),
            storage.get_meta(crate::health::META_SAMPLE).unwrap(),
        );
        assert_eq!(before, after);
    }
}

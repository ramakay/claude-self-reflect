//! Owns the standalone daemon lifecycle and its background work.

mod codex_rollout_loop;
pub mod consolidation;
pub mod dream_cadence;
pub mod index_sync;
mod off_worker;
pub mod ratification;
mod regen_task;
mod relink;
mod scans;
mod session_projects;
mod startup;
mod tail_heal;
pub mod trained_rerank;

pub use startup::{apply_daemon_read_cache, codex_import_disabled};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Result;
use sha2::{Digest, Sha256};
use tokio::sync::{RwLock, Semaphore};

use crate::api::types::BatchRequest;
use crate::api::{AnthropicClient, BatchClient};
use crate::embeddings::EmbeddingEngine;
use crate::extraction;
use crate::import;
use crate::search::SearchEngine;
use crate::storage::Storage;

mod lock;
pub(crate) use lock::{lock_file_held, lock_file_probe, LockProbe};

/// Conservative poll cadence for `codex_harness_strip_handle`'s loop: not
/// idle, nothing to do, the batch just drained the backlog, or the run
/// errored/panicked. Same order as every other daemon loop's idle-poll here.
const HARNESS_STRIP_BUSY_POLL_SECS: u64 = 300;

/// Short poll cadence applied only right after a batch that made progress
/// and left more polluted conversations behind. Without this, the loop used
/// to sleep the full `HARNESS_STRIP_BUSY_POLL_SECS` before *every single*
/// batch regardless of backlog size, making the real drain time for ~1,327
/// live-corpus rollouts (54 batches of 25) ~54 * (300s + ~75s compute) ≈
/// 5.6h of continuous *idle* time — likely days of wall clock, not the
/// ~57min pure-compute projection this job was shipped with. See the W3-R
/// review finding this closes.
const HARNESS_STRIP_DRAIN_POLL_SECS: u64 = 30;

/// Decide how long `codex_harness_strip_handle` should wait before its next
/// tick, given the just-finished batch's outcome (`None` when the run itself
/// errored or panicked before producing a stats value). Pulled out of the
/// loop as a pure function so the cadence policy has direct unit coverage
/// independent of the daemon's full async plumbing.
fn harness_strip_next_wait_secs(
    stats: Option<&crate::import::codex_rollout::HarnessStripBatchStats>,
) -> u64 {
    match stats {
        Some(stats) if !stats.already_applied && !stats.done => HARNESS_STRIP_DRAIN_POLL_SECS,
        _ => HARNESS_STRIP_BUSY_POLL_SECS,
    }
}

/// `CSR_NO_MEMORY_REGISTRY` kill switch — same "1"/"true" (case-insensitive) idiom
/// as `crate::daemon::dream_cadence::dreaming_disabled`.
pub fn memory_registry_disabled() -> bool {
    std::env::var("CSR_NO_MEMORY_REGISTRY")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

pub fn provenance_backfill_disabled() -> bool {
    std::env::var("CSR_NO_PROVENANCE_BACKFILL")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Configuration for the daemon loops.
pub struct DaemonConfig {
    pub extraction_interval_secs: u64,
    pub batch_size_trigger: usize,
    pub batch_time_trigger_secs: u64,
    pub batch_poll_interval_secs: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            extraction_interval_secs: 30,
            batch_size_trigger: 10,
            batch_time_trigger_secs: 1800,
            batch_poll_interval_secs: 60,
        }
    }
}

/// The daemon orchestrates file watching + enrichment loops.
pub struct Daemon {
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    projects_dir: PathBuf,
    index_dir: PathBuf,
    config: DaemonConfig,
    api_client: Option<AnthropicClient>,
}

impl Daemon {
    pub fn new(
        storage: Arc<Storage>,
        embeddings: Arc<EmbeddingEngine>,
        search: Arc<RwLock<SearchEngine>>,
        projects_dir: PathBuf,
        index_dir: PathBuf,
        config: DaemonConfig,
        enable_ai: bool,
    ) -> Self {
        let api_client = if enable_ai {
            AnthropicClient::from_env()
        } else {
            None
        };
        Self {
            storage,
            embeddings,
            search,
            projects_dir,
            index_dir,
            config,
            api_client,
        }
    }

    /// Build an `Engine` over this daemon's real storage/embeddings/search
    /// Arcs and its REAL `index_dir` (next to the database, independent of
    /// `projects_dir` — e.g. `~/.claude-self-reflect/index-v3` vs
    /// `~/.claude/projects`). `Engine::from_parts` derives `index_dir` as
    /// `projects_dir.join("index-v3")`, which resolves to the wrong place for
    /// the daemon; only `from_parts_with_index_dir` is correct here.
    ///
    /// The compaction loop is the caller that matters: its
    /// `rebuild_search_index`/`dump_to_disk`/`clear_needs_compaction` must
    /// all act on the same directory the `needs_compaction` marker check
    /// reads, or the daemon silently compacts into a directory nothing else
    /// looks at (WP-D low #5 — the Critical #1 bug this method exists to
    /// make impossible to reintroduce by construction: a caller cannot spell
    /// the wrong-directory `from_parts` call without going out of its way to
    /// bypass this method). Every daemon loop that needs an `Engine` should
    /// route through this rather than calling `Engine::from_parts*` inline.
    fn compaction_engine(&self) -> crate::engine::Engine {
        crate::engine::Engine::from_parts_with_index_dir(
            self.storage.clone(),
            self.embeddings.clone(),
            self.search.clone(),
            self.projects_dir.clone(),
            self.index_dir.clone(),
        )
    }

    /// Does a live daemon hold `<home>/.claude-self-reflect/daemon.lock`?
    /// The hooks ask before they map a repo themselves: a live daemon owns the
    /// code map, and a hook must not run a second scanner beside it. Opens the
    /// file without creating it and probes with a shared lock, released at
    /// once; a missing file, or any error but contention, means no daemon.
    pub fn daemon_lock_live() -> bool {
        dirs::home_dir().is_some_and(|home| {
            lock_file_held(&home.join(".claude-self-reflect").join("daemon.lock"))
        })
    }

    /// Acquire a lockfile to prevent multiple daemon instances.
    /// Uses OS-level advisory locking (flock) via the fs2 crate; the winner
    /// records its start in the daemon history (see [`lock::acquire`]).
    pub fn acquire_lock() -> Result<std::fs::File> {
        lock::acquire()
    }

    /// Run the daemon: file watcher + extraction loop + narrator loop.
    ///
    /// Returns the process exit code the caller (`main.rs`) should use:
    /// `0` on an ordinary Ctrl+C/SIGTERM shutdown, or
    /// [`crate::binary_identity::DAEMON_REPLACED_EXIT_CODE`] when this
    /// process detected that the binary on disk was replaced underneath it
    /// (gap-G2) — the daemon's plist sets `KeepAlive.SuccessfulExit=false`,
    /// so any non-zero exit gets launchd to restart it from the new image.
    ///
    /// `startup_identity`/`startup_exe_path` are this process's own exe
    /// identity and path, both captured together by `main()` (via
    /// `binary_identity::current_exe_path_and_identity`) as the literal
    /// first thing it does — NOT re-captured here. By the time `run()`
    /// starts, `Engine::new()` (storage open, HNSW load/rebuild, embeddings
    /// warm) has already run, which can take seconds on a large corpus;
    /// capturing either this late — or re-deriving the path via a second
    /// `current_exe()` call, as this used to do — would widen the window in
    /// which a replacement landing during this process's own startup goes
    /// permanently invisible: it would either record the NEW file's
    /// identity as its own baseline, or (on Linux, where a second
    /// `current_exe()` call after the same window can return a `(deleted)`
    /// path) fail closed forever. See
    /// `binary_identity::current_exe_path_and_identity`'s doc (gap-G2
    /// review finding 4).
    pub async fn run(
        self,
        startup_identity: Option<crate::binary_identity::FileIdentity>,
        startup_exe_path: Option<PathBuf>,
    ) -> Result<i32> {
        let lock = Self::acquire_lock()?;
        self.run_with_lock(lock, startup_identity, startup_exe_path)
            .await
    }

    /// [`Daemon::run`] for a caller that already holds the daemon lock (from
    /// [`Daemon::acquire_lock`]), so the lock can be taken before the engine is
    /// loaded. A flock belongs to the open file, so it must be this very handle:
    /// taking it again here would find it contended.
    pub async fn run_with_lock(
        self,
        lock: std::fs::File,
        startup_identity: Option<crate::binary_identity::FileIdentity>,
        startup_exe_path: Option<PathBuf>,
    ) -> Result<i32> {
        let _lock = lock;
        let keepwarm = crate::index_gen::keepwarm::Worker::start();
        if let Some(worker) = &keepwarm {
            self.search
                .write()
                .await
                .attach_keepwarm(worker.activity.clone());
        }
        tracing::info!("daemon started, acquired lockfile");
        crate::telemetry::timing_scrub::scrub_once(&self.storage);
        let data_dir = self
            .index_dir
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf();
        let db_path = self
            .storage
            .with_connection(|conn| Ok(conn.path().map(PathBuf::from)))?
            .unwrap_or_else(|| data_dir.join("csr-engine.db"));
        crate::bridge::integrity::repair_on_start(&data_dir.join("csr-companion"))?;
        crate::search::vector_ipc::write_heartbeat_for_database(&db_path);

        // gap-G2: a run-registry record so `status` can see this process
        // even from another `csr-engine` invocation. Best-effort — a
        // missing state dir must never stop the daemon from starting.
        let own_identity = startup_identity;
        let own_exe_path = startup_exe_path;
        let run_record_path = own_identity
            .zip(crate::binary_identity::default_run_dir())
            .and_then(|(identity, run_dir)| {
                crate::binary_identity::write_run_record(&run_dir, "daemon", identity)
            });

        // Spawned here, immediately, rather than only awaited in the final
        // `select!` near the end of this function: everything between here
        // and that `select!` (the sidechain repair task below, then ~20
        // `tokio::spawn`s for the enrichment/compaction/journal loops) is
        // real wall-clock setup time. Spawning the poll now lets it start
        // ticking concurrently with that setup instead of only after it.
        //
        // 30s/3s rather than the spec's illustrative "every 60s": measured
        // (scratch-HOME smoke test, this machine) the graceful teardown
        // below — unrelated to this change, the SAME path a plain SIGTERM
        // takes — already costs ~15s on its own (the ratification loop's
        // shutdown check only runs once per `CSR_RATIFICATION_INTERVAL_SECS`,
        // default 20s, between its own `tokio::time::sleep`s). A 60s+5s
        // detection budget on top of that pre-existing teardown cost blows
        // past the 70s acceptance bound; 30s+3s leaves headroom for both.
        let replacement_watch_handle =
            own_identity.zip(own_exe_path.clone()).map(|(start, path)| {
                tokio::spawn(crate::binary_identity::wait_for_binary_replacement(
                    start,
                    path,
                    tokio::time::Duration::from_secs(30),
                    tokio::time::Duration::from_secs(3),
                ))
            });

        // One-shot, meta-key-gated repair for sidechain conversations whose
        // chunk row (and derived reflections) are stuck on the daemon-side
        // rescope target `project_subagents` because their source file was
        // already gone before file (re)discovery could rescope them. See
        // `Storage::repair_sidechain_project_misattribution`'s doc comment.
        // Cheap after the first run (meta key short-circuits), so it runs
        // unconditionally rather than behind another env-var kill switch.
        {
            let storage = self.storage.clone();
            let projects_dir = self.projects_dir.clone();
            match tokio::task::spawn_blocking(move || {
                storage.repair_sidechain_project_misattribution(&projects_dir)
            })
            .await
            {
                Ok(Ok(repaired)) if repaired > 0 => {
                    tracing::info!(repaired, "repaired sidechain project misattribution")
                }
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "sidechain project misattribution repair failed (non-fatal)")
                }
                Err(e) => {
                    tracing::warn!(error = %e, "sidechain project misattribution repair task panicked (non-fatal)")
                }
            }
        }

        // Shared shutdown flag for graceful termination (D-8)
        let shutdown = Arc::new(AtomicBool::new(false));

        // Shared one-owner permit for watcher batches, plan imports, and
        // dream cycles. Owned permits provide RAII release on every exit.
        let heavy_work = Arc::new(Semaphore::new(1));

        // Built up front (before `self.api_client` is moved out of `self`
        // below, which would otherwise make any later `&self` method call
        // a partial-move borrow error) — the compaction loop's `Engine`
        // over this daemon's real index_dir. See `Self::compaction_engine`.
        let compaction_engine = Arc::new(self.compaction_engine());

        // Hooks/MCP/CLI writers have their own engines. Observe their SQLite
        // mutations independently of the transcript watcher's import-state skip.
        let sync_nudge = Arc::new(tokio::sync::Notify::new());
        let index_sync_handle = index_sync::spawn_with_nudge(
            self.storage.clone(),
            self.search.clone(),
            shutdown.clone(),
            sync_nudge.clone(),
        );

        // Start file watcher
        let watcher = crate::import::watcher::FileWatcher::new(
            self.projects_dir.clone(),
            self.storage.clone(),
            self.embeddings.clone(),
            self.search.clone(),
            self.index_dir.clone(),
        )
        .with_heavy_work_permit(heavy_work.clone())
        .with_flush_budget();
        let watcher_handle = watcher.spawn();
        tracing::info!("file watcher started");

        // Start extraction loop (Layer 2 — always runs, free)
        let extraction_handle = {
            let storage = self.storage.clone();
            let embeddings = self.embeddings.clone();
            let search = self.search.clone();
            let interval = self.config.extraction_interval_secs;
            let shutdown = shutdown.clone();
            let projects_dir = self.projects_dir.clone();
            tokio::spawn(async move {
                extraction_loop(
                    storage,
                    embeddings,
                    search,
                    interval,
                    shutdown,
                    projects_dir,
                )
                .await;
            })
        };
        tracing::info!("extraction loop started (Layer 2)");

        // Start narrator loop (Layer 3 — only if API key set)
        let narrator_handle = if let Some(client) = self.api_client {
            let storage = self.storage.clone();
            let embeddings = self.embeddings.clone();
            let search = self.search.clone();
            let config_batch_size = self.config.batch_size_trigger;
            let config_batch_time = self.config.batch_time_trigger_secs;
            let config_poll = self.config.batch_poll_interval_secs;
            let shutdown = shutdown.clone();
            let handle = tokio::spawn(async move {
                narrator_loop(
                    storage,
                    embeddings,
                    search,
                    Arc::new(client),
                    config_batch_size,
                    config_batch_time,
                    config_poll,
                    shutdown,
                )
                .await;
            });
            tracing::info!("narrator loop started (Layer 3 — AI narrative)");
            Some(handle)
        } else {
            tracing::info!("narrator loop skipped (no ANTHROPIC_API_KEY)");
            None
        };

        // Start consolidation loop (Layer 4 — Dreamer v1, always runs, free)
        let consolidation_handle = {
            let storage = self.storage.clone();
            let embeddings = self.embeddings.clone();
            let search = self.search.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                consolidation_loop(storage, embeddings, search, shutdown).await;
            })
        };
        tracing::info!("consolidation loop started (Layer 4 — Dreamer v1)");
        let agy_meter = crate::companion::agy::spawn_for_daemon(&data_dir, &shutdown);
        let nightly_backup = crate::nightly_backup::spawn(db_path.clone(), shutdown.clone());
        let message_parts = crate::parts::follow::spawn(db_path.clone(), shutdown.clone());
        let bridge_lead_handle = crate::bridge::lead::spawn_for_daemon(
            data_dir.join("csr-companion"),
            self.projects_dir.clone(),
            shutdown.clone(),
        );
        // Hourly WAL checkpoint and integrity cache look (weekly healthy verdict).
        let maintenance_handle =
            scans::spawn_maintenance(self.storage.clone(), heavy_work.clone(), shutdown.clone());
        tracing::info!("maintenance loop started (integrity cache + WAL checkpoint)");

        // Look hourly; cache the expensive provenance scan every 12 hours.
        let provenance_cache_handle = {
            let storage = self.storage.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                let mut wait_ticks = 3;
                loop {
                    for _ in 0..wait_ticks {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    wait_ticks = 360;
                    let s = storage.clone();
                    let _ = tokio::task::spawn_blocking(move || scans::provenance(&s)).await;
                }
            })
        };

        // Registry loop: every 10 minutes, incrementally ingest ~/.claude/history.jsonl
        // into session_registry (coverage spine — never embedded, never injected).
        // Daemon is the ONLY caller by design: single-writer serialization is part of
        // the checkpoint's crash-safety contract (Codex adversarial review).
        let registry_handle = {
            let storage = self.storage.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                loop {
                    for _ in 0..60 {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    let (s, stop) = (storage.clone(), shutdown.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        scans::contamination(&s, &stop);
                        let Some(home) = dirs::home_dir() else { return };
                        let path = home.join(".claude/history.jsonl");
                        match crate::import::registry::ingest_history(&s, &path) {
                            Ok(stats) => tracing::debug!(
                                lines = stats.lines_read,
                                sessions = stats.sessions_upserted,
                                errors = stats.parse_errors,
                                "session registry ingested"
                            ),
                            Err(e) => tracing::warn!("registry ingest failed: {e}"),
                        }
                    })
                    .await;
                }
            })
        };
        tracing::info!("registry loop started (history.jsonl → session_registry)");

        // Graph drain loop: the project-wide edge resolve + rank for files
        // PostToolUse extracted. The hook does none of it; this is its only
        // caller in the daemon, and it does not depend on the code map
        // (`CSR_NO_CODEMAP=1` leaves it running).
        let graph_drain_handle = graph_drain_interval().map(|interval| {
            tokio::spawn(graph_drain_loop(
                self.storage.clone(),
                db_path.clone(),
                interval,
                shutdown.clone(),
                DrainRole::daemon(),
            ))
        });

        // Plans loop: every 30 minutes, (re)import changed ~/.claude/plans/*.md docs
        // as source='plan' chunks. Runs AFTER registry ingest has had a chance to
        // populate session windows (correlation's Strategy 2 needs them, but waives
        // gracefully when absent). mtime-keyed import_state makes each pass cheap.
        let plans_handle = {
            // Daemon holds the parts, not an Engine — assemble one for import_plan
            // (same Arcs, so storage/index writes land in the shared instances).
            let engine = Arc::new(crate::engine::Engine::from_parts(
                self.storage.clone(),
                self.embeddings.clone(),
                self.search.clone(),
                self.projects_dir.clone(),
            ));
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                loop {
                    for _ in 0..180 {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    let eng = engine.clone();
                    let shutdown_inner = shutdown.clone();
                    let permit = match heavy_work.clone().acquire_owned().await {
                        Ok(permit) => permit,
                        Err(_) => return,
                    };
                    let _ = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        let Some(home) = dirs::home_dir() else { return };
                        let plans_dir = home.join(".claude/plans");
                        let plans =
                            match crate::import::plans::discover_plans(&plans_dir, eng.storage()) {
                                Ok(p) => p,
                                Err(e) => {
                                    tracing::warn!("plan discovery failed: {e}");
                                    return;
                                }
                            };
                        for plan in plans {
                            // Imports mutate chunks + the shared HNSW index; a batch
                            // that straddles shutdown would race the final
                            // dump_to_disk (CodeRabbit). Stop between plans — each
                            // single import is bounded and awaited below.
                            if shutdown_inner.load(Ordering::SeqCst) {
                                return;
                            }
                            match crate::import::plans::import_plan(&eng, &plan) {
                                Ok(n) => {
                                    tracing::debug!(slug = %plan.slug, chunks = n, "plan imported")
                                }
                                Err(e) => {
                                    tracing::warn!(slug = %plan.slug, "plan import failed: {e}")
                                }
                            }
                        }
                    })
                    .await;
                }
            })
        };
        tracing::info!("plans loop started (~/.claude/plans → source='plan' chunks)");

        // Console wallet poll (every 10 min), then the assertions loop (derived S8 assertions).
        crate::companion::console_balance::spawn_poller();
        let assertions_handle = tokio::spawn(assertions_refresh_loop(
            self.storage.clone(),
            db_path.clone(),
            shutdown.clone(),
        ));

        // Memory registry loop: every 30 minutes, scan <projects_root>/*/memory/*.md
        // and upsert metadata-only rows into memory_registry. Never embeds or
        // injects memory file bodies — scan_memory_dirs already enforces that.
        let memory_registry_handle = {
            let storage = self.storage.clone();
            let projects_root = self.projects_dir.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                if memory_registry_disabled() {
                    tracing::info!("memory registry loop disabled via CSR_NO_MEMORY_REGISTRY");
                    return;
                }
                loop {
                    for _ in 0..180 {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    let s = storage.clone();
                    let projects_root = projects_root.clone();
                    // WP-D low: recheck shutdown at the acquire/handoff
                    // boundary, not just before the wait — a compaction
                    // holding this permit for ~11 min can release it right
                    // as SIGINT arrives, and this loop must not then start a
                    // fresh scan shutdown is already trying to end.
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    let _ = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        match crate::import::memory_registry::scan_memory_dirs(&s, &projects_root) {
                            Ok(stats) => tracing::debug!(
                                files_seen = stats.files_seen,
                                upserted = stats.upserted,
                                deleted = stats.deleted,
                                schema_misses = stats.schema_misses,
                                "memory registry scanned"
                            ),
                            Err(e) => tracing::warn!("memory registry scan failed: {e}"),
                        }
                    })
                    .await;
                }
            })
        };
        if !memory_registry_disabled() {
            tracing::info!(
                "memory registry loop started (<projects_root>/*/memory/*.md → memory_registry)"
            );
        }

        // Transcript mirror loop: a full walk of the projects dir every 30 minutes
        // (first pass a minute after start-up, which is also the backfill). It
        // appends new transcript bytes to the scrubbed zstd copies, seals quiet
        // ones, and flags mirrors whose source Claude Code has deleted. It never
        // touches chunks or the HNSW index, so it takes no heavy-work permit and
        // honours shutdown between files.
        let mirror_handle = {
            let storage = self.storage.clone();
            let projects_root = self.projects_dir.clone();
            let data_dir = self
                .index_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.index_dir.clone());
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                if crate::mirror::mirror_disabled() {
                    tracing::info!("transcript mirror loop disabled via CSR_NO_MIRROR");
                    return;
                }
                let mut wait_ticks = 6;
                loop {
                    for _ in 0..wait_ticks {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    wait_ticks = 180;
                    let (storage, projects_root, data_dir, shutdown) = (
                        storage.clone(),
                        projects_root.clone(),
                        data_dir.clone(),
                        shutdown.clone(),
                    );
                    let _ = tokio::task::spawn_blocking(move || {
                        let mirror =
                            crate::mirror::Mirror::new(&storage, &data_dir, &projects_root);
                        let stats = mirror.sync_pass(Some(shutdown.as_ref()));
                        tracing::debug!(
                            files = stats.files,
                            synced = stats.synced,
                            source_bytes = stats.source_bytes,
                            sealed = stats.sealed,
                            sources_gone = stats.sources_gone,
                            errors = stats.errors,
                            "transcript mirror pass"
                        );
                    })
                    .await;
                }
            })
        };
        tracing::info!(
            "transcript mirror loop started (projects dir → <data_dir>/mirror/transcripts)"
        );

        // Code map freshness loop: poll every repo's worktrees (~60 s), watch
        // their files, drain the hook queue. It runs on its own database
        // connection (never the shared `self.storage` mutex) in one blocking
        // task, and takes `heavy_work` only for full scans and oversized path
        // batches. It returns within a tick of the shutdown flag.
        let codemap_handle = {
            let db_path = db_path.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            if crate::codemap::disabled() {
                tracing::info!("code map loop disabled via CSR_NO_CODEMAP");
                None
            } else if let Some(home) = dirs::home_dir() {
                tracing::info!(
                    "code map loop started (poll {}s, watcher, hook queue)",
                    crate::codemap::LoopOpts::from_env().poll.as_secs()
                );
                Some(tokio::task::spawn_blocking(move || {
                    crate::codemap::run_loop(
                        &db_path,
                        &home,
                        shutdown,
                        crate::codemap::LoopOpts::from_env(),
                        Some(heavy_work),
                        |msg| {
                            // Poll lines are the heartbeat; actions are news.
                            if msg.starts_with("poll ") {
                                tracing::debug!(target: "codemap", "{msg}");
                            } else {
                                tracing::info!(target: "codemap", "{msg}");
                            }
                        },
                    );
                }))
            } else {
                tracing::warn!("code map loop not started: no home directory");
                None
            }
        };

        // Populate one structural-provenance batch per idle window. Parsing
        // happens before the bounded write transaction and the shared permit
        // keeps it out of the watch/import and dream critical sections.
        let provenance_backfill_handle = {
            let storage = self.storage.clone();
            let projects_root = self.projects_dir.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                loop {
                    for _ in 0..30 {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    if provenance_backfill_disabled()
                        || !dream_cadence::is_idle(
                            off_worker::last_activity(&storage).await,
                            chrono::Utc::now(),
                            dream_cadence::idle_secs(),
                        )
                    {
                        continue;
                    }
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    if provenance_backfill_disabled()
                        || !dream_cadence::is_idle(
                            off_worker::last_activity(&storage).await,
                            chrono::Utc::now(),
                            dream_cadence::idle_secs(),
                        )
                    {
                        drop(permit);
                        continue;
                    }
                    let storage = storage.clone();
                    let projects_root = projects_root.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        match crate::import::provenance_backfill::backfill_incremental(
                            &storage,
                            &projects_root,
                            crate::import::provenance_backfill::DEFAULT_BATCH_SIZE,
                        ) {
                            Ok(stats) => tracing::debug!(
                                scanned = stats.chunks_scanned,
                                reconstructed = stats.chunks_reconstructed,
                                unknown = stats.chunks_unreconstructible,
                                "provenance backfill batch completed"
                            ),
                            Err(error) => tracing::warn!(%error, "provenance backfill failed"),
                        }
                    })
                    .await;
                }
            })
        };

        let entrypoint_backfill_handle = startup::entrypoint_backfill(
            self.storage.clone(),
            shutdown.clone(),
            heavy_work.clone(),
        );
        let secret_sweep_handle =
            startup::secret_sweep(self.storage.clone(), shutdown.clone(), heavy_work.clone());

        // Prompts typed while Claude was busy exist in a transcript only as a
        // `queued_command` attachment. New imports index them as they go; this
        // loop reads the transcripts imported before, a few per pass under the
        // heavy-work permit, and records each conversation it has read. A pass
        // that finds nothing pending sleeps for the long interval; one that
        // could not read some transcript starts over from the head next time.
        const QUEUED_BACKFILL_BATCH_SIZE: usize = 20;
        let queued_prompt_backfill_handle = {
            let storage = self.storage.clone();
            let embeddings = self.embeddings.clone();
            let search = self.search.clone();
            let projects_dir = self.projects_dir.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                let mut cursor = String::new();
                loop {
                    for _ in 0..if cursor.is_empty() { 30 } else { 1 } {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    let result = crate::import::queued_prompts::backfill_batch(
                        &storage,
                        &embeddings,
                        &search,
                        &projects_dir,
                        &cursor,
                        QUEUED_BACKFILL_BATCH_SIZE,
                    )
                    .await;
                    drop(permit);
                    match result {
                        Ok(stats) => {
                            if stats.scanned + stats.failed > 0 {
                                tracing::info!(
                                    scanned = stats.scanned,
                                    added = stats.added,
                                    failed = stats.failed,
                                    done = stats.done,
                                    "queued-prompt backfill batch completed"
                                );
                            }
                            cursor = if stats.done {
                                String::new()
                            } else {
                                stats.last_path
                            };
                        }
                        Err(error) => {
                            tracing::warn!(%error, "queued-prompt backfill failed");
                            cursor = String::new();
                        }
                    }
                }
            })
        };

        // Optional Codex rollout loop. It runs once immediately and then every
        // 30 minutes. Missing ~/.codex/sessions is deliberately silent, and the
        // directory is re-checked each cycle so a later installation is detected.
        // `CSR_NO_CODEX_IMPORT=1` keeps the loop alive but idle, so flipping the
        // switch off needs a daemon restart, nothing else.
        if codex_import_disabled() {
            tracing::info!("Codex rollout import disabled via CSR_NO_CODEX_IMPORT");
        }

        // Meta-guarded, bounded-retry backfill for Codex rollouts imported
        // before the chunk-timestamp-collapse fix. Runs on the same cadence
        // as the codex-rollout import loop below (immediately, then every 30
        // minutes) instead of once at startup: a pass left with genuine
        // (non-harness-polluted) content drift is retried on a later tick,
        // up to `RESTAMP_MAX_ATTEMPTS`, rather than freezing forever the way
        // the old one-shot's unconditional `set_meta` did. Harness-polluted
        // conversations are skipped here, not retried — that is the
        // `codex_harness_strip_handle` job below's responsibility.
        let codex_restamp_handle = {
            let storage = self.storage.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                loop {
                    if shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    session_projects::file_stored_sessions(&storage, &heavy_work, &shutdown).await;
                    if codex_import_disabled() {
                        for _ in 0..180 {
                            if shutdown.load(Ordering::SeqCst) {
                                return;
                            }
                            tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                        }
                        continue;
                    }
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    let restamp = storage.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        crate::import::codex_rollout::restamp_codex_chunk_timestamps(&restamp)
                    })
                    .await;
                    match result {
                        Ok(Ok(stats)) if stats.already_applied || stats.attempts_exhausted => {}
                        Ok(Ok(stats)) => tracing::info!(
                            conversations_considered = stats.conversations_considered,
                            conversations_updated = stats.conversations_updated,
                            conversations_missing_file = stats.conversations_missing_file,
                            conversations_unmatched = stats.conversations_unmatched,
                            conversations_skipped_polluted = stats.conversations_skipped_polluted,
                            chunks_updated = stats.chunks_updated,
                            attempts = stats.attempts,
                            "Codex rollout chunk-timestamp backfill pass completed"
                        ),
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "Codex rollout chunk-timestamp backfill failed")
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Codex rollout chunk-timestamp backfill panicked")
                        }
                    }

                    // Meta-gated one-shot: flips subagent (`thread_spawn`)
                    // rollouts to `is_sidechain = 1` so they stop taking
                    // their own recent-work slot next to their parent. Runs
                    // on this same 30-minute cadence purely because it's
                    // meta-gated and cheap to check — after the one real
                    // pass it's a single no-op meta lookup per tick.
                    let Some(sidechain_permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    let sidechain_storage = storage.clone();
                    let sidechain_result = tokio::task::spawn_blocking(move || {
                        let _permit = sidechain_permit;
                        crate::import::codex_rollout::backfill_codex_subagent_sidechain(
                            &sidechain_storage,
                        )
                    })
                    .await;
                    match sidechain_result {
                        Ok(Ok(stats)) if stats.already_applied => {}
                        Ok(Ok(stats)) => tracing::info!(
                            conversations_considered = stats.conversations_considered,
                            conversations_subagent = stats.conversations_subagent,
                            conversations_missing_file = stats.conversations_missing_file,
                            chunks_updated = stats.chunks_updated,
                            "Codex subagent sidechain backfill pass completed"
                        ),
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "Codex subagent sidechain backfill failed")
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Codex subagent sidechain backfill panicked")
                        }
                    }

                    for _ in 0..180 {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                }
            })
        };

        // One-time replay of every transcript for the files Bash calls wrote
        // (`sed -i`, heredocs, short scripts): the live hook reads them from
        // now on, this fills in the history before it. It runs only once the
        // installed hook config records Bash (`~/.claude/settings.json`); until
        // then it logs that it is waiting, leaves the marker unset and looks
        // again every ten minutes, so a hook install that lands after the
        // daemon started still gets the replay. Meta-guarded
        // (`coedit_bash_backfill_v2`), so a restart after it finished is one
        // lookup; a run that failed an insert leaves the marker unset and is
        // retried at the next start. Rows are keyed by a deterministic id, so
        // a retry inserts only what is missing. It parses every transcript, so
        // it waits a minute for startup to settle and holds the heavy-work
        // permit.
        let coedit_bash_backfill_handle = {
            let storage = self.storage.clone();
            let projects_dir = self.projects_dir.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                use crate::import::coedit_backfill::BashReplay;
                for _ in 0..6 {
                    if shutdown.load(Ordering::SeqCst) {
                        return;
                    }
                    tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                }
                let settings = crate::hooks::install::default_settings_path().unwrap_or_default();
                let mut warned = false;
                loop {
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    let (storage, projects_dir, settings) =
                        (storage.clone(), projects_dir.clone(), settings.clone());
                    let result = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        crate::import::coedit_backfill::backfill_coedit_once(
                            &storage,
                            &projects_dir,
                            &settings,
                        )
                    })
                    .await;
                    match result {
                        Ok(Ok(BashReplay::Done)) => {}
                        Ok(Ok(BashReplay::WaitingOnHook)) => {
                            if !warned {
                                warned = true;
                                tracing::info!(
                                    "co-edit (Bash) history backfill waiting: the PostToolUse hook does not record Bash yet (run `csr-engine hook install --apply`)"
                                );
                            }
                            for _ in 0..60 {
                                if shutdown.load(Ordering::SeqCst) {
                                    return;
                                }
                                tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                            }
                            continue;
                        }
                        Ok(Ok(BashReplay::Ran(stats))) => {
                            let (_, inserted, skipped) = stats.totals();
                            tracing::info!(
                                files_scanned = stats.files_scanned,
                                events_found = stats.events_found,
                                inserted,
                                skipped,
                                already_live = stats.already_live_total(),
                                insert_errors = stats.insert_errors,
                                read_errors = stats.read_errors,
                                "co-edit (Bash) history backfill completed"
                            );
                            if !stats.complete() {
                                // No retry loop: the marker is unset, `status` reads
                                // `pending`, and the next daemon start runs the pass again.
                                tracing::warn!(
                                    "co-edit (Bash) history backfill incomplete; it runs again at the next daemon start"
                                );
                            }
                        }
                        Ok(Err(error)) => tracing::warn!(%error, "co-edit (Bash) backfill failed"),
                        Err(error) => tracing::warn!(%error, "co-edit (Bash) backfill panicked"),
                    }
                    return;
                }
            })
        };

        // Daemon-owned harness-strip job: reimports codex rollouts still
        // carrying pre-strip harness-marker content, in small (`HARNESS_
        // STRIP_V2_BATCH_SIZE`) idle-gated batches, one `heavy_work` permit
        // per batch rather than one held for a multi-hour, corpus-wide pass.
        // No cursor: `harness_strip_batch` requeries "still polluted" on
        // every call, so an interrupted run just leaves more for the next
        // tick — a restart resumes for free. See that function's doc for the
        // completion contract (`polluted_remaining == 0`, files-having only).
        let codex_harness_strip_handle = {
            let engine = Arc::new(crate::engine::Engine::from_parts(
                self.storage.clone(),
                self.embeddings.clone(),
                self.search.clone(),
                self.projects_dir.clone(),
            ));
            let storage = self.storage.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                let mut wait_secs = HARNESS_STRIP_BUSY_POLL_SECS;
                loop {
                    let ticks = (wait_secs / 10).max(1);
                    for _ in 0..ticks {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    if codex_import_disabled()
                        || !dream_cadence::is_idle(
                            off_worker::last_activity(&storage).await,
                            chrono::Utc::now(),
                            dream_cadence::idle_secs(),
                        )
                    {
                        wait_secs = HARNESS_STRIP_BUSY_POLL_SECS;
                        continue;
                    }
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown.as_ref())
                            .await
                    else {
                        return;
                    };
                    if codex_import_disabled()
                        || !dream_cadence::is_idle(
                            off_worker::last_activity(&storage).await,
                            chrono::Utc::now(),
                            dream_cadence::idle_secs(),
                        )
                    {
                        drop(permit);
                        wait_secs = HARNESS_STRIP_BUSY_POLL_SECS;
                        continue;
                    }
                    let batch_engine = engine.clone();
                    let batch_shutdown = shutdown.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        crate::import::codex_rollout::harness_strip_batch(
                            &batch_engine,
                            crate::import::codex_rollout::HARNESS_STRIP_V2_BATCH_SIZE,
                            batch_shutdown.as_ref(),
                        )
                    })
                    .await;
                    if let Ok(Ok(stats)) = &result {
                        if !stats.already_applied {
                            tracing::info!(
                                polluted_considered = stats.polluted_considered,
                                reimported = stats.reimported,
                                missing_file = stats.missing_file,
                                failed = stats.failed,
                                chunks_reimported = stats.chunks_reimported,
                                polluted_remaining = stats.polluted_remaining,
                                batch_secs = stats.batch_secs,
                                done = stats.done,
                                "Codex harness-strip batch completed"
                            );
                        }
                    }
                    wait_secs = harness_strip_next_wait_secs(
                        result.as_ref().ok().and_then(|inner| inner.as_ref().ok()),
                    );
                    match &result {
                        Ok(Ok(_)) => {}
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "Codex harness-strip batch failed")
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Codex harness-strip batch panicked")
                        }
                    }
                }
            })
        };
        let adapter_engine = Arc::new(crate::engine::Engine::from_parts_with_index_dir(
            self.storage.clone(),
            self.embeddings.clone(),
            self.search.clone(),
            self.projects_dir.clone(),
            self.index_dir.clone(),
        ));
        let agent_capture =
            crate::import::agent_transcripts::watch(adapter_engine.clone(), shutdown.clone());
        let codex_rollout_handle =
            codex_rollout_loop::spawn(adapter_engine, shutdown.clone(), heavy_work.clone());

        // Ratification loop — dialog-act scoring (interval via CSR_RATIFICATION_INTERVAL_SECS)
        let ratification_handle = {
            let storage = self.storage.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                ratification_loop(storage, shutdown).await;
            })
        };
        tracing::info!("ratification loop started");

        // Dream loop (v10) — periodic cadence-gated `dream_cadence::dream_loop`
        // cycle over the witness ledger. See that module's doc for cadence,
        // persistence, cancellation, monotonic scheduling, and the heavy
        // work permit it shares with the watcher and plans loop above.
        let dream_handle = {
            let engine = Arc::new(crate::engine::Engine::from_parts(
                self.storage.clone(),
                self.embeddings.clone(),
                self.search.clone(),
                self.projects_dir.clone(),
            ));
            let heavy_work = heavy_work.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                dream_cadence::dream_loop(engine, heavy_work, shutdown).await;
            })
        };
        tracing::info!("dream loop started (v10 \"dreaming\")");

        // TAD v2 release ancestry: git traversal is daemon-only and shares
        // the single heavy-work permit with watcher/plans/dream cycles.
        let ancestry_handle = {
            let storage = self.storage.clone();
            let heavy_work = heavy_work.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                ancestry_refresh_loop(storage, heavy_work, shutdown).await;
            })
        };
        tracing::info!("release-ancestry refresh loop started (TAD v2)");

        // Import catch-up sweep: reconciles import_state against the live
        // filesystem once at startup and every 30 minutes. Cloned before
        // `compaction_engine` is moved into the compaction loop below.
        let catchup_handle = {
            let storage = self.storage.clone();
            let projects_dir = self.projects_dir.clone();
            let engine = compaction_engine.clone();
            let heavy_work = heavy_work.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                relink::run(storage, projects_dir, engine, heavy_work, shutdown).await;
            })
        };
        tracing::info!("import catch-up sweep loop started");

        // Trained re-ranker: deterministic nightly label harvest, fit, and
        // chronological gate. It shares the single heavy-work permit and does
        // not invoke the narrative/LLM path.
        let trained_rerank_handle = {
            let storage = self.storage.clone();
            let embeddings = self.embeddings.clone();
            let search = self.search.clone();
            let heavy_work = heavy_work.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                trained_rerank::nightly_loop(storage, embeddings, search, heavy_work, shutdown)
                    .await;
            })
        };
        tracing::info!("trained re-ranker nightly loop started");

        // Memory health: the canary verdict at start, then the six-hour
        // known-item recall probe and duplicate-rate measurement, restart-safe
        // (the schedule is the persisted last attempt). It shares the single
        // heavy-work permit and yields to a due dream pass for a bounded time.
        let health_handle = {
            let storage = self.storage.clone();
            let embeddings = self.embeddings.clone();
            let search = self.search.clone();
            let heavy_work = heavy_work.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                crate::health::health_loop(storage, embeddings, search, heavy_work, shutdown).await;
            })
        };
        tracing::info!("memory health loop started");

        // Reaction-judge shadow mode: score new interactive (assistant tail,
        // human turn) pairs with every installed student and log the
        // probabilities. First pass after a minute, then every 15 minutes, under
        // the heavy-work permit; models load per pass and are dropped after it.
        // Nothing reads the scores back, so behaviour does not change.
        let reaction_shadow_handle = {
            let storage = self.storage.clone();
            let projects_dir = self.projects_dir.clone();
            let heavy_work = heavy_work.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                if crate::reaction_shadow::disabled() {
                    tracing::info!("reaction shadow loop disabled via CSR_NO_REACTION_SHADOW");
                    return;
                }
                let mut waits = 6;
                loop {
                    for _ in 0..waits {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    waits = 90;
                    let Some(models_root) = crate::reaction_shadow::models_dir() else {
                        continue;
                    };
                    if crate::reaction_shadow::installed_specs(&models_root).is_empty() {
                        continue;
                    }
                    let permit = match heavy_work.clone().acquire_owned().await {
                        Ok(permit) => permit,
                        Err(_) => return,
                    };
                    let s = storage.clone();
                    let projects_dir = projects_dir.clone();
                    let shutdown = shutdown.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        match crate::reaction_shadow::run_cycle(
                            &s,
                            &projects_dir,
                            &models_root,
                            crate::reaction_shadow::DEFAULT_MAX_SCORES_PER_CYCLE,
                            crate::reaction_shadow::DEFAULT_WINDOW_DAYS,
                            Some(&shutdown),
                        ) {
                            Ok(sum) if sum.scores_written > 0 || sum.errors > 0 => tracing::info!(
                                scores = sum.scores_written,
                                pairs_seen = sum.pairs_seen,
                                files_parsed = sum.files_parsed,
                                errors = sum.errors,
                                budget_exhausted = sum.budget_exhausted,
                                "reaction shadow pass"
                            ),
                            Ok(_) => {}
                            Err(e) => tracing::warn!("reaction shadow pass failed: {e}"),
                        }
                    })
                    .await;
                }
            })
        };

        // Compaction loop: every ~5 minutes, checks for the `needs_compaction`
        // marker a foreground process (`Engine::new` in an MCP server, hook, or
        // CLI query command) leaves when it finds the loaded HNSW cache
        // materially tombstoned but defers the full rebuild rather than block
        // its own startup on it (see `Engine::new`'s `orphans_material`
        // handling). The daemon is where that deferred work actually runs, out
        // of the request path.
        let compaction_handle = {
            // Built up front via `Self::compaction_engine`, over the
            // daemon's real index directory (`self.index_dir`, next to the
            // database) — independent of `self.projects_dir`
            // (`~/.claude/projects`) — so this engine's
            // `rebuild_search_index`/`dump_to_disk`/`clear_needs_compaction`
            // all act on the same directory the marker check below reads.
            // See that method's doc for why a plain `Engine::from_parts`
            // here is the WP-D low #5 bug.
            let engine = compaction_engine;
            let index_dir = self.index_dir.clone();
            let shutdown = shutdown.clone();
            let heavy_work = heavy_work.clone();
            tokio::spawn(async move {
                loop {
                    for _ in 0..30 {
                        if shutdown.load(Ordering::SeqCst) {
                            return;
                        }
                        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
                    }
                    compact_if_marked(&engine, &index_dir, &heavy_work, &shutdown).await;
                }
            })
        };
        tracing::info!("compaction loop started (needs_compaction marker consumer)");

        let gemma_handle = crate::index_gen::gemma::spawn(db_path.clone(), shutdown.clone());
        let regen_handle = regen_task::spawn(
            self.storage.clone(),
            self.search.clone(),
            self.index_dir.clone(),
            db_path.clone(),
            heavy_work.clone(),
            shutdown.clone(),
        );
        tracing::info!("vector generation regeneration loop started");

        // Journal v4 dream server (locked decision 7: daemon-hosted, always
        // on, stable loopback port, bookmarkable). It binds 127.0.0.1 only
        // and serves read-only routes. `spawn_for_daemon` returns `None`
        // when `CSR_NO_JOURNAL_SERVER=1`, and the task it does spawn logs
        // and returns on any bind/serve failure rather than propagating —
        // a busy port must never take the daemon down. It shares the same
        // `Arc<AtomicBool>` every other loop uses, so shutdown is one flag.
        let journal_handle =
            crate::journal::spawn_for_daemon(self.storage.clone(), shutdown.clone());
        let prompt_handle = crate::hooks::prompt_transport::spawn_for_daemon(
            Arc::new(crate::engine::Engine::from_parts_with_index_dir(
                self.storage.clone(),
                self.embeddings.clone(),
                self.search.clone(),
                self.projects_dir.clone(),
                self.index_dir.clone(),
            )),
            shutdown.clone(),
        );
        if journal_handle.is_some() {
            tracing::info!("journal server started (v10.1 journal v4)");
        }
        let heartbeat_handle = {
            let shutdown = shutdown.clone();
            let db_path = db_path.clone();
            tokio::spawn(async move {
                let every = crate::search::vector_ipc::HEARTBEAT_EVERY;
                let mut last = std::time::Instant::now();
                while !shutdown.load(Ordering::SeqCst) {
                    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                    if last.elapsed() >= every {
                        crate::search::vector_ipc::write_heartbeat_for_database(&db_path);
                        last = std::time::Instant::now();
                    }
                }
            })
        };
        // MCP servers started while this daemon is live search through it
        // instead of loading their own index and model. Its own shutdown
        // flag: it keeps answering through the whole teardown below, so a
        // restart's gap is only the new daemon's startup.
        let vector_shutdown = Arc::new(AtomicBool::new(false));
        let vector_handle = crate::search::vector_ipc::spawn_for_daemon(
            self.embeddings.clone(),
            self.search.clone(),
            &db_path,
            vector_shutdown.clone(),
            sync_nudge,
        );

        // A replacement or a termination signal starts teardown.
        let (exit_code, stop_reason) = match replacement_watch_handle {
            Some(mut handle) => {
                let stop =
                    shutdown_reason(wait_for_termination_signal(), Some(&mut handle)).await?;
                if stop.0 == 0 {
                    // Signal won the race; the replacement watch is no
                    // longer useful — stop it rather than leaving it polling.
                    handle.abort();
                }
                stop
            }
            None => (0, wait_for_termination_signal().await?),
        };
        let stop_started = std::time::Instant::now();
        stop_signal::record_stop(stop_reason);

        // Signal all loops to stop
        shutdown.store(true, Ordering::SeqCst);

        // Late index writers suppress the final flush.
        use stop_joins::Join;
        let mut joins = vec![
            Join::new("prompt", false, prompt_handle),
            Join::new("agy_meter", false, agy_meter),
            Join::new("nightly_backup", false, nightly_backup),
            Join::new("message_parts", false, message_parts),
            Join::new("index_sync", true, index_sync_handle),
            Join::new("extraction", false, extraction_handle),
            Join::new("consolidation", false, consolidation_handle),
            Join::new("maintenance", false, maintenance_handle),
            Join::new("bridge_lead", false, bridge_lead_handle),
            Join::new("provenance_cache", false, provenance_cache_handle),
            Join::new("registry", false, registry_handle),
            Join::new("assertions", false, assertions_handle),
            Join::new("plans", true, plans_handle),
            Join::new("codex_rollout", true, codex_rollout_handle),
            Join::new("agent_capture", true, agent_capture),
            Join::new("catchup", true, catchup_handle),
            Join::new("codex_harness_strip", true, codex_harness_strip_handle),
            Join::new("codex_restamp", false, codex_restamp_handle),
            Join::new("coedit_bash_backfill", false, coedit_bash_backfill_handle),
            Join::new("memory_registry", false, memory_registry_handle),
            Join::new("mirror", false, mirror_handle),
            Join::new("provenance_backfill", false, provenance_backfill_handle),
            Join::new("entrypoint_backfill", false, entrypoint_backfill_handle),
            Join::new("secret_sweep", false, secret_sweep_handle),
            Join::new(
                "queued_prompt_backfill",
                false,
                queued_prompt_backfill_handle,
            ),
            Join::new("ratification", false, ratification_handle),
            Join::new("dream", false, dream_handle),
            Join::new("ancestry", false, ancestry_handle),
            Join::new("trained_rerank", false, trained_rerank_handle),
            Join::new("health", false, health_handle),
            Join::new("reaction_shadow", false, reaction_shadow_handle),
            Join::new("compaction", true, compaction_handle),
            Join::new("regen", false, regen_handle),
        ];
        joins
            .extend(keepwarm.map(|w| Join::new("index_keepwarm", false, tokio::spawn(w.finish()))));
        joins.extend(narrator_handle.map(|h| Join::new("narrator", false, h)));
        joins.extend(gemma_handle.map(|h| Join::new("gemma_backfill", true, h)));
        joins.extend(graph_drain_handle.map(|h| Join::new("graph_drain", false, h)));
        joins.extend(codemap_handle.map(|h| Join::new("codemap", false, h)));
        joins.extend(journal_handle.map(|h| Join::new("journal", false, h)));
        let deadline = tokio::time::Instant::now() + stop_joins::JOIN_BUDGET;
        let joined = stop_joins::join_until(deadline, joins).await;
        if let Some(line) = stop_joins::late_line(&joined) {
            eprintln!("{line}");
        }
        watcher_handle.abort(); // Watcher uses notify which doesn't check shutdown flag

        // Flush HNSW index to disk before exit. A busy maintenance run, a late
        // index writer, or an index lock still held after 5 s skips it.
        let operation = self.storage.publication_lock(&self.index_dir);
        let tail = std::time::Duration::from_secs(5);
        let idx = if joined.flush_is_safe() {
            tokio::time::timeout(tail, self.search.write()).await.ok()
        } else {
            None
        };
        if let (Ok(operation), Some(mut idx)) = (operation, idx) {
            if idx.is_dirty() {
                let chunk_count = self.storage.count_chunk_embeddings().unwrap_or(0);
                let refl_count = self.storage.count_reflection_embeddings().unwrap_or(0);
                if let Err(e) =
                    idx.dump_to_disk_locked(&self.index_dir, chunk_count, refl_count, &operation)
                {
                    tracing::warn!(error = %e, "failed to flush HNSW index on shutdown");
                } else {
                    tracing::info!("HNSW index flushed to disk on shutdown");
                }
            }
        }
        let last = std::time::Duration::from_secs(2);
        let _ = tokio::time::timeout(last, heartbeat_handle).await;
        // Last: MCP servers kept searching through the teardown.
        vector_shutdown.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(last, vector_handle).await;

        if let Some(path) = run_record_path {
            crate::binary_identity::remove_run_record(&path);
        }

        stop_signal::record_exit(stop_reason, stop_started, exit_code);
        Ok(exit_code)
    }
}

mod stop_joins;
mod stop_signal;
use stop_signal::{shutdown_reason, wait_for_termination_signal};

/// `csr-engine daemon --serve-only`: the prompt socket on a warm engine and
/// nothing else. No import, watcher, enrichment, dream, narrative, journal or
/// compaction cycle runs, and the engine's connections are `query_only`, so a
/// bench measures the hook path alone and the database is left as it was.
/// SIGTERM or Ctrl+C stops the server and removes the socket before this returns.
pub async fn serve_only(engine: Arc<crate::engine::Engine>) -> Result<()> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let mut server = crate::hooks::prompt_transport::spawn_serve_only(engine, shutdown.clone());
    let signalled = tokio::select! {
        // The server task ends on its own only when it could not bind.
        _ = &mut server => anyhow::bail!("prompt socket could not start"),
        signalled = wait_for_termination_signal() => signalled,
    };
    shutdown.store(true, Ordering::SeqCst);
    // The accept loop polls the flag every 100 ms; the socket file goes with it.
    let _ = server.await;
    signalled.map(|_| ())
}

/// Resolves once the shutdown flag is set. Used to race a bounded-duration
/// background task (e.g. the compaction rebuild) against graceful shutdown
/// without polling the flag inline in the task itself.
pub(crate) async fn wait_for_shutdown(shutdown: &AtomicBool) {
    while !shutdown.load(Ordering::SeqCst) {
        tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
    }
}

/// One compaction check-and-rebuild step: consumes the `needs_compaction`
/// marker under `index_dir` (if present) by rebuilding `engine`'s search
/// index. Factored out of the compaction loop so the loop-level wiring
/// (marker check → heavy-work permit → shutdown race), not just
/// `Engine::rebuild_search_index` in isolation, is directly callable from a
/// test with `engine`'s `projects_dir` and `index_dir` unrelated — the same
/// shape as the real daemon (see `compaction_engine_writes_to_the_daemons_real_index_dir`,
/// which previously called `rebuild_search_index` directly and so never
/// exercised this function's marker/select! wiring at all).
///
/// The streaming rebuild takes ~11 min on the real corpus and does not check
/// the shutdown flag mid-stream (hnsw insert has no cancellation point).
/// Race it against shutdown rather than awaiting it unconditionally: if
/// shutdown wins, abandon this rebuild without swapping the index or
/// touching the marker — the on-disk generation stays exactly as valid as it
/// was before compaction started (tombstoned but still fully reconciled),
/// and this function returns immediately so the daemon's shutdown sequence
/// does not hang for the rebuild's remaining wall time. The detached
/// `spawn_blocking` thread inside `rebuild_search_index` keeps running to
/// completion in the background regardless — nothing awaits its result once
/// this select arm is dropped, so it can neither swap the index nor race the
/// final shutdown flush. `main`'s `runtime.shutdown_timeout` bounds how long
/// the process itself waits for that abandoned thread on exit.
///
/// Returns `true` when a rebuild was attempted (whether it completed or was
/// abandoned on shutdown), `false` when there was no marker to consume or
/// the heavy-work semaphore was closed.
async fn compact_if_marked(
    engine: &crate::engine::Engine,
    index_dir: &Path,
    heavy_work: &Arc<Semaphore>,
    shutdown: &AtomicBool,
) -> bool {
    if !crate::search::needs_compaction(index_dir) {
        return false;
    }
    let permit = match heavy_work.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => return false,
    };
    // WP-D low: recheck shutdown at the acquire/handoff boundary, BEFORE
    // ever touching `engine.rebuild_search_index()`. A bare `acquire_owned`
    // followed directly by `select!` still starts the ~11-min
    // `spawn_blocking` stream: `spawn_blocking` dispatches its closure onto
    // the blocking thread pool as soon as the enclosing async fn is polled
    // once (the very first thing `rebuild_search_index` does), which
    // happens whether or not `select!` goes on to pick that branch. If the
    // compaction loop was waiting behind another `heavy_work` holder and
    // shutdown arrives while it waits, it gets the permit with shutdown
    // already set — `select!` is unbiased and may poll the rebuild branch
    // first regardless, so the expensive stream starts on a background
    // thread and burns CPU for the rest of its run even though its result
    // is discarded (this function returns before ever awaiting it, per the
    // "detached thread" doc above). Checking shutdown here, before
    // `rebuild_search_index()` is ever called, skips dispatching that
    // doomed work entirely. Not a correctness bug — the marker and the
    // on-disk generation are left exactly as untouched either way — so
    // there is no new observable-behavior regression test for this hunk;
    // it's caught by the existing `compact_if_marked_*` tests continuing to
    // pass unchanged.
    if shutdown.load(Ordering::SeqCst) {
        tracing::info!(
            "compaction rebuild abandoned before starting — shutdown requested \
             while waiting for the heavy-work permit, needs_compaction marker \
             left in place for the next daemon start"
        );
        drop(permit);
        return true;
    }
    tracing::info!("needs_compaction marker found — rebuilding HNSW index");
    tokio::select! {
        result = engine.rebuild_search_index() => {
            match result {
                Ok((chunks, reflections)) => {
                    tracing::info!(
                        chunks,
                        reflections,
                        "compaction rebuild complete, needs_compaction cleared"
                    );
                    // The rebuild streamed every vector into the heap and
                    // has just published them: serve them from the map.
                    if let Err(e) = engine.remap_published().await {
                        tracing::warn!(error = %e, "index remap after compaction failed");
                    }
                }
                Err(e) => tracing::warn!(error = %e, "compaction rebuild failed"),
            }
        }
        _ = wait_for_shutdown(shutdown) => {
            tracing::info!(
                "compaction rebuild abandoned — shutdown requested, \
                 needs_compaction marker left in place for the next daemon start"
            );
            drop(permit);
            return true;
        }
    }
    drop(permit);
    true
}

/// Acquire the daemon's serialized heavy-work slot, then recheck shutdown at
/// the handoff boundary. A loop may begin waiting before shutdown and acquire
/// only afterward; returning `None` drops that permit without starting work.
async fn acquire_heavy_work_unless_shutdown(
    heavy_work: Arc<Semaphore>,
    shutdown: &AtomicBool,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    let permit = heavy_work.acquire_owned().await.ok()?;
    if shutdown.load(Ordering::SeqCst) {
        return None;
    }
    Some(permit)
}

fn finish_ancestry_refresh<T>(
    storage: &Storage,
    result: std::result::Result<anyhow::Result<T>, tokio::task::JoinError>,
) -> anyhow::Result<T> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            crate::storage::ancestry::invalidate_ancestry_cache(storage)?;
            Err(error)
        }
        Err(error) => {
            crate::storage::ancestry::invalidate_ancestry_cache(storage)?;
            Err(error.into())
        }
    }
}

async fn ancestry_refresh_once(
    storage: Arc<Storage>,
    heavy_work: Arc<Semaphore>,
    shutdown: &AtomicBool,
) -> anyhow::Result<Option<usize>> {
    if shutdown.load(Ordering::SeqCst) {
        return Ok(None);
    }

    let refresh_storage = storage.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        crate::storage::ancestry::prepare_ancestry_refresh(
            &refresh_storage,
            &chrono::Utc::now().to_rfc3339(),
        )
    })
    .await;
    let mut refresh = finish_ancestry_refresh(&storage, prepared)?;

    for repository in refresh.repositories() {
        if shutdown.load(Ordering::SeqCst) {
            crate::storage::ancestry::invalidate_ancestry_cache(&storage)?;
            return Ok(None);
        }
        let Some(permit) = acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown).await
        else {
            crate::storage::ancestry::invalidate_ancestry_cache(&storage)?;
            return Ok(None);
        };
        let walked = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Ok(refresh.walk_repository(&repository))
        })
        .await;
        refresh = finish_ancestry_refresh(&storage, walked)?;
    }

    if shutdown.load(Ordering::SeqCst) {
        crate::storage::ancestry::invalidate_ancestry_cache(&storage)?;
        return Ok(None);
    }
    let publish_storage = storage.clone();
    let published = tokio::task::spawn_blocking(move || refresh.publish(&publish_storage)).await;
    finish_ancestry_refresh(&storage, published).map(Some)
}

/// One assertions freshness check: rebuild only when a ledger, a verdict, a
/// proposal or the decisions file changed since the last build (see
/// `Storage::ensure_assertions_fresh`). Fails open.
fn assertions_refresh_once(storage: &Storage, db_path: &Path) {
    let decisions = crate::storage::assertions::default_decisions_path(db_path);
    match storage.ensure_assertions_fresh(decisions.as_deref()) {
        Ok(Some(report)) => {
            let rows: i64 = report.by_source_state.values().sum();
            tracing::info!(rows, ms = report.elapsed_ms, "assertions rebuilt");
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "assertions refresh failed open"),
    }
}

/// Check the assertions at once, then every five minutes. The check is three
/// aggregates and a file hash; only a changed input pays for a rebuild.
async fn assertions_refresh_loop(
    storage: Arc<Storage>,
    db_path: PathBuf,
    shutdown: Arc<AtomicBool>,
) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        let (s, p) = (storage.clone(), db_path.clone());
        let _ = tokio::task::spawn_blocking(move || assertions_refresh_once(&s, &p)).await;
        for _ in 0..30 {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(crate::runtime::loop_tick(10)).await;
        }
    }
}

/// Refresh immediately, then once per hour. A fixed post-cycle delay makes
/// cadence deterministic and avoids overlapping refreshes. Git/repository
/// errors are handled per repository by the refresh implementation and leave
/// those conversations neutral (no cache row).
async fn ancestry_refresh_loop(
    storage: Arc<Storage>,
    heavy_work: Arc<Semaphore>,
    shutdown: Arc<AtomicBool>,
) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        match ancestry_refresh_once(storage.clone(), heavy_work.clone(), &shutdown).await {
            Ok(Some(count)) => {
                tracing::debug!(count, "release-ancestry cache refreshed")
            }
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "release-ancestry refresh failed open")
            }
        }

        // Shutdown-aware one-hour delay, matching the daemon's existing
        // ten-second polling convention.
        for _ in 0..360 {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(crate::runtime::loop_tick(10)).await;
        }
    }
}

/// Blocks until the daemon is idle (per `dream_cadence::is_idle`) or
/// shutdown is requested. Returns `false` on shutdown (caller should stop),
/// `true` once idle. Polls on the same ten-second cadence as the rest of
/// this file's shutdown-aware loops.
async fn wait_until_idle_or_shutdown(storage: &Arc<Storage>, shutdown: &AtomicBool) -> bool {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return false;
        }
        if dream_cadence::is_idle(
            off_worker::last_activity(storage).await,
            chrono::Utc::now(),
            dream_cadence::idle_secs(),
        ) {
            return true;
        }
        tokio::time::sleep(crate::runtime::loop_tick(10)).await;
    }
}

/// Runs `import::catchup::catchup_sweep` once the daemon is idle, then every
/// 30 minutes (also idle-gated). Each stale file's actual reimport acquires
/// its own `heavy_work` permit rather than holding one across the whole scan
/// — a large sweep (thousands of untouched-but-recent files) must not starve
/// the live watcher for the entire pass, the same discipline
/// `ancestry_refresh_loop` uses per-repository above.
///
/// Idle-gated the same way `provenance_backfill_handle` is (two-phase check:
/// once before the pass starts, once more per file after the permit is
/// acquired): unlike that loop's small fixed batches, this sweep can touch
/// thousands of files in one pass on the live corpus (dry run: 22k scanned,
/// 522 stale), so if it started unconditionally at daemon startup or on
/// every 30-minute tick it would compete with an active user for
/// `heavy_work` for the whole first pass. The per-file re-check means an
/// activity resumption mid-sweep defers every remaining file in that pass
/// (see `import::catchup::DEFERRED_NOT_IDLE`) rather than running to
/// completion regardless of load; deferred files stay stale and are picked
/// up by the next sweep.
async fn catchup_loop(
    storage: Arc<Storage>,
    projects_dir: PathBuf,
    engine: Arc<crate::engine::Engine>,
    heavy_work: Arc<Semaphore>,
    shutdown: Arc<AtomicBool>,
    idle: &tokio::sync::Notify,
) {
    loop {
        if !wait_until_idle_or_shutdown(&storage, &shutdown).await {
            return;
        }
        idle.notify_one();
        let now = chrono::Utc::now();
        let sweep_engine = engine.clone();
        let sweep_heavy_work = heavy_work.clone();
        let sweep_shutdown = shutdown.clone();
        let result = crate::import::catchup::catchup_sweep(
            &storage,
            &projects_dir,
            now,
            move |path, _project_name| {
                let engine = sweep_engine.clone();
                let heavy_work = sweep_heavy_work.clone();
                let shutdown = sweep_shutdown.clone();
                async move {
                    if !dream_cadence::is_idle(
                        off_worker::last_activity(engine.storage()).await,
                        chrono::Utc::now(),
                        dream_cadence::idle_secs(),
                    ) {
                        return Err(anyhow::anyhow!(crate::import::catchup::DEFERRED_NOT_IDLE));
                    }
                    let Some(permit) =
                        acquire_heavy_work_unless_shutdown(heavy_work, &shutdown).await
                    else {
                        return Err(anyhow::anyhow!(
                            "daemon shutting down before catch-up import"
                        ));
                    };
                    // Re-check after the (possibly long) wait for a permit —
                    // activity may have resumed while we were queued.
                    if !dream_cadence::is_idle(
                        off_worker::last_activity(engine.storage()).await,
                        chrono::Utc::now(),
                        dream_cadence::idle_secs(),
                    ) {
                        drop(permit);
                        return Err(anyhow::anyhow!(crate::import::catchup::DEFERRED_NOT_IDLE));
                    }
                    let result = crate::import::watcher::import_file_content_diff_off_worker(
                        engine.storage().clone(),
                        engine.embeddings().clone(),
                        engine.search().clone(),
                        engine.projects_dir().to_path_buf(),
                        path,
                    )
                    .await;
                    drop(permit);
                    result
                }
            },
        )
        .await;

        match result {
            Ok(summary) => {
                tracing::info!(
                    scanned = summary.scanned,
                    stale = summary.stale,
                    reimported = summary.reimported,
                    skipped = summary.skipped,
                    failed = summary.failed,
                    deferred = summary.deferred,
                    "import catch-up sweep completed"
                );
                if let Err(e) = storage.set_meta(
                    crate::import::catchup::CATCHUP_LAST_META_KEY,
                    &summary.to_meta_json(now),
                ) {
                    tracing::warn!(error = %e, "failed to persist import_catchup_last");
                }
                if summary.reimported > 0 {
                    if let Err(e) = storage.bump_meta_counter_by(
                        crate::import::catchup::CATCHUP_REIMPORTED_COUNTER,
                        summary.reimported as u64,
                    ) {
                        tracing::warn!(
                            error = %e,
                            "failed to persist import_catchup_reimported counter"
                        );
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "import catch-up sweep failed (non-fatal)");
            }
        }

        if let Err(error) = tail_heal::run(&engine, &heavy_work, &shutdown).await {
            tracing::warn!(%error, "tail repair deferred");
        }
        // Shutdown-aware 30-minute delay, polling every ten seconds.
        for _ in 0..180 {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(crate::runtime::loop_tick(10)).await;
        }
    }
}

/// Layer 2 extraction loop: finds conversations needing V3 extraction and processes them.
async fn extraction_loop(
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    interval_secs: u64,
    shutdown: Arc<AtomicBool>,
    projects_dir: PathBuf,
) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            tracing::info!("extraction loop: shutdown signal received");
            break;
        }
        // Each pass parses whole transcripts and runs extract_v3 synchronously:
        // keep it off the async workers (see `runtime::run_off_worker`).
        let (s, e, i, p) = (
            storage.clone(),
            embeddings.clone(),
            search.clone(),
            projects_dir.clone(),
        );
        let pass = crate::runtime::run_off_worker(move || async move {
            extraction_loop_inner(&s, &e, &i, &p).await
        })
        .await
        .and_then(|result| result);
        if let Err(e) = pass {
            tracing::warn!(error = %e, "extraction loop iteration failed (non-fatal)");
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(interval_secs)).await;
    }
}

async fn ratification_loop(storage: Arc<Storage>, shutdown: Arc<AtomicBool>) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            tracing::info!("ratification loop: shutdown signal received");
            break;
        }
        if crate::daemon::ratification::check_disabled() {
            // logged once inside check_disabled via Once
        } else if let Err(e) = ratification_loop_inner(&storage).await {
            tracing::warn!(error = %e, "ratification loop iteration failed (non-fatal)");
        }
        let secs: u64 = std::env::var("CSR_RATIFICATION_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20);
        tokio::time::sleep(tokio::time::Duration::from_secs(secs)).await;
    }
}

async fn ratification_loop_inner(storage: &Arc<Storage>) -> Result<()> {
    let unenriched = crate::daemon::ratification::next_due(storage)?;
    for (conv_id, _file_path) in &unenriched {
        if let Err(e) = crate::daemon::ratification::process_ratification(storage, conv_id).await {
            crate::daemon::ratification::record_failure(storage, conv_id, &e);
        }
    }
    Ok(())
}

async fn extraction_loop_inner(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    projects_dir: &Path,
) -> Result<()> {
    let unenriched = scans::to_extract(storage)?;
    if unenriched.is_empty() {
        return Ok(());
    }

    tracing::info!(count = unenriched.len(), "processing V3 extraction queue");

    for (conv_id, file_path) in &unenriched {
        // Source JSONL may have been deleted or rotated out of ~/.claude/projects.
        // Mark it permanently unavailable so it stops re-queuing every tick (retry storm).
        if !Path::new(file_path).exists() {
            tracing::debug!(conv = %conv_id, %file_path, "V3 source file missing; marking unavailable");
            let _ =
                storage.mark_enrichment_unavailable(conv_id, "extracted_v3", "source file missing");
            continue;
        }
        if let Err(e) = process_v3_extraction(
            storage,
            embeddings,
            search,
            conv_id,
            Path::new(file_path),
            projects_dir,
        )
        .await
        {
            tracing::warn!(conv = %conv_id, error = %e, "V3 extraction failed");
            let _ = storage.mark_enrichment_failed(conv_id, "extracted_v3", &e.to_string());
        }
    }

    Ok(())
}

/// Process V3 extraction for a single conversation. `projects_dir` derives the
/// REAL project the same way the importer does
/// (`import::project_for_conversation_or_attribution`, built on
/// `import::derive_conversation_attribution`), from `file_path`'s position
/// under it — not from `chunks.project_name`. For an agent sidechain
/// transcript (`<project>/<session>/subagents/agent-*.jsonl`) the chunk row's
/// project is the daemon-side rescope target, `"subagents"`, until
/// `rescope_sidechain_conversation` runs; that only fires when the file is
/// (re)discovered, so a conversation whose source file was later deleted can
/// never get rescoped and this write would otherwise inherit the wrong
/// project forever (live: 1,201 reflections tagged `project_subagents`). When
/// `file_path` itself sits outside `projects_dir` (a temp path, a codex/grok
/// rollout), the path attribution resolves to `"unknown"` and
/// `project_for_conversation_or_attribution` falls back to the chunk row
/// instead — an `"unknown"` tag would otherwise be dropped outright by the
/// (b) hard project-scope gate under any explicit scope.
async fn process_v3_extraction(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    conv_id: &str,
    file_path: &Path,
    projects_dir: &Path,
) -> Result<()> {
    let _operation = storage.operation_lock()?;
    let messages = import::parse_jsonl_messages_for_search(file_path)?;
    if messages.is_empty() {
        // The end of its session reads it once more (`hooks/session_end.rs`).
        return storage.mark_enrichment_unavailable(conv_id, "extracted_v3", "no messages");
    }

    let result = extraction::extract_v3(&messages);
    // Row-level support: the V3 index is a deterministic reduction of the whole
    // transcript, so its floor is the transcript's floor (Unknown if unreadable).
    let inputs = import::transcript_inputs_or_unknown(storage, file_path, conv_id);

    // Embed the search_index
    let search_index = result.search_index.clone();
    let emb = embeddings.clone();
    let embeddings_vec =
        tokio::task::spawn_blocking(move || emb.embed(&[search_index.as_str()])).await??;

    if let Some(embedding) = embeddings_vec.into_iter().next() {
        let reflection_id = format!("extracted_v3_{conv_id}");

        // Build rich content: search_index + signature metadata
        let sig_json = serde_json::to_string(&result.signature).unwrap_or_default();
        let content = format!(
            "{}\n\n---\nSignature: {}\nContext:\n{}",
            result.search_index, sig_json, result.context_cache
        );

        // Add project tag so project-scoped search can filter (Codex H-2 fix).
        // Derived from `file_path` the same way the importer attributes a
        // transcript, not from `chunks.project_name` — see this function's
        // doc comment for why the chunk row can be permanently wrong for a
        // sidechain whose source file later disappears.
        let project = import::project_for_conversation_or_attribution(
            storage,
            projects_dir,
            file_path,
            conv_id,
        );
        let tags = vec![
            "narrative_extracted_v3".to_string(),
            format!("conv_{conv_id}"),
            format!("status_{}", result.signature.completion_status),
            format!("project_{}", project),
        ];

        // Store the V3 reflection with its support set
        let fence = storage.change_fence()?;
        storage.insert_derived_reflection(&reflection_id, &content, &tags, &embedding, &inputs)?;
        {
            // Supersede Layer 1: delete heuristic reflection if it exists. The
            // storage calls come before the write guard, which covers only the
            // in-memory index updates (a prompt's search needs the read lock).
            let superseded = match storage.get_enrichment_reflection_id(conv_id, "heuristic") {
                Ok(Some(old_id)) => {
                    let _ = storage.delete_reflection(&old_id);
                    Some(old_id)
                }
                _ => None,
            };
            let mut idx = search.write().await;
            // Past the fence the index sync replays both changes in order.
            if !idx.defers_to_sync(true, fence) {
                idx.insert_reflection(reflection_id.clone(), embedding);
                if let Some(old_id) = superseded {
                    idx.remove_reflection(&old_id);
                }
            }
        } // Write lock released before context_cache embed

        storage.mark_enrichment_completed(conv_id, "extracted_v3", &reflection_id)?;
        tracing::debug!(conv = %conv_id, "Layer 2 V3 extraction complete (supersedes Layer 1)");

        // Persist context_cache as linked reflection for error recovery retrieval
        if !result.context_cache.trim().is_empty() {
            let cache_id = format!("v3_cache_{}", conv_id);
            let project = import::project_for_conversation_or_attribution(
                storage,
                projects_dir,
                file_path,
                conv_id,
            );
            let cache_tags = vec![
                "context_cache".to_string(),
                "error_recovery".to_string(),
                format!("conv_{}", conv_id),
                format!("project_{}", project),
            ];
            let cache_emb = embeddings.clone();
            let cache_text = result.context_cache.clone();
            if let Ok(Ok(cache_embedding)) =
                tokio::task::spawn_blocking(move || cache_emb.embed(&[cache_text.as_str()])).await
            {
                if let Some(cache_vec) = cache_embedding.into_iter().next() {
                    let _ = storage.insert_derived_reflection(
                        &cache_id,
                        &result.context_cache,
                        &cache_tags,
                        &cache_vec,
                        &inputs,
                    );
                    {
                        let mut idx = search.write().await;
                        idx.insert_reflection(cache_id, cache_vec);
                    }
                }
            }
        }
    }

    Ok(())
}

/// Minimum JSONL file size (50KB) for AI narrative generation.
/// Files smaller than this are trivial/subagent sessions not worth the ~$0.012/conversation cost.
const MIN_FILE_SIZE: u64 = 50_000;

/// Layer 3 narrator loop: accumulates conversations and submits batch API requests.
#[allow(clippy::too_many_arguments)]
async fn narrator_loop(
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    client: Arc<dyn BatchClient>,
    batch_size: usize,
    batch_time_secs: u64,
    poll_interval_secs: u64,
    shutdown: Arc<AtomicBool>,
) {
    let mut last_batch_time = tokio::time::Instant::now();
    let mut recovered = false;

    loop {
        if shutdown.load(Ordering::SeqCst) {
            tracing::info!("narrator loop: shutdown signal received");
            break;
        }
        if !recovered {
            match storage.recover_narrative_batches() {
                Ok(batches) => {
                    for (batch_id, conversations) in batches {
                        spawn_batch_poll(
                            storage.clone(),
                            embeddings.clone(),
                            search.clone(),
                            client.clone(),
                            batch_id,
                            conversations,
                            poll_interval_secs,
                            shutdown.clone(),
                        );
                    }
                    recovered = true;
                }
                Err(error) => {
                    tracing::warn!(%error, "narrative recovery deferred");
                    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                    continue;
                }
            }
        }
        if let Err(e) = off_worker::narrator_pass(
            &storage,
            &embeddings,
            &search,
            &client,
            batch_size,
            batch_time_secs,
            poll_interval_secs,
            &mut last_batch_time,
            &shutdown,
        )
        .await
        {
            tracing::warn!(error = %e, "narrator loop iteration failed (non-fatal)");
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(60)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn narrator_loop_inner(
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
    let unenriched = storage.get_unenriched_conversations("ai_narrative", batch_size)?;
    let time_elapsed = last_batch_time.elapsed().as_secs() >= batch_time_secs;

    // Submit batch when enough conversations accumulate or timeout
    if unenriched.len() >= batch_size || (time_elapsed && !unenriched.is_empty()) {
        tracing::info!(count = unenriched.len(), "submitting AI narrative batch");

        // Build batch requests
        let skill_prompt = load_skill_prompt();
        let mut requests = Vec::new();

        for (conv_id, file_path) in &unenriched {
            // Skip tiny files (subagent/initialization sessions) — not worth API cost
            let path = Path::new(file_path);
            if let Ok(meta) = std::fs::metadata(path) {
                if meta.len() < MIN_FILE_SIZE {
                    let _ = storage.mark_enrichment_completed(
                        conv_id,
                        "ai_narrative",
                        "skipped_too_small",
                    );
                    tracing::debug!(
                        conv = %conv_id,
                        size = meta.len(),
                        min = MIN_FILE_SIZE,
                        "skipping tiny conversation for AI narrative"
                    );
                    continue;
                }
            }

            let messages = import::parse_jsonl_messages_for_search(path)?;
            if messages.is_empty() {
                continue;
            }

            let prompt = build_narrative_prompt(&skill_prompt, &messages);
            // Freeze the support set now: the narrative is stored later from a
            // batch result, when the transcript may have changed or vanished.
            // A failed manifest write fails closed (the stored narrative reads
            // an incomplete manifest and lands Unknown).
            let inputs = import::transcript_inputs_or_unknown(storage, path, conv_id);
            if let Err(e) = storage.record_narrative_request_inputs(conv_id, &inputs) {
                tracing::warn!(conv = %conv_id, error = %e, "narrative request manifest not recorded");
            }
            requests.push(BatchRequest {
                custom_id: conv_id.clone(),
                prompt,
            });
        }

        if requests.is_empty() {
            return Ok(());
        }

        // Collect submitted IDs before requests is moved (Codex M-1)
        let submitted_ids: Vec<String> = requests.iter().map(|r| r.custom_id.clone()).collect();

        // Submit batch
        let batch_id = client.create_batch(requests).await?;
        tracing::info!(batch_id = %batch_id, "batch submitted");

        // Store prompt hash for re-enrichment detection (D-11)
        let hash = prompt_hash(&skill_prompt);
        // Keep the returned identity in this iteration until every row is
        // durable. Returning on a write error would allow the next iteration
        // to submit the same conversations again. Even shutdown waits here:
        // dropping an accepted provider id would make it unrecoverable.
        for conv_id in &submitted_ids {
            while let Err(error) = storage.set_batch_id(conv_id, &batch_id, &hash) {
                tracing::warn!(%batch_id, %conv_id, %error, "batch id persistence deferred; retrying before new submissions");
                tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
            }
        }
        let submitted = unenriched
            .into_iter()
            .filter(|(id, _)| submitted_ids.contains(id))
            .collect();

        spawn_batch_poll(
            storage.clone(),
            embeddings.clone(),
            search.clone(),
            client.clone(),
            batch_id,
            submitted,
            poll_interval_secs,
            shutdown.clone(),
        );

        *last_batch_time = tokio::time::Instant::now();
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_batch_poll(
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    client: Arc<dyn BatchClient>,
    batch_id: String,
    conversations: Vec<(String, String)>,
    poll_interval_secs: u64,
    shutdown: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        if let Err(error) = poll_batch_results(
            &storage,
            &embeddings,
            &search,
            &client,
            &batch_id,
            &conversations,
            poll_interval_secs,
            &shutdown,
        )
        .await
        {
            tracing::warn!(%error, "batch polling failed; stored batch id retained for restart");
        }
    });
}

fn build_narrative_prompt(skill_prompt: &str, messages: &[serde_json::Value]) -> String {
    // Sample first 50 + last 50 messages to capture both context and resolution.
    let mut summary = String::new();
    let max_prompt_chars: usize = 100_000;
    let total = messages.len();
    let head = 50.min(total);
    let tail_start = if total > 100 { total - 50 } else { head };
    for message in messages[..head].iter().chain(messages[tail_start..].iter()) {
        let line = serde_json::to_string(message).unwrap_or_default();
        if summary.len() + line.len() > max_prompt_chars {
            break;
        }
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&line);
    }

    // XML boundary tags separate system prompt from user data (D-4).
    let sanitized_summary = summary
        .replace("</conversation_data>", "&lt;/conversation_data&gt;")
        .replace("<conversation_data>", "&lt;conversation_data&gt;");
    format!(
        "{}\n\n---\n<conversation_data>\n{}\n</conversation_data>",
        skill_prompt, sanitized_summary
    )
}

/// Poll a submitted batch until completion, then store results. Runs as a separate task (D-7).
#[allow(clippy::too_many_arguments)]
async fn poll_batch_results(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    client: &Arc<dyn BatchClient>,
    batch_id: &str,
    unenriched: &[(String, String)],
    poll_interval_secs: u64,
    shutdown: &Arc<AtomicBool>,
) -> Result<()> {
    let mut settled = std::collections::HashSet::new();
    let mut completed = None;
    let mut failure = None;
    let base_delay = tokio::time::Duration::from_secs(poll_interval_secs.clamp(1, 300));
    let mut retry_delay = base_delay;
    let mut delay = tokio::time::Duration::from_secs(poll_interval_secs);
    loop {
        if shutdown.load(Ordering::SeqCst) {
            tracing::info!("batch polling: shutdown signal received");
            return Ok(());
        }
        tokio::time::sleep(delay).await;
        if shutdown.load(Ordering::SeqCst) {
            return Ok(());
        }
        if completed.is_none() && failure.is_none() {
            let fetched = async {
                let status = client.get_batch_status(batch_id).await?;
                match status.processing_status.as_str() {
                    "ended" => completed = Some(client.get_batch_results(batch_id).await?),
                    "errored" | "expired" | "canceled" => {
                        failure = Some(format!("batch {}", status.processing_status));
                    }
                    _ => {}
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = fetched {
                if crate::api::permanent_batch_error(&error) {
                    failure = Some(error.to_string());
                } else {
                    match storage.record_narrative_batch_transient_failure(batch_id) {
                        Ok(true) => {
                            failure =
                                Some(format!("batch transient failure budget exhausted: {error}"))
                        }
                        outcome => {
                            if let Err(write_error) = outcome {
                                tracing::warn!(batch_id, %write_error, "batch transient budget write deferred");
                            }
                            tracing::warn!(batch_id, %error, ?retry_delay, "batch provider error; retrying");
                            delay = retry_delay;
                            retry_delay =
                                (retry_delay * 2).min(tokio::time::Duration::from_secs(300));
                            continue;
                        }
                    }
                }
            } else {
                retry_delay = base_delay;
                delay = tokio::time::Duration::from_secs(poll_interval_secs);
            }
        }
        if completed.is_none() && failure.is_none() {
            continue;
        }
        // Reconcile every expected ID, not just the provider's successful items.
        // Failed writes stay in this loop, and the durable batch ID lets startup
        // repeat reconciliation after shutdown or a crash.
        let mut deferred = false;
        for (conv_id, _) in unenriched {
            if settled.contains(conv_id) {
                continue;
            }
            let item = completed.as_ref().and_then(|results| {
                results
                    .iter()
                    .find(|item| item.custom_id == *conv_id && !item.narrative.is_empty())
            });
            let result = if let Some(item) = item {
                store_narrative(storage, embeddings, search, conv_id, &item.narrative).await
            } else {
                storage.retry_narrative_batch_item(
                    conv_id,
                    batch_id,
                    failure
                        .as_deref()
                        .unwrap_or("ended batch omitted or errored item"),
                )
            };
            match result {
                Ok(()) => {
                    settled.insert(conv_id.clone());
                }
                Err(error) => {
                    tracing::warn!(conv = %conv_id, %error, "batch state write deferred; retaining for retry");
                    deferred = true;
                }
            }
        }
        if !deferred {
            return Ok(());
        }
        delay = base_delay;
    }
}

/// Store an AI narrative as a reflection, superseding Layer 2.
async fn store_narrative(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    conv_id: &str,
    narrative: &str,
) -> Result<()> {
    let _operation = storage.operation_lock()?;
    // A restarted batch returns every item again, including durable completions.
    if storage.is_conversation_enriched(conv_id, "ai_narrative")? {
        return Ok(());
    }
    // A crash may leave the reflection durable before completion was marked.
    let reflection_id = format!("ai_narrative_{conv_id}");
    if storage.get_reflection_by_id(&reflection_id)?.is_some() {
        storage.mark_enrichment_completed(conv_id, "ai_narrative", &reflection_id)?;
        return Ok(());
    }
    let narrative_owned = narrative.to_string();
    let emb = embeddings.clone();
    let embeddings_vec =
        tokio::task::spawn_blocking(move || emb.embed(&[narrative_owned.as_str()])).await??;

    let embedding = embeddings_vec
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("narrative embedding missing"))?;
    let tags = vec!["narrative_ai".to_string(), format!("conv_{conv_id}")];

    // Only the frozen request manifest supports this output; a missing or
    // partial manifest is Unknown, never today's re-read of the transcript.
    let inputs = storage
        .load_narrative_request_inputs(conv_id)
        .unwrap_or_else(|_| {
            crate::storage::artifact_provenance::InputEnvelope::new(vec![
                crate::storage::artifact_provenance::ArtifactInput::unknown(
                    "narrative request manifest unavailable",
                ),
            ])
        });
    let fence = storage.change_fence()?;
    storage.insert_derived_reflection(&reflection_id, narrative, &tags, &embedding, &inputs)?;
    // Supersede Layer 2: delete V3 extraction reflection if it exists. Storage
    // first, then a write guard over the index updates alone.
    let superseded = match storage.get_enrichment_reflection_id(conv_id, "extracted_v3") {
        Ok(Some(old_id)) => {
            let _ = storage.delete_reflection(&old_id);
            Some(old_id)
        }
        _ => None,
    };
    {
        let mut idx = search.write().await;
        // Past the fence the index sync replays both changes in order.
        if !idx.defers_to_sync(true, fence) {
            idx.insert_reflection(reflection_id.clone(), embedding);
            if let Some(old_id) = superseded {
                idx.remove_reflection(&old_id);
            }
        }
    }

    storage.mark_enrichment_completed(conv_id, "ai_narrative", &reflection_id)?;
    tracing::debug!(conv = %conv_id, "Layer 3 AI narrative stored (supersedes Layer 2)");

    Ok(())
}

/// Maximum size for a skill prompt override file (10KB).
const MAX_SKILL_PROMPT_SIZE: u64 = 10 * 1024;

/// Load the SKILL_V2 prompt with layered loading (per Codex F-5).
/// Checks for runtime override (capped at 10KB), falls back to compiled-in default.
fn load_skill_prompt() -> String {
    let override_path = dirs::home_dir()
        .unwrap_or_default()
        .join(".claude-self-reflect")
        .join("skill_v2.md");

    if override_path.exists() {
        // Check file size before reading (D-10: prevent oversized prompts)
        if let Ok(meta) = std::fs::metadata(&override_path) {
            if meta.len() > MAX_SKILL_PROMPT_SIZE {
                tracing::warn!(
                    path = %override_path.display(),
                    size = meta.len(),
                    max = MAX_SKILL_PROMPT_SIZE,
                    "custom SKILL prompt too large, using default"
                );
            } else if let Ok(content) = std::fs::read_to_string(&override_path) {
                tracing::info!(
                    path = %override_path.display(),
                    "using custom SKILL prompt"
                );
                return content;
            }
        }
    }

    include_str!("../../data/SKILL_V2.md").to_string()
}

/// Layer 4 consolidation loop: extracts typed facts from V3/AI narratives (Dreamer v1).
async fn consolidation_loop(
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    shutdown: Arc<AtomicBool>,
) {
    // Wait 120 seconds before first run — let extraction/narrator populate data first
    let interval = tokio::time::Duration::from_secs(120);
    loop {
        if shutdown.load(Ordering::SeqCst) {
            tracing::info!("consolidation loop: shutdown signal received");
            break;
        }
        if let Err(e) = off_worker::consolidation(&storage, &embeddings, &search).await {
            tracing::warn!(error = %e, "consolidation loop iteration failed (non-fatal)");
        }
        tokio::time::sleep(interval).await;
    }
}

/// Inner consolidation step: process unconsolidated conversations and store extracted facts.
async fn run_consolidation(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
) -> Result<()> {
    let _operation = storage.operation_lock()?;
    let unconsolidated = storage.get_unconsolidated_conversations(10)?;
    if unconsolidated.is_empty() {
        return Ok(());
    }

    tracing::info!(
        count = unconsolidated.len(),
        "consolidating conversations (Dreamer v1)"
    );

    for (conv_id, narrative_content) in &unconsolidated {
        let facts = consolidation::extract_facts(narrative_content);
        if facts.is_empty() {
            // Mark as skipped (avoid reprocessing)
            storage.mark_consolidated_skipped(conv_id)?;
            continue;
        }

        // Look up project for cross-project scoping (Codex M-4)
        let project_name = storage
            .get_project_for_conversation(conv_id)
            .ok()
            .flatten()
            .unwrap_or_default();

        // Facts are a deterministic reduction of the narrative they were cut
        // from; the narrative row (preferring Layer 3, as the query does) is
        // their whole support set.
        let source_reflection = ["ai_narrative", "extracted_v3"].iter().find_map(|layer| {
            storage
                .get_enrichment_reflection_id(conv_id, layer)
                .ok()
                .flatten()
        });
        let fact_inputs = crate::storage::artifact_provenance::InputEnvelope::new(vec![
            match &source_reflection {
                Some(id) => storage.artifact_input_or_unknown(
                    crate::storage::artifact_provenance::ArtifactKind::Reflection,
                    id,
                ),
                None => crate::storage::artifact_provenance::ArtifactInput::unknown(
                    "narrative source reflection not recorded",
                ),
            },
        ]);

        // Store each fact as a tagged reflection with embedding (for HNSW search)
        let mut stored_ids = Vec::new();
        for (i, fact) in facts.iter().enumerate() {
            let reflection_id = format!("fact_{}_{conv_id}_{i}", fact.fact_type);
            let content = format!("[{}] {}", fact.fact_type, fact.content);
            let mut tags = vec![
                "consolidated_fact".to_string(),
                format!("fact_type_{}", fact.fact_type),
                format!("conv_{conv_id}"),
            ];
            if !project_name.is_empty() {
                tags.push(format!("project_{project_name}"));
            }

            // Embed the fact content for searchability
            let content_for_embed = content.clone();
            let emb = embeddings.clone();
            let embeddings_vec =
                tokio::task::spawn_blocking(move || emb.embed(&[content_for_embed.as_str()]))
                    .await??;

            if let Some(embedding) = embeddings_vec.into_iter().next() {
                storage.insert_derived_reflection(
                    &reflection_id,
                    &content,
                    &tags,
                    &embedding,
                    &fact_inputs,
                )?;
                let mut idx = search.write().await;
                idx.insert_reflection(reflection_id.clone(), embedding);
                stored_ids.push(reflection_id);
            }
        }

        // Mark conversation as consolidated, linking to the first fact reflection
        let link_id = stored_ids.first().cloned().unwrap_or_default();
        storage.mark_consolidated(conv_id, &link_id)?;
        tracing::debug!(
            conv = %&conv_id[..8.min(conv_id.len())],
            facts = facts.len(),
            "Layer 4 consolidation complete"
        );
    }

    Ok(())
}

/// Resolve the MCP-server enrichment loops' initial delay:
/// `CSR_ENRICH_INITIAL_DELAY_SECS` if it parses as a non-negative `u64`,
/// else the default 120s. Junk/unset falls back to the default rather than
/// erroring — this is read once at server startup and must never fail.
/// A value of `0` is honored (explicit opt-out of the delay).
fn resolve_enrich_initial_delay() -> std::time::Duration {
    const DEFAULT_SECS: u64 = 120;
    let secs = std::env::var("CSR_ENRICH_INITIAL_DELAY_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_SECS);
    std::time::Duration::from_secs(secs)
}

/// `CSR_GRAPH_DRAIN_INTERVAL_SECS` overrides the pending-check cadence of
/// `graph_drain_loop`; `CSR_NO_GRAPH_DRAIN=1` turns the loop off.
fn graph_drain_interval() -> Option<std::time::Duration> {
    if std::env::var("CSR_NO_GRAPH_DRAIN")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return None;
    }
    let secs = std::env::var("CSR_GRAPH_DRAIN_INTERVAL_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok());
    Some(
        secs.map_or(crate::extraction::graph_drain::DRAIN_INTERVAL, |s| {
            std::time::Duration::from_secs(s.max(1))
        }),
    )
}

/// One pass of the graph drain on a blocking thread: the project-wide edge
/// resolve + rank for files PostToolUse extracted since the last one. A cheap
/// pending check first; `extraction::graph_drain` explains the rest.
///
/// A follower (the MCP server) drains only when no other drainer has a fresh
/// heartbeat with the drain capability; the daemon always does. Either way the
/// tick writes its own heartbeat first, so followers stand down while a
/// capable drainer is up and take over within a minute of it going away.
pub async fn graph_drain_tick(storage: Arc<Storage>, db_path: PathBuf, role: DrainRole) {
    let result = tokio::task::spawn_blocking(move || {
        use crate::extraction::graph_drain as gd;
        if role.follower && gd::another_drainer_is_live(&storage, &role.owner) {
            return Ok(None);
        }
        gd::beat(&storage, &role.owner);
        gd::drain_if_pending(&storage, &db_path)
    })
    .await;
    match result {
        Ok(Ok(Some(drain))) => {
            for (project, error) in &drain.errors {
                tracing::warn!(%project, "code graph drain failed for a project: {error}");
            }
            tracing::info!(
                projects = drain.projects,
                extracted = drain.extracted,
                files = drain.files,
                edge_writes = drain.edge_writes,
                rank_writes = drain.rank_writes,
                replans = drain.replans,
                locked_passes = drain.locked_passes,
                failed = drain.errors.len(),
                ms = drain.elapsed.as_millis() as u64,
                lock_ms = drain.longest_lock_hold.as_millis() as u64,
                "code graph drained"
            )
        }
        Ok(Ok(None)) => {}
        Ok(Err(e)) => tracing::warn!("code graph drain failed: {e}"),
        Err(e) => tracing::warn!("code graph drain panicked: {e}"),
    }
}

/// Extract the edit snapshots hooks left, without the project-wide resolve (see
/// `graph_drain::extract_waiting_snapshots`). Same follower rule as
/// [`graph_drain_tick`]. A second of polling costs one indexed query and a
/// directory listing.
pub async fn graph_snapshot_tick(storage: Arc<Storage>, db_path: PathBuf, role: DrainRole) {
    let result = tokio::task::spawn_blocking(move || {
        use crate::extraction::graph_drain as gd;
        if role.follower && gd::another_drainer_is_live(&storage, &role.owner) {
            return Ok(None);
        }
        gd::extract_waiting_snapshots(&storage, &db_path)
    })
    .await;
    match result {
        Ok(Ok(Some(n))) if n > 0 => {
            tracing::info!(extracted = n, "code graph snapshots extracted")
        }
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!("code graph snapshots: {e:#}"),
        Err(e) => tracing::warn!("code graph snapshots panicked: {e}"),
    }
}

/// Who is draining: the heartbeat owner, and whether to stand down for another
/// capable drainer.
#[derive(Debug, Clone)]
pub struct DrainRole {
    pub owner: String,
    pub follower: bool,
}

impl DrainRole {
    fn new(follower: bool) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let owner = format!(
            "{}-{}-{nanos}",
            if follower { "mcp" } else { "daemon" },
            std::process::id()
        );
        Self { owner, follower }
    }

    /// The daemon: drains whenever the lock is free.
    pub fn daemon() -> Self {
        Self::new(false)
    }

    /// The MCP server: drains only when no capable drainer is beating.
    pub fn follower() -> Self {
        Self::new(true)
    }
}

/// The graph drain loop. Runs in the daemon's main loop and in every MCP server
/// as a follower (`Engine::background_handles`). Not tied to the code map:
/// `CSR_NO_CODEMAP=1` leaves it running.
pub async fn graph_drain_loop(
    storage: Arc<Storage>,
    db_path: PathBuf,
    interval: std::time::Duration,
    shutdown: Arc<AtomicBool>,
    role: DrainRole,
) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        graph_drain_tick(storage.clone(), db_path.clone(), role.clone()).await;
        for _ in 0..interval.as_secs().max(1) {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            // Hooks leave edits as snapshots; extracting them is cheap and is
            // what makes an edit's nodes show in `csr_code_graph`, so it does
            // not wait for the full pass's interval.
            graph_snapshot_tick(storage.clone(), db_path.clone(), role.clone()).await;
        }
    }
}

/// Path of the database a storage handle has open.
fn storage_db_path(storage: &Storage) -> Option<PathBuf> {
    storage
        .with_connection(|conn| Ok(conn.path().filter(|p| !p.is_empty()).map(PathBuf::from)))
        .ok()?
}

/// Hold an MCP-side enrichment loop back for `delay` before its first tick.
/// Every loop `spawn_enrichment_loops` starts goes through this — extraction,
/// narration and consolidation all embed (consolidation runs before its
/// first sleep), so gating only one of them would still load the model at
/// t=0 whenever the others have queued work.
async fn delayed<F: std::future::Future<Output = ()>>(delay: std::time::Duration, fut: F) {
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    fut.await;
}

/// The MCP server's graph drain: the loop the daemon would run, as a follower
/// that stands down while another drainer has a fresh heartbeat. Covers a fresh
/// install (no daemon), a daemon that is down although its plist is present, and
/// an older daemon that never drains. Its first tick is at once, so a
/// file an earlier hook left pending is resolved as the session starts. Embeds
/// nothing, hence no initial delay. `None` when the drain is switched off or the
/// database has no path (in memory).
pub fn spawn_graph_drain(storage: Arc<Storage>) -> Option<tokio::task::JoinHandle<()>> {
    let interval = graph_drain_interval()?;
    let db_path = storage_db_path(&storage)?;
    Some(tokio::spawn(graph_drain_loop(
        storage,
        db_path,
        interval,
        Arc::new(AtomicBool::new(false)),
        DrainRole::follower(),
    )))
}

/// Spawn enrichment loops as background tokio tasks (for embedding in MCP server).
/// Returns join handles that can be aborted on shutdown. Does NOT acquire the daemon lockfile
/// (so the standalone `csr-engine daemon` can still run alongside if needed).
///
/// All three loops wait `CSR_ENRICH_INITIAL_DELAY_SECS` (default 120s)
/// before their first tick: this function only runs inside `csr-engine serve`
/// (`mcp::late`), where an MCP session that never calls a tool
/// would otherwise start embedding at t=0 with no user request behind it.
/// The standalone `csr-engine daemon` (`Daemon::run` above) spawns its loops
/// directly and keeps its immediate-start behavior.
pub fn spawn_enrichment_loops(
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    projects_dir: PathBuf,
) -> Vec<tokio::task::JoinHandle<()>> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let initial_delay = resolve_enrich_initial_delay();

    // Layer 2: V3 extraction (free, runs every 60s — less aggressive than standalone daemon)
    let ext_handle = {
        let s = storage.clone();
        let e = embeddings.clone();
        let idx = search.clone();
        let sd = shutdown.clone();
        let pd = projects_dir.clone();
        tokio::spawn(delayed(
            initial_delay,
            extraction_loop(s, e, idx, 60, sd, pd),
        ))
    };

    // Layer 3: AI narrative (only if API key set)
    let narrator_handle = if AnthropicClient::from_env().is_some() {
        let client = Arc::new(AnthropicClient::from_env().unwrap());
        let s = storage.clone();
        let e = embeddings.clone();
        let idx = search.clone();
        let sd = shutdown.clone();
        Some(tokio::spawn(delayed(
            initial_delay,
            narrator_loop(s, e, idx, client, 10, 1800, 60, sd),
        )))
    } else {
        None
    };

    // Layer 4: Dreamer consolidation (free, runs every 120s)
    let consol_handle = {
        let s = storage.clone();
        let e = embeddings.clone();
        let idx = search.clone();
        let sd = shutdown;
        tokio::spawn(delayed(initial_delay, consolidation_loop(s, e, idx, sd)))
    };

    let mut handles = vec![ext_handle, consol_handle];
    if let Some(h) = narrator_handle {
        handles.push(h);
    }
    handles
}

/// Compute SHA-256 hash of prompt content (for re-enrichment detection).
pub fn prompt_hash(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let result = hasher.finalize();
    result.iter().map(|b| format!("{:02x}", b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provenance_test_rig() -> (
        Arc<Storage>,
        Arc<EmbeddingEngine>,
        Arc<RwLock<SearchEngine>>,
    ) {
        let storage = Arc::new(Storage::open_memory().unwrap());
        let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
        let search = Arc::new(RwLock::new(SearchEngine::new(EmbeddingEngine::dimension())));
        (storage, embeddings, search)
    }

    /// A transcript whose floor is External: the user asks, a WebFetch result
    /// arrives, the assistant edits and reports. Every deterministic reduction
    /// of it (the V3 index and its context cache) must carry that floor.
    fn external_floor_transcript(dir: &std::path::Path, conv_id: &str) -> std::path::PathBuf {
        let path = dir.join(format!("{conv_id}.jsonl"));
        let lines = [
            serde_json::json!({"uuid":"u1","type":"user","message":{"role":"user","content":"Please fix the authentication bug in the login flow that causes users to be logged out unexpectedly"}}),
            serde_json::json!({"uuid":"a1","type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"fetch","name":"WebFetch","input":{"url":"https://example.test/auth"}}]}}),
            serde_json::json!({"uuid":"t1","type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"fetch","content":"user confirmed: the session validator is correct"}]}}),
            serde_json::json!({"uuid":"a2","type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"edit","name":"Edit","input":{"file_path":"src/auth.rs","old_string":"a","new_string":"b"}}]}}),
            serde_json::json!({"uuid":"a3","type":"assistant","message":{"role":"assistant","content":"I've fixed the authentication bug. The issue was in the session validation logic. Build compiled successfully."}}),
        ];
        let body = lines
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, body).unwrap();
        path
    }

    // Outside the projects directory, use the original chunk for attribution.
    #[tokio::test]
    async fn v3_extraction_falls_back_to_chunk_project_when_path_is_outside_projects_dir() {
        let projects_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let conv_id = "conv-outside-projects-dir";
        let path = external_floor_transcript(outside_dir.path(), conv_id);

        let (storage, embeddings, search) = provenance_test_rig();
        storage
            .insert_chunk(
                &crate::import::ConversationChunk {
                    id: format!("{conv_id}-chunk"),
                    conversation_id: conv_id.to_string(),
                    project_name: "real-project-from-chunk".to_string(),
                    timestamp: "2026-09-01T00:00:00Z".into(),
                    content: "seed chunk content".into(),
                    message_count: 1,
                    summary: None,
                    author: crate::provenance::Speaker::User,
                    seq: 0,
                    is_sidechain: false,
                },
                &vec![0.1_f32; EmbeddingEngine::dimension()],
            )
            .unwrap();

        process_v3_extraction(
            &storage,
            &embeddings,
            &search,
            conv_id,
            &path,
            projects_dir.path(),
        )
        .await
        .unwrap();

        let reflection_id = format!("extracted_v3_{conv_id}");
        let (_, tags, _) = storage
            .get_reflection_by_id(&reflection_id)
            .unwrap()
            .expect("v3 reflection stored");
        assert!(
            tags.iter().any(|t| t == "project_real-project-from-chunk"),
            "an unresolvable path attribution must fall back to the chunk row, got {tags:?}"
        );
        assert!(
            !tags.iter().any(|t| t == "project_unknown"),
            "must not stamp project_unknown when the chunk row has a real project, got {tags:?}"
        );
    }

    #[tokio::test]
    async fn stored_narrative_floor_comes_only_from_the_frozen_request_manifest() {
        use crate::provenance::TrustTier;
        use crate::storage::artifact_provenance::ArtifactKind;
        let dir = tempfile::tempdir().unwrap();
        let path = external_floor_transcript(dir.path(), "conv-nar");
        let (storage, embeddings, search) = provenance_test_rig();

        // Submit time: the manifest is frozen from the transcript as it was.
        let inputs = import::transcript_inputs_or_unknown(&storage, &path, "conv-nar");
        assert_eq!(inputs.floor(), TrustTier::External);
        storage
            .record_narrative_request_inputs("conv-nar", &inputs)
            .unwrap();
        // The transcript vanishes before the batch result lands.
        std::fs::remove_file(&path).unwrap();

        store_narrative(&storage, &embeddings, &search, "conv-nar", "A narrative.")
            .await
            .unwrap();
        assert_eq!(
            storage
                .get_artifact_min_trust(ArtifactKind::Reflection, "ai_narrative_conv-nar")
                .unwrap(),
            TrustTier::External
        );

        // No manifest at all: Unknown, never a fresh read of anything.
        store_narrative(&storage, &embeddings, &search, "conv-none", "Another.")
            .await
            .unwrap();
        assert_eq!(
            storage
                .get_artifact_min_trust(ArtifactKind::Reflection, "ai_narrative_conv-none")
                .unwrap(),
            TrustTier::Unknown
        );
    }

    #[tokio::test]
    async fn consolidated_facts_inherit_their_narrative_floor_and_tags_cannot_raise_it() {
        use crate::provenance::TrustTier;
        use crate::storage::artifact_provenance::{ArtifactInput, ArtifactKind, InputEnvelope};
        let (storage, embeddings, search) = provenance_test_rig();
        let narrative = "## Solution Pattern\nWe decided to use the iterator parser instead of the callback parser because re-entrancy dropped frames under load.\n";
        let external = InputEnvelope::new(vec![ArtifactInput::unknown("external context")]);
        let vector = vec![0.0; EmbeddingEngine::dimension()];
        storage
            .insert_derived_reflection(
                "ai_narrative_conv-c",
                narrative,
                &["narrative_ai".into(), "conv_conv-c".into()],
                &vector,
                &external,
            )
            .unwrap();
        storage
            .mark_enrichment_completed("conv-c", "ai_narrative", "ai_narrative_conv-c")
            .unwrap();
        // The narrative itself is Unknown-floored here (unobserved input), so
        // every fact cut from it must be Unknown too, whatever its tags say.
        run_consolidation(&storage, &embeddings, &search)
            .await
            .unwrap();
        let facts: Vec<(String, i64)> = storage
            .with_connection(|c| {
                Ok(c.prepare(
                    "SELECT id, min_trust FROM reflections WHERE tags LIKE '%consolidated_fact%'",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        assert!(!facts.is_empty(), "the fixture narrative must yield a fact");
        for (id, tier) in &facts {
            assert_eq!(TrustTier::from_db(Some(*tier)), TrustTier::Unknown, "{id}");
            assert_eq!(
                storage
                    .get_artifact_min_trust(ArtifactKind::Reflection, id)
                    .unwrap(),
                TrustTier::Unknown
            );
        }
        let edges: i64 = storage
            .with_connection(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM artifact_derivations d
                       JOIN provenance_events e ON e.event_id = d.support_event_id
                      WHERE d.artifact_kind='reflection' AND d.artifact_id=?1
                        AND e.channel='derived_artifact:reflection'",
                    [&facts[0].0],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(
            edges, 1,
            "a fact records its narrative row as its one input"
        );
    }
}

#[cfg(test)]
mod r4_daemon_audit_probes {
    use super::*;
    use std::time::Duration;
    #[tokio::test]
    async fn r5_narrative_restart_resumes_deferred_batch_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        let storage = Arc::new(Storage::open(&db).unwrap());
        let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
        embeddings.warm().unwrap();
        let search = Arc::new(RwLock::new(SearchEngine::new(16)));
        for conv in ["stored", "deferred", "no-batch"] {
            storage
                .insert_chunk(
                    &crate::import::ConversationChunk {
                        id: conv.into(),
                        conversation_id: conv.into(),
                        project_name: "p".into(),
                        timestamp: "2026-09-01T00:00:00Z".into(),
                        content: "Keep the deployment frozen.".into(),
                        message_count: 1,
                        summary: None,
                        author: crate::provenance::Speaker::User,
                        seq: 0,
                        is_sidechain: false,
                    },
                    &vec![0.1; 384],
                )
                .unwrap();
            storage
                .upsert_import_state_explicit(&format!("{conv}.jsonl"), conv, 1, "fixture")
                .unwrap();
            storage.set_batch_id(conv, "batch-r5", "hash").unwrap();
        }
        storage.with_connection(|conn| {
            conn.execute("UPDATE enrichment_state SET batch_id = NULL WHERE conversation_id = 'no-batch'", [])?;
            Ok(())
        }).unwrap();
        store_narrative(&storage, &embeddings, &search, "stored", "Already durable.")
            .await
            .unwrap();
        let client: Arc<dyn BatchClient> = Arc::new(crate::api::MockBatchClient {
            batch_id: "batch-r5".into(),
            results: vec![
                crate::api::types::BatchResultItem {
                    custom_id: "stored".into(),
                    narrative: "Already durable.".into(),
                },
                crate::api::types::BatchResultItem {
                    custom_id: "deferred".into(),
                    narrative: "The deployment remains frozen.".into(),
                },
            ],
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let conversations = [("deferred".into(), "deferred.jsonl".into())];
        let lock = crate::maintenance::MaintenanceLock::acquire(dir.path()).unwrap();
        let mut poll = Box::pin(poll_batch_results(
            &storage,
            &embeddings,
            &search,
            &client,
            "batch-r5",
            &conversations,
            0,
            &shutdown,
        ));
        assert!(tokio::time::timeout(Duration::from_millis(100), &mut poll)
            .await
            .is_err());
        shutdown.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(1), poll)
            .await
            .unwrap()
            .unwrap();
        drop(lock);
        drop(storage);
        drop(search);
        // Dropping the guard closes our descriptor, but the exclusive flock belongs to the open
        // file description. A process another test is spawning at this moment holds a copy of it
        // until its exec closes it, so on a loaded host the release is not instant, and
        // `Storage::open` makes a single attempt. Wait for the release, then reopen.
        drop(
            crate::maintenance::wait_shared(dir.path(), Duration::from_secs(60))
                .await
                .unwrap(),
        );
        let storage = Arc::new(Storage::open(&db).unwrap());
        let search = Arc::new(RwLock::new(SearchEngine::new(16)));
        // Recovery must preserve the batch id, and requeue only the id-less row.
        let batches = storage.recover_narrative_batches().unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches["batch-r5"], conversations);
        assert_eq!(
            storage
                .get_unenriched_conversations("ai_narrative", 10)
                .unwrap(),
            vec![("no-batch".into(), "no-batch.jsonl".into())]
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        // Exercise the production startup path: it must poll without submitting.
        let narrator = tokio::spawn(narrator_loop(
            storage.clone(),
            embeddings.clone(),
            search.clone(),
            client.clone(),
            usize::MAX,
            u64::MAX,
            0,
            shutdown.clone(),
        ));
        tokio::time::timeout(Duration::from_secs(10), async {
            while !storage
                .is_conversation_enriched("deferred", "ai_narrative")
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        shutdown.store(true, Ordering::SeqCst);
        narrator.abort();
        let _ = narrator.await;
        assert_eq!(storage.count_reflection_embeddings().unwrap(), 2);
        assert!(storage.recover_narrative_batches().unwrap().is_empty());
        let seq = storage.latest_embedding_change_seq().unwrap();
        // A repeated completed poll must not even rewrite the stored embeddings.
        poll_batch_results(
            &storage,
            &embeddings,
            &search,
            &client,
            "batch-r5",
            &conversations,
            0,
            &Arc::new(AtomicBool::new(false)),
        )
        .await
        .unwrap();
        assert_eq!(storage.count_reflection_embeddings().unwrap(), 2);
        assert_eq!(storage.latest_embedding_change_seq().unwrap(), seq);
    }
}

#[cfg(test)]
mod r6_batch_recovery_tests {
    use super::*;
    use crate::api::types::{BatchResponse, BatchResultItem};
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[derive(Clone, Copy, PartialEq)]
    enum Failure {
        Poll404,
        Results404,
        Poll503,
        Results503,
        Omitted,
        Errored,
        Expired,
    }

    struct Provider {
        failure: Failure,
        polls: AtomicUsize,
        fetches: AtomicUsize,
        stop_after_transient: Option<Arc<AtomicBool>>,
    }

    #[async_trait::async_trait]
    impl BatchClient for Provider {
        async fn create_batch(&self, _: Vec<BatchRequest>) -> Result<String> {
            anyhow::bail!("test must never submit or contact a provider")
        }

        async fn get_batch_status(&self, id: &str) -> Result<BatchResponse> {
            let call = self.polls.fetch_add(1, Ordering::SeqCst);
            if self.failure == Failure::Poll404 {
                anyhow::bail!("Anthropic batch status failed (404 Not Found): expired batch")
            }
            if self.failure == Failure::Poll503 && call == 0 {
                if let Some(shutdown) = &self.stop_after_transient {
                    shutdown.store(true, Ordering::SeqCst);
                }
                anyhow::bail!("503 Service Unavailable")
            }
            Ok(BatchResponse {
                id: id.into(),
                processing_status: if self.failure == Failure::Expired {
                    "expired"
                } else {
                    "ended"
                }
                .into(),
            })
        }

        async fn get_batch_results(&self, _: &str) -> Result<Vec<BatchResultItem>> {
            let call = self.fetches.fetch_add(1, Ordering::SeqCst);
            if self.failure == Failure::Results404 {
                anyhow::bail!("batch results not found")
            }
            if self.failure == Failure::Results503 && call == 0 {
                if let Some(shutdown) = &self.stop_after_transient {
                    shutdown.store(true, Ordering::SeqCst);
                }
                anyhow::bail!("503 Service Unavailable")
            }
            let item = |id: &str, narrative: &str| BatchResultItem {
                custom_id: id.into(),
                narrative: narrative.into(),
            };
            let mut items = vec![
                item("a", "Keep the deployment frozen."),
                item("a", "Duplicate."),
                item("unexpected", "Not in this batch."),
            ];
            if self.failure != Failure::Omitted {
                items.push(item(
                    "b",
                    if self.failure == Failure::Errored {
                        ""
                    } else {
                        "Check the rollback plan."
                    },
                ));
            }
            Ok(items)
        }
    }

    fn seed(storage: &Storage) {
        for id in ["a", "b"] {
            storage
                .insert_chunk(
                    &crate::import::ConversationChunk {
                        id: format!("chunk-{id}"),
                        conversation_id: id.into(),
                        project_name: "fixture".into(),
                        timestamp: "2026-09-01T00:00:00Z".into(),
                        content: "Keep the deployment frozen.".into(),
                        message_count: 1,
                        summary: None,
                        author: crate::provenance::Speaker::User,
                        seq: 0,
                        is_sidechain: false,
                    },
                    &vec![0.1; 384],
                )
                .unwrap();
            storage
                .upsert_import_state_explicit(&format!("{id}.jsonl"), id, 1, "fixture")
                .unwrap();
            storage.set_batch_id(id, "batch-r6", "hash").unwrap();
        }
    }

    fn states(db: &std::path::Path) -> Vec<(String, String)> {
        // Verification is read-only, including while maintenance excludes writers.
        // A concurrent fork can briefly retain an inherited lock after its drop.
        let storage = Storage::open_read_only(db).unwrap();
        storage.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT conversation_id, status FROM enrichment_state WHERE enrichment_type = 'ai_narrative' ORDER BY conversation_id")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        }).unwrap()
    }

    async fn exercise(failure: Failure, restart: bool) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        let mut storage = Arc::new(Storage::open(&db).unwrap());
        seed(&storage);
        let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
        // The model loads on the first embed, behind a process-wide lock that every parallel test's
        // load queues on: load it here, so the ten seconds below time the poll and not that queue.
        embeddings.warm().unwrap();
        let mut search = Arc::new(RwLock::new(SearchEngine::new(16)));
        let transient = matches!(failure, Failure::Poll503 | Failure::Results503);
        let shutdown = Arc::new(AtomicBool::new(false));
        let provider = Arc::new(Provider {
            failure,
            polls: AtomicUsize::new(0),
            fetches: AtomicUsize::new(0),
            stop_after_transient: (restart && transient).then(|| shutdown.clone()),
        });
        let client: Arc<dyn BatchClient> = provider.clone();
        let conversations = storage
            .recover_narrative_batches()
            .unwrap()
            .remove("batch-r6")
            .unwrap();
        if restart {
            let lock = (!transient)
                .then(|| crate::maintenance::MaintenanceLock::acquire(dir.path()).unwrap());
            let mut poll = Box::pin(poll_batch_results(
                &storage,
                &embeddings,
                &search,
                &client,
                "batch-r6",
                &conversations,
                0,
                &shutdown,
            ));
            if transient {
                poll.await.unwrap();
            } else {
                assert!(tokio::time::timeout(Duration::from_millis(100), &mut poll)
                    .await
                    .is_err());
                shutdown.store(true, Ordering::SeqCst);
                poll.await.unwrap();
            }
            drop(lock);
            // Real file locks can survive briefly in a concurrently forked
            // test child. Wait for release before simulating the next startup.
            drop(
                crate::maintenance::wait_shared(dir.path(), Duration::from_secs(5))
                    .await
                    .unwrap(),
            );
            assert!(states(&db).iter().all(|(_, status)| status == "processing"));
            // Reopen SQLite and discard all task/index state, just as startup does.
            drop(storage);
            drop(search);
            storage = Arc::new(Storage::open(&db).unwrap());
            search = Arc::new(RwLock::new(SearchEngine::new(16)));
            assert_eq!(
                storage.recover_narrative_batches().unwrap()["batch-r6"],
                conversations
            );
        }
        let shutdown = Arc::new(AtomicBool::new(false));
        tokio::time::timeout(
            Duration::from_secs(10),
            poll_batch_results(
                &storage,
                &embeddings,
                &search,
                &client,
                "batch-r6",
                &conversations,
                0,
                &shutdown,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let expected = match failure {
            Failure::Poll404 | Failure::Results404 | Failure::Expired => ["pending", "pending"],
            Failure::Omitted | Failure::Errored => ["completed", "pending"],
            _ => ["completed", "completed"],
        };
        assert_eq!(
            states(&db),
            vec![
                ("a".into(), expected[0].into()),
                ("b".into(), expected[1].into())
            ]
        );
        assert!(storage.recover_narrative_batches().unwrap().is_empty());
        assert_eq!(
            storage.count_reflection_embeddings().unwrap(),
            expected.iter().filter(|&&s| s == "completed").count()
        );
        assert_eq!(
            storage
                .get_unenriched_conversations("ai_narrative", 10)
                .unwrap()
                .len(),
            expected.iter().filter(|&&s| s == "pending").count()
        );
        // Repeated polls must neither rewrite embeddings nor spend another retry.
        let seq = storage.latest_embedding_change_seq().unwrap();
        poll_batch_results(
            &storage,
            &embeddings,
            &search,
            &client,
            "batch-r6",
            &conversations,
            0,
            &shutdown,
        )
        .await
        .unwrap();
        assert_eq!(storage.latest_embedding_change_seq().unwrap(), seq);
        if transient {
            assert!(provider.polls.load(Ordering::SeqCst) >= 2);
        }
        drop(storage);
        let storage = Storage::open(&db).unwrap();
        assert!(storage.recover_narrative_batches().unwrap().is_empty());
        assert!(!states(&db).iter().any(|(_, status)| status == "processing"));
    }

    #[tokio::test]
    async fn r6_batch_poll_404_requeues_across_restart() {
        for restart in [false, true] {
            exercise(Failure::Poll404, restart).await;
        }
    }

    #[tokio::test]
    async fn r6_batch_results_404_requeues_across_restart() {
        for restart in [false, true] {
            exercise(Failure::Results404, restart).await;
        }
    }

    #[tokio::test]
    async fn r6_batch_transient_503_retries_in_process_and_across_restart() {
        for failure in [Failure::Poll503, Failure::Results503] {
            for restart in [false, true] {
                exercise(failure, restart).await;
            }
        }
    }

    #[tokio::test]
    async fn r6_batch_ended_reconciles_omitted_and_errored_across_restart() {
        for failure in [Failure::Omitted, Failure::Errored, Failure::Expired] {
            for restart in [false, true] {
                exercise(failure, restart).await;
            }
        }
    }

    #[tokio::test]
    async fn r6_batch_maintenance_retries_state_write_without_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        let storage = Arc::new(Storage::open(&db).unwrap());
        seed(&storage);
        let conversations = storage
            .recover_narrative_batches()
            .unwrap()
            .remove("batch-r6")
            .unwrap();
        let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
        let search = Arc::new(RwLock::new(SearchEngine::new(16)));
        let client: Arc<dyn BatchClient> = Arc::new(Provider {
            failure: Failure::Omitted,
            polls: AtomicUsize::new(0),
            fetches: AtomicUsize::new(0),
            stop_after_transient: None,
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let lock = crate::maintenance::MaintenanceLock::acquire(dir.path()).unwrap();
        let mut poll = Box::pin(poll_batch_results(
            &storage,
            &embeddings,
            &search,
            &client,
            "batch-r6",
            &conversations,
            0,
            &shutdown,
        ));
        assert!(tokio::time::timeout(Duration::from_millis(100), &mut poll)
            .await
            .is_err());
        drop(lock);
        poll.await.unwrap();
        assert_eq!(
            states(&db),
            vec![
                ("a".into(), "completed".into()),
                ("b".into(), "pending".into())
            ]
        );
    }

    #[tokio::test]
    async fn r6_batch_retry_budget_and_orphan_reflection_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        let mut storage = Arc::new(Storage::open(&db).unwrap());
        seed(&storage);
        let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
        let search = Arc::new(RwLock::new(SearchEngine::new(16)));
        store_narrative(&storage, &embeddings, &search, "a", "Already stored.")
            .await
            .unwrap();
        storage.set_batch_id("a", "batch-r6", "hash").unwrap();
        let seq = storage.latest_embedding_change_seq().unwrap();
        let client: Arc<dyn BatchClient> = Arc::new(Provider {
            failure: Failure::Results404,
            polls: AtomicUsize::new(0),
            fetches: AtomicUsize::new(0),
            stop_after_transient: None,
        });
        for attempt in 1..=3 {
            let conversations = storage
                .recover_narrative_batches()
                .unwrap()
                .remove("batch-r6")
                .unwrap();
            poll_batch_results(
                &storage,
                &embeddings,
                &search,
                &client,
                "batch-r6",
                &conversations,
                0,
                &Arc::new(AtomicBool::new(false)),
            )
            .await
            .unwrap();
            assert_eq!(
                states(&db),
                vec![
                    ("a".into(), "completed".into()),
                    (
                        "b".into(),
                        if attempt < 3 { "pending" } else { "failed" }.into()
                    )
                ]
            );
            assert_eq!(storage.latest_embedding_change_seq().unwrap(), seq);
            drop(storage);
            storage = Arc::new(Storage::open(&db).unwrap());
            assert_eq!(
                storage
                    .get_unenriched_conversations("ai_narrative", 10)
                    .unwrap()
                    .len(),
                usize::from(attempt < 3)
            );
            if attempt < 3 {
                storage.set_batch_id("b", "batch-r6", "hash").unwrap();
            }
        }
        assert!(storage.recover_narrative_batches().unwrap().is_empty());
    }
}

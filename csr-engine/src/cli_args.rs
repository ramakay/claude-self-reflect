use super::{default_db_path, default_projects_dir};
use super::{AssertionsAction, BackfillAction, EpisodesAction};
use clap::{Parser, Subcommand};
use csr_engine::mirror_cli::MirrorAction;
use std::path::PathBuf;

#[derive(Parser, Debug)]
// `version` is load-bearing for the installers: they decide whether an already
// present binary is this release by running `csr-engine --version` and nothing
// else. Every other subcommand opens the user's live database.
#[command(name = "csr-engine", version, about = "Self-Reflect Rust Engine")]
pub(super) struct Args {
    /// SQLite database path
    #[arg(long, default_value_os_t = default_db_path(), global = true)]
    pub(super) db_path: PathBuf,

    /// Claude projects directory
    #[arg(long, default_value_os_t = default_projects_dir(), global = true)]
    pub(super) projects_dir: PathBuf,

    #[command(subcommand)]
    pub(super) command: Option<Commands>,

    /// Import conversations then exit (or combine with --serve)
    #[arg(long)]
    pub(super) import: bool,

    /// Start MCP stdio server (default if no other flags)
    #[arg(long)]
    pub(super) serve: bool,

    /// Max conversations to import
    #[arg(long)]
    pub(super) limit: Option<usize>,

    /// Watch for new JSONL files and auto-import
    #[arg(long)]
    pub(super) watch: bool,

    /// Run benchmarks instead of MCP server
    #[arg(long)]
    pub(super) bench: bool,

    /// Backfill import_state and run heuristic enrichment for all conversations
    #[arg(long)]
    pub(super) enrich: bool,

    /// Backfill seq + is_sidechain on existing chunks from on-disk JSONLs
    #[arg(long)]
    pub(super) backfill_saga: bool,
}

#[derive(Subcommand, Debug)]
pub(super) enum Commands {
    /// Find past messages in this project
    Recall {
        question: String,
        /// Search every project
        #[arg(long)]
        all: bool,
        /// Maximum number of hits
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=20))]
        limit: u8,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Open a message from recall
    Show {
        id: String,
        /// Messages on each side
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=5))]
        around: u8,
    },
    /// Companion pane and private file writer
    Companion(csr_engine::companion::cli::CompanionArgs),
    /// One-shot setup: import, register MCP, install hooks, install the companion plugin
    Setup(csr_engine::setup::SetupArgs),
    /// Remove what setup installed (hooks, MCP entry, plugin, launch agent, data); prints the plan unless --yes
    Uninstall(csr_engine::uninstall::UninstallArgs),
    /// Show system status (JSON by default, --compact for statusline, --swiftbar for menu bar)
    Status {
        /// Explicit JSON output (the default); identical to plain `status`
        #[arg(long, conflicts_with_all = ["compact", "swiftbar", "stale"])]
        json: bool,
        /// One-line output for statusline integration
        #[arg(long)]
        compact: bool,
        /// SwiftBar-compatible output for macOS menu bar plugin
        #[arg(long)]
        swiftbar: bool,
        /// Force a fresh integrity check and exact provenance counts (slow on large
        /// DBs; otherwise cached, with age; ignored with --compact)
        #[arg(long)]
        deep: bool,
        /// DB-free fast path: only the stale-process report (run registry +
        /// liveness check, milliseconds), no SQLite gather at all. For
        /// installers, which need this right after writing a fresh binary
        /// and cannot afford the full status gather's multi-second DB
        /// pass.
        #[arg(long)]
        stale: bool,
    },
    /// Handle Claude Code hook events
    Hook {
        /// Hook name: session-start, session-end, precompact, post-compact, stop, stop-work (internal: the detached worker stop starts), post-tool-use, prompt-submit, install, subagent-stop (deprecated, no-op)
        name: String,

        /// For install: auto-apply to settings.json
        #[arg(long)]
        apply: bool,

        /// For stop-work: the spool key (the session) whose Stop input to process
        #[arg(long)]
        session: Option<String>,
    },
    /// Run the enrichment daemon (file watcher + Layer 2 + Layer 3)
    Daemon {
        /// Max conversations per AI narrative batch
        #[arg(long, default_value_t = 10)]
        batch_size: usize,

        /// Minutes before forcing a batch submission
        #[arg(long, default_value_t = 30)]
        batch_time: u64,

        /// Skip AI narrative generation (Layer 1+2 only, no API key needed)
        #[arg(long)]
        no_ai: bool,

        /// Serve only the prompt socket on a warm engine: no import, enrichment,
        /// dream or narrative cycles, and no writes to the database. For benches.
        #[arg(long)]
        serve_only: bool,
    },
    /// Force a full HNSW index rebuild from SQLite now, in the foreground.
    /// Explicit maintenance command counterpart to the daemon's
    /// `needs_compaction`-marker compaction loop — use when no daemon is
    /// running, or to compact immediately rather than wait for the next
    /// daemon cycle.
    RebuildIndex,
    /// Analyze code quality using AST patterns
    Quality {
        /// File path to analyze
        path: PathBuf,
    },
    /// Live code map: a per-worktree map of every definition in your repos, so
    /// CSR can answer for code no conversation touched. `add`/`remove` register
    /// repos, `scan` builds the map, `status` and `query` read it. Off with
    /// `CSR_NO_CODEMAP=1`.
    Codemap {
        #[command(subcommand)]
        action: CodemapAction,
    },
    /// Facts about a symbol's history, read straight from git (never opens
    /// the database): `symbol change` says whether a commit authored a
    /// change to a symbol and, for a merge that did not, which commit did.
    Symbol {
        #[command(subcommand)]
        action: SymbolAction,
    },
    /// Reaction-judge shadow mode: `status`, `run` (one scoring pass now), or
    /// `parity` (Rust packing + probabilities vs the Python fixture)
    ReactionShadow {
        /// status | run | parity
        action: String,
        /// parity: fixture JSONL (default <models dir>/parity_dev40.jsonl)
        #[arg(long)]
        fixture: Option<PathBuf>,
        /// run: max model scorings in this pass
        #[arg(long, default_value_t = csr_engine::reaction_shadow::DEFAULT_MAX_SCORES_PER_CYCLE)]
        max: usize,
    },
    /// Count local post-compact transcript use. Read-only; no network or telemetry writes.
    TranscriptReach {
        /// Count boundaries at or after this RFC3339 install time; default all local history.
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Read transcript evidence: compact receipts, requests, tools, files, errors, slices and grep.
    Transcript {
        /// Session id (substring match against files under --projects-dir)
        /// or an explicit path to a transcript JSONL file. When the JSONL and
        /// the mirror copy are both gone, a session CSR holds indexed chunks
        /// for (exact id, or a unique prefix of 8+ characters) is rebuilt from
        /// them in --db-path, read-only, under a header that says it is lossy.
        session: String,

        /// View to render: receipt|stats|prompts|yourasks|tools|files|errors|slice|grep
        view: String,

        /// Narrow the session-id search to a project directory name
        /// containing this substring (ignored when `session` is a path).
        #[arg(long)]
        project: Option<String>,

        /// Role filter shared by every view: user|assistant|system|all
        #[arg(long, default_value = "all")]
        role: String,

        /// Turn range, inclusive: "40..120" or open-ended "340.."
        #[arg(long)]
        turns: Option<String>,

        /// `slice` view only: show the last N turns (ignored if --turns given)
        #[arg(long)]
        last: Option<usize>,

        /// `grep` view: regex to match against each turn's text
        #[arg(long)]
        grep: Option<String>,

        /// `tools`/`files` view: filter to this tool name only
        #[arg(long)]
        tool: Option<String>,

        /// Emit structured JSON instead of compact text
        #[arg(long)]
        json: bool,

        /// Character budget before an honest truncation marker is emitted
        #[arg(long, default_value_t = csr_engine::transcript::DEFAULT_BUDGET_CHARS)]
        budget_chars: usize,

        /// Reserved for v2 (subagent sidechain inclusion) — rejected with a
        /// clear message in v1, never silently ignored.
        #[arg(long)]
        sidechains: bool,

        /// prompts view: include non-human user turns (task notifications,
        /// skill bodies, cross-session messages, local-command echoes,
        /// compaction summaries) and queued duplicates; default false.
        /// In slice, show queued transport echoes instead of deduplicating them.
        #[arg(long)]
        include_system: bool,

        /// `slice` view only: chars of each tool result, and of each tool
        /// call's input, to show (default 4000, max 200000).
        #[arg(long)]
        result_chars: Option<usize>,

        /// `slice` view only: start the first turn's text at this char offset
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// The transcript mirror: scrubbed, zstd-compressed copies of every
    /// Claude Code transcript, kept in the data folder after the JSONL goes.
    Mirror {
        #[command(subcommand)]
        action: MirrorAction,
    },
    /// Embedding model comparison tools: sample, compare, query-bench.
    Embed {
        #[command(subcommand)]
        action: EmbedAction,
    },
    /// Episode tier: build from mirrored transcripts, export for embedding, probe session truth.
    Episodes {
        #[command(subcommand)]
        action: EpisodesAction,
    },
    /// Assertions: which claims later evidence retired. Build the table, list its rows.
    Assertions {
        #[command(subcommand)]
        action: AssertionsAction,
    },
    /// USearch chunk-vector generation tools: export, truth, build, activate,
    /// recall, load-bench, serve-rss. Never touches the serving path.
    Vindex {
        #[command(subcommand)]
        action: csr_engine::index_gen::cli::VindexAction,
    },
    /// Identifier postings: the exact-match index of paths, symbols, flags and SHAs.
    /// Opens the database directly; runs only its own additive migration.
    Identifiers {
        #[command(subcommand)]
        action: IdentifiersAction,
    },
    /// Run ratification extraction for specific conversation IDs (one-off,
    /// bypasses the daemon queue ordering)
    Ratify {
        /// Conversation IDs to score
        #[arg(required = true)]
        conversation_ids: Vec<String>,
    },
    /// Headless dream generation over this week's evidence: zero-or-one
    /// dream per project, printed to stdout. No journal HTML/routes, no
    /// browser surface.
    Dreams {
        /// Limit to one project (matches the stored project name exactly)
        #[arg(long)]
        project: Option<String>,
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
        /// Skip the strategy (LLM-authored) category entirely; only the
        /// deterministic unfinished category runs
        #[arg(long = "no-llm")]
        no_llm: bool,
        /// Anchor "now" at a past instant (RFC3339 or YYYY-MM-DD, UTC) so the
        /// rolling 7-day evidence window covers an earlier week — replay/eval
        #[arg(long = "as-of")]
        as_of: Option<String>,
    },
    /// Run evaluation tests
    Eval {
        /// Run full evaluation (24 results) instead of quick (5 tests plus the reranker gate)
        #[arg(long)]
        full: bool,
        /// With --full: start a new known-item recall sample instead of reusing
        /// the frozen one. Prior history is kept; the selection ignores scores.
        #[arg(long = "refresh-recall-sample", requires = "full")]
        refresh_recall_sample: bool,
        /// Run the continuity gate (North Star: recall + provenance beats grep)
        #[arg(long)]
        continuity: bool,
        /// Run the LIVE north-star probe against the real index (no fixture)
        #[arg(long = "continuity-live")]
        continuity_live: bool,
        /// Provenance regression benchmark: reinstatement walk vs one-shot kNN.
        /// Also runs as part of `--full` (no-op-killer gate: `csr_why` machinery
        /// must genuinely engage — exit 1 on regression).
        #[arg(long)]
        provenance: bool,
        /// Run the deterministic code-graph release gate
        #[arg(long)]
        codegraph: bool,
        /// Measure the code-graph gate against the live database
        #[arg(long)]
        live: bool,
    },
    /// Run a reproducible retrieval benchmark in a scratch in-memory store.
    Bench {
        /// Input shape: agentmemory or longmemeval.
        #[arg(long, required_unless_present = "probe")]
        format: Option<String>,
        /// agentmemory directory (sessions.json + queries.json) or LongMemEval JSON file.
        #[arg(long, required_unless_present = "probe")]
        data: Option<PathBuf>,
        /// Override the agentmemory queries.json path.
        #[arg(long)]
        queries: Option<PathBuf>,
        /// Retrieval cutoff.
        #[arg(long, default_value_t = 5)]
        k: usize,
        /// Search ablation: vector, fts, or hybrid.
        #[arg(long, default_value = "hybrid")]
        mode: String,
        /// Output directory for scores.ndjson, summary.json, and table.md.
        #[arg(long, default_value = "target/csr-bench")]
        out: PathBuf,
        /// Exclude LongMemEval's four *_abs question types (enabled by default).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
        drop_abstention: bool,
        /// Maximum number of scored questions after filtering/stratification.
        #[arg(long)]
        limit: Option<usize>,
        /// Keep at most N questions of each question type.
        #[arg(long)]
        stratify: Option<usize>,
        /// Known-answer retrieval scorecard over the live database, read-only
        /// (no import, no index rebuild or write).
        #[arg(long)]
        probe: bool,
        /// Probe spec JSON (default: the bundled benches/probe/probes.json).
        #[arg(long, requires = "probe")]
        probes: Option<PathBuf>,
        /// Audit queries JSON (csr-audit-queries/1) run after the probes.
        #[arg(long, requires = "probe")]
        audit: Option<PathBuf>,
        /// Write the probe scorecard here instead of printing it.
        #[arg(long, requires = "probe")]
        probe_out: Option<PathBuf>,
        /// Write one ndjson line per probe/audit response here.
        #[arg(long, requires = "probe")]
        dump: Option<PathBuf>,
    },
    /// Backfill session stories from V3/heuristic data (zero cost)
    BackfillStories {
        /// Preview without writing
        #[arg(long)]
        dry_run: bool,
    },
    /// Backfill the code_evolution co-edit ledger from JSONL conversation
    /// history (feeds the corpus-witness bind tier)
    BackfillCoedit {
        /// Preview would-insert counts per project; write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// One-time, idempotent re-stamp of `codex_rollout` chunk timestamps that
    /// were collapsed onto the session-start time by the pre-fix chunker. No
    /// re-embedding, no HNSW writes — content-guarded `UPDATE`s only. Safe to
    /// run repeatedly; a second run is a no-op once the meta marker is set.
    BackfillCodexTimestamps,
    /// One-time, idempotent invalidation of already-imported `codex_rollout`
    /// conversations whose stored summary is Codex harness boilerplate
    /// (`<recommended_plugins>`, `# AGENTS.md instructions`, ...) rather than
    /// the real first user turn — see the adapter strip in
    /// `import::codex_rollout::canonical_message`. Clears their
    /// `import_state` mtime only; run `setup`/the daemon afterward to
    /// actually re-import them through the fixed adapter. Safe to run
    /// repeatedly; a second run is a no-op once the meta marker is set.
    BackfillCodexHarnessStrip,
    /// Historical deterministic capture operations.
    Backfill {
        #[command(subcommand)]
        action: BackfillAction,
    },
    /// Structural memory provenance operations.
    Provenance {
        #[command(subcommand)]
        action: ProvenanceAction,
    },
    /// Code-graph operations (v9.4 conversation-provenance graph)
    Codegraph {
        #[command(subcommand)]
        action: CodegraphAction,
    },
    /// Dream journal server (v10.1 journal v4) — a read-only, loopback-only
    /// live surface over the witness ledger. The background daemon already
    /// hosts this on the same port; this subcommand is the standalone host
    /// for a machine that isn't running `csr-engine daemon`.
    Journal {
        #[command(subcommand)]
        action: JournalAction,
    },
    /// Show aggregated telemetry: hook latencies, startup stats, enrichment health
    Telemetry {
        /// Window (e.g. "24h", "7d", "30m", "all"). Default: 24h.
        #[arg(long)]
        since: Option<String>,
        /// Emit JSON instead of the text report
        #[arg(long)]
        json: bool,
        /// Open the live multi-pane TUI dashboard (q to quit)
        #[arg(long)]
        tui: bool,
    },
    /// Dump a deterministic, stratified sample of persisted reaction labels.
    AuditRerankLabels {
        /// Maximum audited rows for each non-abstained reaction class.
        #[arg(long, default_value_t = 20)]
        per_class: usize,
        /// Maximum abstain-adjacent near misses to include.
        #[arg(long, default_value_t = 20)]
        near_misses: usize,
        /// Emit the audit rows and counts as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Distill repeated user corrections into CLAUDE.md candidate lines.
    Lessons {
        /// Restrict candidates to this normalized project name.
        #[arg(long)]
        project: String,
        /// Ignore events older than this UTC date (YYYY-MM-DD).
        #[arg(long)]
        since: Option<String>,
        /// Minimum number of distinct sessions represented by a group.
        #[arg(long, default_value_t = 2)]
        min_sessions: usize,
        /// Emit structured groups and all byte receipts as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run one v10 "dreaming" cycle: HEAD stamp-spans, then the
    /// deterministic successor join over the witness ledger, emitting
    /// `witness_verdicts` events (anchor_obsolete / superseded_by /
    /// anchor_reinstated). Idempotent: re-running at an unchanged HEAD with
    /// unchanged conclusions writes nothing new.
    Dream {
        /// Dream backfill pipeline:
        /// `backfill` mines historical episodes for forgotten-but-consequential
        /// supersessions; `drain` composes the ranked queue into `dreams_v1`.
        /// When omitted, the flags below run the witness-ledger dream cycle.
        #[command(subcommand)]
        action: Option<DreamAction>,

        /// Compute and print the summary without writing verdict events.
        /// The prerequisite HEAD stamp-spans pass still runs FOR REAL
        /// (append-only witness_ledger evidence, harmless and idempotent) —
        /// only witness_verdicts insertion is suppressed, so a dry run and
        /// a subsequent real run compute identical verdicts.
        #[arg(long)]
        dry_run: bool,

        /// Restrict the join to anchors whose file resolves to this one
        /// repo root instead of every repo root the code graph knows about.
        #[arg(long)]
        repo: Option<String>,

        /// Render a self-contained static HTML dream journal from the
        /// witness ledger instead of running a dream cycle. Read-only —
        /// narrates whatever verdicts are already on record; run `dream`
        /// (without `--report`) first to produce new ones.
        #[arg(long)]
        report: bool,

        /// Output path for `--report`. Default:
        /// `~/.claude-self-reflect/reports/dream-<YYYY-MM-DD>.html`.
        #[arg(long)]
        out: Option<PathBuf>,

        /// With `--report`, don't launch the system viewer (`open`, macOS
        /// only) after writing the file.
        #[arg(long)]
        no_open: bool,

        /// Advertise the live "dreaming" statusline marker for this cycle,
        /// labelled with this trigger name (e.g. `compact`), and self-skip if
        /// a dream is already in flight. Set by the PreCompact hook so a
        /// compaction lights the statusline; harmless to pass by hand.
        #[arg(long)]
        mark: Option<String>,
    },
    /// Generate a Haiku-curated session story (fire-and-forget from SessionEnd)
    GenerateStory {
        /// Path to the session transcript JSONL
        #[arg(long)]
        transcript: PathBuf,

        /// Current working directory (for project resolution)
        #[arg(long)]
        cwd: String,

        /// Write the story from Claude Code's newest compaction summary (no model call)
        #[arg(long, conflicts_with = "rewrite")]
        from_compaction: bool,

        /// Let Haiku rewrite a story that has fallen behind (opt-in: CSR_STORY_REWRITES=1)
        #[arg(long)]
        rewrite: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum ProvenanceAction {
    /// Re-derive deterministic artifact floors; model-produced legacy rows remain unknown.
    BackfillArtifacts {
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Populate structural provenance for chunks that do not have spans yet.
    Backfill {
        /// Override the SQLite database path for this operation.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Inspect and reconstruct without writing.
        #[arg(long)]
        dry_run: bool,
        /// Maximum chunks per write transaction.
        #[arg(long, default_value_t = csr_engine::import::provenance_backfill::DEFAULT_BATCH_SIZE)]
        batch: usize,
        /// Re-examine chunks with only non-JSONL receipts. Real JSONL spans are never replaced.
        #[arg(long)]
        retry_unknown: bool,
    },
}

/// `csr-engine dream backfill` / `csr-engine dream drain`
/// are a nested subcommand of `Dream`
/// rather than new flags directly on it: `backfill`'s own `--dry-run`/
/// `--report` mean something entirely different from the witness-ledger
/// `dream` command's flags of the same name, and clap subcommand namespaces
/// keep the two from colliding.
/// `identifiers` subcommands. Neither loads the embedding model, touches the
/// HNSW index, or runs the full migrations. Each prints one JSON line.
#[derive(Subcommand, Debug)]
pub(super) enum IdentifiersAction {
    /// Write postings for every chunk past the watermark (resumable)
    Backfill {
        /// Database to fill (default: the global --db-path)
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// Report how many path-bearing chunks have postings
    Coverage {
        /// Database to read (default: the global --db-path)
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

/// `mirror` subcommands. None of them loads the embedding model or the index.
/// `codemap` subcommands. They use the global `--db-path`; none loads the
/// embedding model or the search index.
#[derive(Subcommand, Debug)]
pub(super) enum CodemapAction {
    /// Register a repo (any path inside it) and list its worktrees
    Add { path: PathBuf },
    /// Stop mapping a repo: drops its views and keeps discovery from re-adding it
    Remove { path: PathBuf },
    /// Map a repo's worktrees (`--repo`), or every discovered and registered repo (`--all`)
    Scan {
        /// Any path inside the repo to scan
        #[arg(long, conflicts_with = "all")]
        repo: Option<PathBuf>,
        /// Scan every registered repo plus the ones discovery finds
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
        /// Session opt-in: let this scan enter the macOS-protected folder (Desktop,
        /// Documents, Downloads, iCloud Drive, a volume) that `--repo` is in. The
        /// SessionStart hook passes it; the daemon never does
        #[arg(long, requires = "repo", conflicts_with = "all")]
        session: bool,
    },
    /// Rescan the queued edits of one repo in a protected folder, then exit (the
    /// PostToolUse hook starts this detached; there is no daemon for these repos)
    Drain {
        /// Any path inside the repo
        #[arg(long)]
        repo: PathBuf,
        /// Seconds to wait for more edits before rescanning
        #[arg(long, value_name = "SECS", default_value_t = 5)]
        debounce: u64,
    },
    /// Per repo and worktree: branch, head, files, dirty, untracked, age; totals
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Run the daemon's freshness loop (poll, file watcher, hook queue) in the foreground and log each action
    Watch {
        /// Stop after this many seconds (default: run until interrupted)
        #[arg(long = "for", value_name = "SECS")]
        for_secs: Option<u64>,
    },
    /// Find a definition by name, signature or path; shows which worktrees hold the same blob
    Query {
        text: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

/// `symbol` subcommands. None of them opens the database or loads the
/// embedding model or the index.
#[derive(Subcommand, Debug)]
pub(super) enum SymbolAction {
    /// Did `--oid` author a change to the symbol? Prints one JSON object:
    /// `{"oid","merge","authored","author","author_committed_at","summary"}`
    /// (`summary`: one line saying what the author commit changed inside the
    /// symbol, or null).
    /// With `--batch`, reads one JSON question per stdin line
    /// (`{"repo","file","symbol","oid","from"}`, optionally `"summary":false`) and prints one answer per
    /// line, in order; a bad line answers `{"error":...}` and the batch goes on.
    Change {
        /// Repository root
        #[arg(long, required_unless_present = "batch", conflicts_with = "batch")]
        repo: Option<PathBuf>,
        /// File, relative to the repository root
        #[arg(long, required_unless_present = "batch", conflicts_with = "batch")]
        file: Option<String>,
        /// Ledger symbol; omit for the whole file
        #[arg(long, conflicts_with = "batch")]
        symbol: Option<String>,
        /// The commit asked about
        #[arg(long, required_unless_present = "batch", conflicts_with = "batch")]
        oid: Option<String>,
        /// The witness's at_oid; needed to resolve the author of a merge
        #[arg(long, conflicts_with = "batch")]
        from: Option<String>,
        /// Read the questions from stdin, one JSON object per line
        #[arg(long)]
        batch: bool,
    },
    /// Where is each symbol of a file now? Prints one JSON object
    /// `{"file","lines","symbols":{"<ledger symbol>":[start,end]}}` (1-based
    /// inclusive lines, named as the witness ledger names them) from the
    /// working-tree file, or from the blob at `--at`. An unsupported language or
    /// a file that does not parse prints `{"error":...}` and exits 1.
    Span {
        /// Repository root
        #[arg(long)]
        repo: PathBuf,
        /// File, relative to the repository root
        #[arg(long)]
        file: String,
        /// Read the file as committed at this commit, not from the working tree
        #[arg(long, conflicts_with = "stdin")]
        at: Option<String>,
        /// Take the file's bytes from stdin (a snapshot the caller holds);
        /// `--file` still names the path and so the language
        #[arg(long)]
        stdin: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum EmbedAction {
    /// Embed a JSONL sample (chunk_id + text) and write vectors, ids and meta.
    Sample {
        /// gemma-q8, gemma-fp32, granite-int8, granite-fp32 or minilm.
        #[arg(long)]
        model: String,
        /// Output widths, comma separated (Matryoshka prefix, re-normalised).
        #[arg(long, value_delimiter = ',', required = true)]
        dims: Vec<usize>,
        /// Input JSONL with `chunk_id` and `text` fields.
        #[arg(long = "in")]
        input: PathBuf,
        /// Output prefix: writes <prefix>.d<d>.f32, <prefix>.ids, <prefix>.meta.json.
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, default_value_t = 16)]
        batch: usize,
        /// Intra-op threads (default: all cores).
        #[arg(long, default_value_t = 0)]
        threads: usize,
        #[arg(long = "max-tokens", default_value_t = 512)]
        max_tokens: usize,
        /// Directory holding the model folders.
        #[arg(long = "model-root")]
        model_root: Option<PathBuf>,
        /// Overwrite a finished output.
        #[arg(long)]
        force: bool,
    },
    /// Per-row cosine between two vector files, rows aligned by chunk_id.
    Compare {
        #[arg(long)]
        a: PathBuf,
        #[arg(long)]
        b: PathBuf,
        #[arg(long = "ids-a")]
        ids_a: PathBuf,
        #[arg(long = "ids-b")]
        ids_b: PathBuf,
        #[arg(long)]
        dims: usize,
        #[arg(long)]
        out: PathBuf,
    },
    /// Single-query embed latency (3 warm-ups, then one query at a time).
    QueryBench {
        #[arg(long)]
        model: String,
        /// Audit-queries JSON or probes JSON.
        #[arg(long)]
        queries: PathBuf,
        #[arg(long)]
        dims: Option<usize>,
        #[arg(long, default_value_t = 0)]
        threads: usize,
        #[arg(long = "max-tokens", default_value_t = 512)]
        max_tokens: usize,
        #[arg(long = "model-root")]
        model_root: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum DreamAction {
    /// Deterministic supersession mining over historical episodes, with a
    /// single budgeted LLM adjudication stage. `--stage` runs the pipeline
    /// up to one stage and stops.
    Backfill {
        /// Restrict to one project (matches the stored project name exactly).
        #[arg(long)]
        project: Option<String>,

        /// Hard cap on adjudication (`claude -p`) calls this run may spend.
        #[arg(long, default_value_t = csr_engine::dream::backfill::adjudicate::DEFAULT_BUDGET_CALLS)]
        budget_calls: usize,

        /// Stages 0-3 only (materialize, unfinished scan, pair generation +
        /// rank/gate): prints candidate counts and the top queue heads.
        /// Zero LLM spend; this is the eyeball checkpoint the acceptance
        /// protocol runs before `--budget-calls` ever spends anything.
        #[arg(long)]
        dry_run: bool,

        /// Bypass the nightly drain and render the FULL post-verification
        /// ranked queue (verified relations + queue-U), unrestricted by the
        /// per-night cap.
        #[arg(long)]
        report: bool,

        /// Run through this pipeline stage only and stop (0-3; omit for a
        /// full run through adjudication). A resumability/debug aid.
        #[arg(long)]
        stage: Option<u8>,

        /// Print the SQL-stage funnel (episodes -> funeral symbols ->
        /// anchor overlap -> negative verdicts -> reinstated) per family
        /// and exit. Read-only corpus counts — no git, no LLM, ignores
        /// `--dry-run`/`--report`/`--stage`.
        #[arg(long)]
        funnel: bool,
    },

    /// Drain the ranked backfill queue (verified relations + queue-U) into
    /// `dreams_v1`, capped at `--n` and enforcing one open dream per
    /// (project, topic) within 30 days.
    Drain {
        /// How many dreams to compose this run (design default: 3/night).
        #[arg(long, default_value_t = csr_engine::dream::backfill::compose::DEFAULT_DRAIN_N)]
        n: usize,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum JournalAction {
    /// Serve the dream journal on 127.0.0.1 until Ctrl-C.
    ///
    /// The bind interface is not configurable — the corpus behind this
    /// surface is private conversation data, so the listener is loopback by
    /// construction (`journal::loopback_addr` is the only bind-address
    /// constructor and takes a port, nothing else). `CSR_NO_JOURNAL_SERVER=1`
    /// disables it here and in the daemon.
    Serve {
        /// Loopback port. Defaults to `CSR_JOURNAL_PORT`, then the fixed
        /// bookmarkable default. `0` asks for an ephemeral port. If the
        /// chosen port is busy, an ephemeral one is used and printed.
        #[arg(long)]
        port: Option<u16>,

        /// Open the served URL in the system browser (macOS `open`).
        #[arg(long)]
        open: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum CodegraphAction {
    /// Reconstruct the code graph from all existing conversation JSONL history.
    Backfill {
        /// Parse + count what would be written, but make no changes.
        #[arg(long)]
        dry_run: bool,
    },
    /// Run the project-wide edge resolve + rank for every file an edit hook
    /// extracted since the last one, and settle those files. What the daemon's
    /// graph drain loop does on a timer; prints the result as JSON.
    Drain,
    /// Backfill `repo_root` (git toplevel) on existing code_nodes /
    /// code_evolution rows that predate the column.
    BackfillRepoRoot {
        /// Count what would be resolved, but make no changes.
        #[arg(long)]
        dry_run: bool,
    },
    /// Backfill two-channel symbol attribution (transcript + git) on every
    /// existing code_nodes row.
    BackfillAttribution {
        /// Count what would be attributed, but make no changes.
        #[arg(long)]
        dry_run: bool,
    },
    /// Mint `codewitness` committed-tier witnesses for every function/type/
    /// const span (and whole-file fallback) known to the code graph — the
    /// append-only evidence substrate for v10 "dreaming" (evidence-grounded
    /// forgetting). Idempotent: safe to re-run.
    ///
    /// With `--at <rev>`, stamps spans AS THEY EXISTED at that historical
    /// commit instead of at each repo's live HEAD — the substrate for the
    /// time-travel precision gate. Extraction runs directly against the
    /// commit's own tree (not the code graph's node list), so it can see
    /// files the graph never observed.
    StampSpans {
        /// Count what would be stamped, but make no changes.
        #[arg(long)]
        dry_run: bool,

        /// Stamp spans as they existed at this historical revision (commit
        /// SHA, tag, branch, `HEAD~N`, ...) instead of each repo's live
        /// HEAD. Resolved independently per repo; a repo where `rev` doesn't
        /// resolve is skipped, never guessed. One rev per invocation.
        #[arg(long)]
        at: Option<String>,

        /// Restrict to this one repo root instead of every repo root the
        /// code graph already knows about. Requires `--at` — HEAD-mode
        /// stamping (`backfill_stamp_spans`) has no repo filter, and
        /// silently ignoring the flag would stamp every known repo.
        #[arg(long, requires = "at")]
        repo: Option<String>,
    },
}

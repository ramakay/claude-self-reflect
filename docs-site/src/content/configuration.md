# Configuration

Find the setting for a job, and set it on the process that reads it.

## Register the MCP server

`csr-engine setup` registers the server. To register it manually with Claude Code, run `claude mcp add claude-self-reflect csr-engine -s user`. `csr-engine setup --codex-only` checks Codex registration and applies its compaction choice.

## Preview hook changes

Preview the Claude hook entries with `csr-engine hook install`. Apply them to `$HOME/.claude/settings.json` with `csr-engine hook install --apply`. Codex and agy get local memory and confirmed-edit hooks by default. Review `/hooks` in Codex and start a new agy session. Use `csr-engine setup --host-memory off` to save an opt-out.

## Set a variable on the right process

Set a variable in the environment of the process that reads it: the hook, the MCP server or the daemon. Restart a running daemon or MCP server to make it read the new value. An installer answer affects one setup run.

On macOS, `setup` copies the `CSR_*` variables of its own process (except installer answers) and `CODEX_HOME` into the daemon agent. To change a daemon setting, set it and run setup again, for example `CSR_NO_DREAMING=1 csr-engine setup`.

## Switch off an automatic feature

| Feature | Switch it off with |
|---|---|
| Recap at session start | `CSR_NO_RECAP=1` |
| "Learnt" line at session start | `CSR_NO_LEARNT=1` |
| Pointer to the replaced turns after Claude Code compacts | `CSR_NO_COMPACT_POINTER=1` |
| Session briefings, stories and ratification (`claude -p` calls) | `CSR_NO_AI_NARRATIVES=1` |
| Ratification only | `CSR_NO_RATIFICATION=1` |
| Batch API narrator (runs only with `ANTHROPIC_API_KEY`) | `csr-engine daemon --no-ai` |
| Dreams: the daemon's checks against git | `CSR_NO_DREAMING=1` (on macOS, run setup again with it), or decline Dreams at setup |
| Live what-if checks | Decline Dreams at setup, set `CSR_NO_DREAMING=1` for all agents, or use Dreams in `/config` for Claude Code |
| The extra dream pass at Claude Code compaction | `CSR_NO_DREAM_ON_COMPACT=1` |
| Dream lines added to prompts | `CSR_NO_DREAM_INJECT=1` |
| The Companion's queue of replies to judge | `CSR_NO_DREAM_VERDICT=1` |
| Dream notes on search results, `csr_why` and status | `CSR_DREAM_CONSUMPTION=off` |
| Past work that arrives with a prompt, in any agent | `CSR_NO_PROMPT_RECALL=1` |
| Anti-patterns and code-graph slices on prompts | `CSR_NO_ANTI_PATTERNS=1`, `CSR_NO_GRAPH_SLICES=1` |
| Prompt recall, recaps and local edit tracking in Codex and agy | `CSR_NO_HOST_MEMORY=1` |
| Intent capture, task resolution proposals | `CSR_NO_INTENT_CAPTURE=1`, `CSR_NO_TASK_RESOLUTION=1` |
| The Bridge | `csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1` |
| Automatic lead handoff | `auto_handoff = false` in `bridge.toml` |
| Goals delivered to your windows | `CSR_GOAL_DELIVERY=0` |
| Automatic panes in Codex and agy | `CSR_NO_PANE=1` |
| The picture panel (the pane keeps the classic cards) | `CSR_COMPANION_RENDERER=classic` |
| Dreams that go to your agent by themselves | `csr-engine setup --dreams-to-agent off`, the **Auto** switch on the Duck card, or `CSR_DUCK_AUTO_REVIEW=0` |
| Transcript mirror | `CSR_NO_MIRROR=1` |
| Message index and message search | `CSR_MESSAGE_PARTS=0` |
| Code map | `CSR_NO_CODEMAP=1` |
| Codex import | `CSR_NO_CODEX_IMPORT=1` |
| Keeping index files warm | `CSR_NO_INDEX_KEEPWARM=1` |
| Daemon upkeep: memory registry, provenance backfill, graph drain, health probe | `CSR_NO_MEMORY_REGISTRY=1`, `CSR_NO_PROVENANCE_BACKFILL=1`, `CSR_NO_GRAPH_DRAIN=1`, `CSR_NO_HEALTH=1` |
| Reaction shadow scoring | `CSR_NO_REACTION_SHADOW=1` |
| Journal server | `CSR_NO_JOURNAL_SERVER=1` |
| Compaction warning, story map, continuation lookup | `CSR_NO_NATIVE_WARN=1`, `CSR_NO_STORY_MAP=1`, `CSR_NO_CONTINUED=1` |
| Claude Code offers and Auto in the Companion | **Compact at the right moment** in `/config` set to `off`. See [Compaction](#/docs/compaction#ask-auto-or-off) |
| What-if questions in Codex or agy | `csr-engine setup --what-if codex off` or `csr-engine setup --what-if agy off` |
| Codex compact offers and notes | Run `csr-engine companion bridge codex-compact set off` first. It removes only Self-Reflect’s unchanged Auto line for new threads. Then export `CSR_NO_CODEX_COMPACT=1` to stop notes too |
| "You should know" watch (off until you turn it on) | `CSR_NO_YSK_WATCH=1`, `CSR_NO_YSK_BRIEF=1` |
| agy usage reading, Claude per-model limits | `CSR_NO_AGY=1`, `CSR_NO_CLAUDE_QUOTA=1` |
| Admin cost and Console balance reads (only with a key) | `CSR_ADMIN_COST=off`, `CSR_CONSOLE_BALANCE=off` |

`CSR_NO_SECRET_SCRUB` also turns off a feature, the secret scrub. Do not set it: copies made with it can keep credentials.

Declining Dreams at setup stops night passes and live what-if checks in Claude Code, Codex and agy. Claude Code applies the choice to Dreams in `/config` when the plugin starts. If the host refuses the change, Claude Code's live looks stay off. You can later change Dreams in `/config` after the choice is applied. For Codex and agy, use `csr-engine setup --what-if codex on` or `csr-engine setup --what-if agy on` to turn their live looks back on. An upgrade keeps the daemon's previous decline and respects later choices for each agent. To turn night passes back on, run `csr-engine setup` in a terminal and answer yes to Dreams. It also restores switches turned off by setup and respects per-agent switches you turned off yourself. If a vendor setting or hook fails to update, setup continues and prints the command to retry the change.

These automatic features have no switch of their own:

- In Claude Code, episode capture at Stop, edit tracking after a tool call and the snapshot before compaction.
- Import of Claude transcripts and file watching by the daemon.
- Daemon extraction, consolidation, plan import, session registry, nightly re-ranker training, database upkeep and the hourly Bridge backup (the last 24 are kept).

## Choose variables by job

Use `1` for a switch unless the row says otherwise. Most switches are only in the table above.

### Installation and consent

| Variable | What to set |
|---|---|
| `CSR_VERSION`, `CSR_INSTALL_DIR` | Shell installer release version and binary destination directory. An explicit version argument takes precedence. |
| `CSR_TARBALL`, `CSR_RELEASE_BASE_URL` | Choose a local archive by absolute path or a directory holding release artifacts. The installer accepts one source at a time. |
| `CSR_CHECKSUMS` | Path or URL for the archive checksums. Verification still runs for a local archive. |
| `CSR_SKIP_SETUP`, `CSR_AUTO_SETUP` | Set the first to `1` to skip setup after download. Set the second to `1` to run setup without its interactive prompt. |
| `CSR_FORCE_POSTINSTALL`, `CSR_SKIP_BINARY_DOWNLOAD` | Package installer controls. Use `1` to force the development postinstall path or to skip its binary download, respectively. |
| `CSR_TTY` | Terminal device for the shell installer's setup prompt. Defaults to `/dev/tty`. |
| `CSR_DREAMS_CONSENT`, `CSR_BRIDGE_CONSENT` | Installer answers (`yes` or `no`) for Dreams and Bridge. |
| `CSR_BRIDGE_CONSENT_VENDORS` | Comma-separated vendor names covered by the installer's Bridge answer. |
| `CSR_MODEL_LIMITS_CONSENT`, `CSR_AUTO_HANDOFF_CONSENT` | Installer answers (`yes` or `no`) for model-limit access and automatic lead handoff. |
| `CSR_NO_DAEMON`, `CSR_NO_CODEX_MCP` | Set the first to `1` to skip daemon installation. Set the second to `1` to skip Codex MCP registration, hook installation and native Auto setup. |
| `CSR_NO_TM_EXCLUDE` | Use `1` to keep the `index-v3`, `models` and `cache` folders in Time Machine. Setup leaves them out by default (macOS). |

### Storage, imports and background work

| Variable | What to set |
|---|---|
| `CSR_MIRROR_KEEP_IMAGES` | Use `1` to retain image payloads in mirrored transcripts. By default a picture becomes a short marker, also inside a tool result, so copies stay small. |
| `CSR_NO_ECHO_FOLD` | Set it to any value to print every copy of the same tool output when you read turns back. By default one page shows it once. |
| `CSR_MIRROR_SEAL_SECS` | Seconds before an inactive mirrored transcript is eligible for sealing (default 3,600). |
| `CSR_SQLITE_CACHE_KIB` | Set a positive page-cache budget in KiB for SQLite read connections. |
| `CSR_TOKIO_WORKERS`, `CSR_EMBED_THREADS` | Worker thread count for the Tokio runtime and intra-operation thread count for embeddings. |
| `CSR_ENRICH_INITIAL_DELAY_SECS` | Initial enrichment delay in seconds. Default 120. Use 0 to start immediately. |
| `CSR_NO_MALLOC_TUNING`, `CSR_NO_DAEMON_MALLOC_TUNING` | Opt out of role-specific allocator tuning or the daemon's allocator tuning. |
| `CSR_DAEMON_PROXY`, `CSR_NO_DAEMON_PROXY` | Request the daemon vector service or disable use of that service. |
| `CSR_NO_VECTOR_GEN` | Bypass the active vector generation and use the HNSW path. |
| `CSR_GEMMA_DIMS` | Opt in to Gemma chunk embeddings with `768` or `256`. Unset (the default), `off`, `0` and any other value keep MiniLM as the only chunk embedder. Turning it on downloads the model and embeds your history in the background. The daemon and the MCP server each read it, so set it for both. On macOS, `CSR_GEMMA_DIMS=768 csr-engine setup` writes it into the daemon agent. To turn it off again, run setup with `CSR_GEMMA_DIMS=off` and remove it from the MCP server. |
| `CSR_GEN_BUILD_THREADS` | Number of threads the regeneration child can use to build an index. |
| `CSR_GEN_REGEN_ROWS`, `CSR_GEN_REGEN_MIN_SECS`, `CSR_GEN_TICK_SECS` | Set the pending-row threshold, minimum regeneration interval and daemon check interval. The first two default to 10,000 rows and 1,800 seconds. Both intervals use seconds. |
| `CSR_GRAPH_DRAIN_INTERVAL_SECS` | Check interval for background graph work, in seconds. |
| `CSR_INDEX_KEEPWARM_SECS` | Activity window for keeping index files warm, in seconds (default 1,800). |
| `CSR_GEMMA_DUTY_PCT`, `CSR_GEN_CPU_PERCENT` | How hard background index work runs: the Gemma embedding duty (5 to 100) and the CPU share of a background rebuild (1 to 100, default 40). |

### Search, MCP and hooks

Recall leaves weak matches out of your prompt. [Search](#/docs/search) explains the two searches. Message search models download once: see [what the first run downloads](#/docs/installation#what-the-first-run-downloads).

| Variable | What to set |
|---|---|
| `CSR_PARTS_MODEL_DIR` | Where the message search keeps its models. Default: `parts-models` beside the embedding model cache. |
| `CSR_PARTS_THREADS` | Threads a model may use. Default: the machine's cores, at most 8. |
| `CSR_PARTS_GPU` | `0` keeps the message search off a Mac's GPU. The re-ranker then runs on the CPU, which `status` says. |
| `CSR_PARTS_RANKING` | Defaults to `full` on a supported Mac GPU and to `quick` without one. `full` found 19 more answers than `quick` on the [development set](#/docs/recall-eval) and takes about five times as long on a CPU. Set this on the MCP server and the daemon. The process holding the models decides. Check `csr-engine status`. |
| `CSR_PARTS_SETTINGS` | A JSON file that replaces the search's built-in settings, for measuring. A file that cannot be read is an error. |
| `CSR_OUTCOME_BOOST` | Off by default. Use `1` to let a session that ended well raise what the earlier search already showed from it. |
| `CSR_SEARCH_MODE` | Choose `vector` or `fts` for one search channel. The default is hybrid. |
| `CSR_WIDE_EVIDENCE` | Set to `0` to stop adding extra passages to searches that include `alternates`. |
| `CSR_EXACT_PHRASE` | Set to `0` to turn off the exact-phrase lookup. |
| `CSR_SCOPED_EXACT` | Set to `0` to use the graph search inside one project. By default, a project that holds up to 20,000 passages together with its aliases is read directly. |
| `CSR_PAGE_HEADER_FIRST` | Set to `1` to put the summary and search details above the passages, as before 10.1.6. |
| `CSR_KEYWORD_ALL_TERMS` | Use `1` to search the full keyword expression instead of selecting a smaller set of terms from their corpus frequencies. |
| `CSR_CE_MODEL_DIR`, `CSR_STATIC_MODEL_DIR` | Local model directories for the cross-encoder and static embedder, respectively. |
| `CSR_CE_ARENA`, `CSR_CE_ARENA_SHRINK` | Use `0` for the first to disable the CPU arena when the large-block cache is off. Use `0` for the second to keep the arena at its largest run. |
| `CSR_RETRIEVAL_LEGACY`, `CSR_TRAINED_RERANK` | Use `1` to select the legacy retrieval policy or request the latest compatible trained reranker. |
| `CSR_EPISODES`, `CSR_NO_EPISODES`, `CSR_NO_EPISODE_VECTORS` | Opt into episode search, disable that channel, or disable just its dense-vector results. Each switch accepts a nonempty value other than `0`. |
| `CSR_NO_ECHO_FILTER`, `CSR_NO_SYNTHETIC_FILTER` | Use `1` to retain transcript echoes or synthetic rows normally filtered during recall. |
| `CSR_INDEPENDENT_PASSAGES`, `CSR_PASSAGE_COVERAGE`, `CSR_WEIGHTED_PASSAGES` | Passage choice in the earlier search. `0` turns off either of the first two. `1` turns on the third. |
| `CSR_CE_THREADS`, `CSR_CE_CACHE`, `CSR_CE_SPIN`, `CSR_CE_PARALLEL`, `CSR_CE_BUCKET` | Re-ranker tuning: threads (1 to 8), `0` for no score cache, `0` for no thread spinning, `1` for parallel runs, `1` for batch ordering. |
| `CSR_NO_SAME_TEXT_COLLAPSE`, `CSR_NO_RECALL_LANES` | Use `1` to retain repeated text or run recall reads on one lane. |
| `CSR_NO_VALIDITY_PARTITION`, `CSR_ACTIVE_FORGETTING` | Disable validity-based result partitioning or opt into faster temporal decay and score ordering. |
| `CSR_USER_DECISIONS`, `CSR_NO_ASSERTIONS` | Set the path to the owner-decision seed file, or disable the assertion rules in recall. |
| `CSR_MCP_HOOK_TOOL`, `CSR_MCP_TASKS` | Use `1` to expose the prompt-hook measurement tool or enable the optional MCP task path. |
| `CSR_NO_PROMPT_GATE` | Use `1` to bypass the prompt send gate. This lets weak matches into the prompt. Normally a search block needs a top score of at least 0.45 and three rendered past-conversation items. Set the same value in the hook and daemon. |
| `CSR_STOP_INLINE` | Use `1` to run Stop work inside the hook process. |
| `CSR_HOOK_DEADLINE_SECS` | Set a positive deadline in seconds for `session-start`, `precompact`, `post-tool-use` and `session-briefing`. |
| `CSR_TIMING_LOG`, `CSR_NO_TIMING_DETAIL` | Override the hook timing log path. Use `1` for the second variable to suppress prompt detail lines while retaining timings. |
| `CSR_REACTION_SHADOW_DIR`, `CSR_NO_REACTION_SHADOW` | Set the reaction shadow model directory or disable shadow scoring. |

### Models, dreams and journal

The daemon checks old decisions against git every six hours. Claude Code’s PreCompact hook can start an extra check. When a task you finished matches an item you confirmed as still open, Self-Reflect proposes to close it. You confirm with [`csr_resolve`](#/docs/mcp-tools).

Anthropic API workers resolve credentials separately from Claude Code. `companion api setup` can save a key in Keychain or register an environment file. The optional Batch API narrator reads `ANTHROPIC_API_KEY`. Claude CLI children can inherit that key. Worker validation, credit accounting and Console polling have separate credential paths.

| Variable | What to set |
|---|---|
| `CSR_NARRATIVE_MODEL`, `CSR_RATIFICATION_MODEL` | Override the narrative or ratification model. The CLI fallback tries `haiku` and then its own default. The Batch API narrator also reads the narrative override and otherwise uses `claude-haiku-4-5-20251001`. |
| `CSR_ANTHROPIC_VERSION` | Override the Anthropic API version header used by the batch client. Default `2023-06-01`. |
| `CSR_NO_AI_NARRATIVES` | Disable the Claude CLI narrative paths that honor this switch, including story rewrites and dream threads. Use `daemon --no-ai` to skip the separate Batch API narrator. Companion Dreams has its own writer selection. |
| `CSR_STORY_REWRITES` | Use `1` to request a metered CLI rewrite after Claude Code compacts and at session end when there has been a new user request. |
| `CSR_HEADLESS_USER_SETTINGS` | Use `1` to retain user settings for headless Claude CLI children or `0` to force isolation. |
| `CSR_RATIFICATION_INTERVAL_SECS`, `CSR_RATIFICATION_PER_HOUR`, `CSR_RATIFICATION_DAYS` | Set the ratification tick interval, hourly processing budget and active-conversation window. The latter two default to four conversations per hour and seven days. Set the day window to 0 to include all ages. |
| `CSR_LEDGER_REPOS` | Colon-separated repositories to search for commits supporting a ratification. |
| `CSR_DREAM_EFFORT`, `CSR_DREAM_THREAD_MODEL` | Choose `less`, `balanced` (default) or `max`. Their models are `haiku-4`, `sonnet-5` and `opus-5`. The explicit thread model overrides the tier's choice. |
| `CSR_DREAM_THREADS`, `CSR_DREAM_THREADS_CAP` | Use `1` to opt into metered thread synthesis. Set a positive candidate cap per pass. |
| `CSR_DREAM_BUDGET`, `CSR_DREAM_PLANS_CAP` | Set the nightly model-call allowance shared across passes (tier defaults 10, 25 and 50), or the number of dream items considered for plans per pass (default 20). |
| `CSR_NIGHT_ACTOR_CMD` | Select the external night actor command for dream work. |
| `CSR_DREAM_INTERVAL_SECS`, `CSR_DREAM_IDLE_MINS` | Set the normal cadence in seconds (default 21,600) and the idle threshold in minutes (default 30). |
| `CSR_DREAM_FLOOR_HOUR`, `CSR_DREAM_FLOOR_GRACE_HOURS` | Set the local hour (0 to 23, default 3) and the grace period in hours (1 to 23, default 6) for a missed pass. |
| `CSR_DREAM_CONSUMPTION` | `annotate` (default) adds dream-verdict notes with commit receipts to search results and `csr_why`, and shows verdict counts in status. `full` (also `1` or `true`) additionally lowers the rank of affected search results and adds the “Learnt-then-retired while away” recap. `off` (also `0` or `false`) disables all four effects. Unrecognized values use `annotate`. |
| `CSR_DREAM_WRITER` | Set to `claude` to select the Claude writer for Companion Dreams. |
| `CSR_JOURNAL_PORT`, `CSR_JOURNAL_NO_SCAN` | Set the journal's loopback port (default 7373), or use `1` to skip report-time scanning. |

### Companion and Bridge

| Variable | What to set |
|---|---|
| `CSR_BRIDGE_INDEPENDENT` | Use `1` so this window joins the room and never takes the lead. |
| `CSR_NO_FACTORY_LEAD_HOLD` | No longer moves the seat: a live lead keeps it, with or without live workers. |
| `CSR_BRIDGE_AUTO_WAKE` | Use `0` to turn off automatic wakes for addressed asks and tasks. It wins over `csr-engine companion bridge wake on`. The machine-wide choice lives in `bridge-wake.json` in the keep folder. |
| `CSR_NO_CODEX_PANE_BINDING` | Use `1` to disable Codex pane binding. This affects the herdr wake path in older Codex versions. |
| `CSR_NO_PANE`, `CSR_PANE_HERDR_EVENTS` | Use `1` for the first to suppress automatic panes in Codex and agy. Use `0` for the second to stop subscribing to herdr events. |
| `CSR_PANE_NO_SLEEP`, `CSR_PANE_IDLE_MINS` | Use `1` to keep a pane awake, or set its idle timeout in minutes. |
| `CSR_COMPANION_RENDERER` | `classic` keeps the pane's cards as they were in 10.1.5. Unset, the pane draws the picture panel where the terminal and the GPU allow it. |
| `CSR_COMPANION_PIXELS` | `0` turns off terminal graphics, so the pane draws text. `1` forces them on. |
| `CSR_COMPANION_THEME` | `dark` or `light` for the classic cards. Unset or any other value draws dark. The picture panel does not read it: it starts light, and `b` switches. |
| `CSR_DUCK_AUTO_REVIEW` | `0` keeps dreams from going to your agent by themselves, on this computer. It wins over setup and over the panel's switch. |
| `CSR_NO_CODEX_COMPACT` | `1` stops Self-Reflect’s Codex compaction hooks and notes. It blocks changes through `codex-compact set` and leaves Codex’s native setting intact. |
| `CSR_CARD_LIFE_S`, `CSR_MAP_HOLD_S` | Set the notice lifetime or map hold time in seconds. |
| `CSR_PANE_RINGS`, `CSR_PANE_ROAD` | Use `1` to display pane rings or the road view for live evaluations. |
| `CSR_READER`, `CSR_NO_NEON` | Select `neon` to use the agy reader ([how it reads](#/docs/how-the-companion-thinks)). Use `1` for the second variable to disable it. |
| `CSR_AGY_BIN` | The agy executable used for usage readings. The reading needs agy 1.5.22 or later. |
| `CC_CTX_AMBER_TOKENS`, `CC_CTX_RED_TOKENS` | Masthead context thresholds. Defaults are 100,000 and 400,000 tokens. |
| `API_LANES_HOME` | Worker credit and ledger directory. Defaults to `$HOME/.agents/api-lanes`. |
| `CSR_ENGINE_BIN` | Override the engine executable used by Companion to rebuild a story. |

### Host settings used by CSR

| Variable | Where it applies |
|---|---|
| `CLAUDE_CONFIG_DIR`, `CODEX_HOME` | Claude's configuration root for session discovery and managed instructions, and Codex's configuration root for setup. |
| `MCP_CLIENT_CWD`, `CLAUDE_PROJECT_DIR` | The default project scope for recall first uses the MCP client's directory and then the Claude project directory when available. With neither set, the MCP server uses the folder it runs in. |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, `DISABLE_AUTO_COMPACT` | Claude Code's window override and disable switch. Companion reads them when deciding whether to show a native compaction warning. |
| `CODEX_USAGE_CEILING` | Percentage ceiling for the `codex-job.sh usage` gate read by lead election. Defaults to 90 for this command. |
| `XDG_CONFIG_HOME` | The code map looks for Git's global ignore file under `git/ignore` in this directory. |

### Code map

The daemon maps the definitions in repositories you name or worked in recently. An inactive repository keeps its stored map.

| Variable | What to set |
|---|---|
| `CSR_CODEMAP_REPOS` | Extra repositories to map, separated by colons. |
| `CSR_CODEMAP_MAX_REPOS`, `CSR_CODEMAP_ACTIVE_HOURS` | Maximum active repositories (default 16) and hours after the last session signal (default 24). |
| `CSR_CODEMAP_POLL_SECS`, `CSR_CODEMAP_NO_WATCH` | Seconds between polls (default 60). Use `1` for the second variable to turn off the watcher while retaining polling and the hook queue. |
| `CSR_CODEMAP_LOCK_WAIT_SECS`, `CSR_CODEMAP_ALLOW_TEMP` | Seconds to wait for a repository scan lock (default 30). Use `1` for the second variable to allow repositories under temporary paths. |

## Configure the Bridge and API callers

Paths in this table are relative to `$HOME/.claude-self-reflect/`.

| File | Contents |
|---|---|
| `csr-companion/bridge.toml` | Worker lanes, gates, kits, safety rules, API credential fallback and automatic handoff defaults. |
| `csr-companion/bridge-lead.toml` | Lead model ladder, lease and election policy. Headless lead seats are disabled. |
| `csr-companion/api-limits.json` | Anthropic API rate limits and observation time from `csr-engine companion api setup`. |
| `console-org.json` | Claude Console organization selected during `csr-engine companion api setup --console`. |
| `console-balance.json` | Cached Console balance, state and fetch time. |

## Back up a live database

The default SQLite file is `$HOME/.claude-self-reflect/csr-engine.db`. Use the global `--db-path <path>` option to choose another database. Use `--projects-dir <path>` to choose another Claude projects directory.

### Backup

Nightly backups are off until you turn them on. The daemon checks each new copy before it replaces the last one. It keeps one copy, not a history.

With the daemon running, create `backup.toml` in the directory containing `csr-engine.db`. Set `room_repo` to the absolute path of your repository. The daemon uses this room for backup alerts.

```toml
enabled = true
local_time = "03:30"
room_repo = "/absolute/path/to/your/repository"
```

At the scheduled local time, the daemon uses SQLite’s online backup API to include committed changes in the write-ahead log. Check `backup-status.json` beside the database. When `last_run.local.state` is `complete`, the corpus snapshot is `db-backups/csr-engine.nightly.db` under that directory. The job also writes `export/csr-memory.db` and takes a separate Bridge snapshot when applicable. Keep a separate copy of the transcript mirror if you need to recover deleted source transcripts.

For optional off-machine shipping, add `ship_command` to `backup.toml`. Its value is an argument array beginning with an absolute executable path. The daemon passes the snapshot paths to that program after the local copy completes. The shipper receives `CSR_BACKUP_CORPUS` and `CSR_BACKUP_EXPORT`. When a Bridge snapshot exists, it also receives `CSR_BACKUP_BRIDGE` and, if present, `CSR_BACKUP_BRIDGE_HOURLY`. The status file records shipping separately.

### Reset

Preview integration removal with `csr-engine uninstall --dry-run`. Preview data removal with `csr-engine uninstall --purge --dry-run`. This retains the transcript mirror. Preview the plan that also deletes the mirror with `csr-engine uninstall --purge-mirror --dry-run`. If the vendor has deleted a source transcript, the mirror may hold its only remaining copy. Apply the chosen level by replacing `--dry-run` with `--yes`. Read the output for skipped or incomplete steps. Reinstall the binary before running setup again if uninstall removed it.

## Check disk usage

The message index is a second index, in `parts-v1` beside the database. In a test with 9,415 conversations it took 3.76 GB. Time Machine backs it up: setup leaves only `index-v3`, `models` and `cache` out of the backup.

Measure the data directory on the machine you plan to back up. For example, `du -sh "$HOME/.claude-self-reflect"` reports the allocated space for the directory. Measure the mirror, index generations and snapshots separately when budgeting for backups. Conversation counts alone cannot predict the size of their transcripts or embeddings.

## Diagnostics and test controls

These names identify instrumentation, process handoffs and test fixtures. Leave process handoffs to the engine. Other test harness variables are omitted.

| Where the names are read | Variables and purpose |
|---|---|
| Timing and comparison | `CSR_STAGE_TIMING_FILE` selects the output file. `CSR_STAGE_TIMELINE` adds a per-stage timeline. `CSR_HOOK_TIMING_PROBE` enables hook transport instrumentation. `CSR_DEBUG_CORRELATE` traces prompt correlation. |
| Evaluation | `CSR_EVAL_DUMP_SHADOW` and `CSR_WCR_DUMP` dump graph-evaluation results. `CSR_TIME_SCALE` accelerates selected runtime waits. |
| Pane rendering | `CSR_COMPANION_CELL` supplies cell geometry. `CSR_COMPANION_NOW` supplies the clock. `CSR_PANE_KEYS` replays input. `CSR_PANE_FRAME_LOG` logs each frame draw and its trigger. `CSR_RELAY_LOG` selects a relay log. |
| Process handoff | `CSR_BRIDGE_RUN`, `CSR_BRIDGE_SEAT` and `CSR_LEAD_TERM` carry run, seat and lead-term context. `CSR_REGEN_PARENT_PID` identifies the index builder's parent. `CSR_HOOK_DETACHED` and `CSR_DISABLE_RECURSIVE_HOOKS` guard child hook execution. |
| Restart and pane handoff | `CSR_DAEMON_MALLOC_REEXEC` and `CSR_MALLOC_REEXEC` mark allocator restarts. `CSR_PANE_HOME_ENGINE` preserves the home binary. `CSR_PANE_WAKE_INPUT` carries buffered keys. `CSR_PANE_REST_MARK`, `CSR_PANE_REST_TRANSCRIPT`, `CSR_PANE_REST_VENDOR_SOURCES` and `CSR_PANE_REST_WAKE_FD` carry dormant-pane state. |
| Timing and executable overrides for diagnostics | `CSR_DAEMON_STOP_WAIT_MS`, `CSR_LEASE_PAUSE_MS`, `CSR_STOP_NO_WAIT`, `CSR_STOP_WORK_EXE` and `CSR_SECURITY_BIN` control test delays, the Stop worker or the Keychain executable. |
| Pane watchdog tests | `CSR_PANE_TEST_ALARM`, `CSR_PANE_TEST_STICK` and `CSR_PANE_TEST_TERM_AT_END` drive watchdog and terminal lifecycle cases. |
| Import, relay and database probes | `CSR_AGY_AUDIT_DIR`, `CSR_BLESS_RELAY`, `CSR_DIFF_REPO`, `CSR_PROBE_DB`, `CSR_R3_LOCK_CHILD`, `CSR_R3_STARTUP_DB`, `CSR_R4_PREFLIGHT_DB`, `CSR_R4_RACE_DIR` and `CSR_R4_RACE_ID` select fixtures and child processes. |
| Recall and delivery fixtures | `CSR_RECALL_BENCH_DB`, `CSR_RECALL_BENCH_OUT`, `CSR_RECALL_BENCH_ROUNDS`, `CSR_RECALL_BENCH_TOOLS`, `CSR_RECOUNT_LOG` and `CSR_RECOUNT_NOW` supply benchmark and recount inputs. |
| Replay and rescore fixtures | `CSR_REPLAY_DIR`, `CSR_REPLAY_OUT`, `CSR_REPLAY_PAIRS`, `CSR_REPLAY_STARTS`, `CSR_RESCORE_DUMP` and `CSR_RESCORE_PROBES` supply replay and rescoring inputs. |
| SessionStart and child-process fixtures | `CSR_SB_DATA`, `CSR_SB_DIR`, `CSR_SB_LINES`, `CSR_SB_SESSION`, `CSR_SB_STALE_LINES`, `CSR_TEST_DAEMON_CACHE_CHILD`, `CSR_TEST_ENDPOINT_LOCK_CHILD` and `CSR_TEST_NEVER_SET_9F2` are test inputs. |

For Codex 0.156.0 or later, choosing Auto sets `model_post_turn_compact_threshold_percent = 70` if you have no value of your own. Setup does the same when your choice is already Auto, or follows Claude Code's Auto. Self-Reflect saves a private backup and receipt. Ask, Off and uninstall remove only the unchanged line Self-Reflect added. New threads load the setting.

## Where to go next

- [Run a command](#/docs/cli).
- [Check data exposure](#/docs/privacy) to see where each caller sends data and which account pays.

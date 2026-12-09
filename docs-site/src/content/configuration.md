# Configure the process that uses a setting

Find the host, daemon or installer setting you need and configure a consistent database snapshot.

**Works in** Claude Code, Codex and agy. Set host-specific options in the process named below.

## Register the MCP server

`csr-engine setup` registers the server. To register it manually with Claude Code, run `claude mcp add claude-self-reflect csr-engine -s user`. For Codex registration alone, run `csr-engine setup --codex-only`.

## Preview hook changes

Preview the Claude hook entries with `csr-engine hook install`. Apply them to `$HOME/.claude/settings.json` with `csr-engine hook install --apply`.

## Choose variables by process

Set a variable in the environment of the process that reads it. An installer answer affects one setup run. A running daemon or MCP server needs a restart to pick up a new environment. Use `1` for a disable switch unless its row specifies another value.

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
| `CSR_NO_DAEMON`, `CSR_NO_CODEX_MCP` | Use `1` to skip daemon installation or Codex MCP registration during setup. |
| `CSR_NO_TM_EXCLUDE` | Use `1` to skip setup's Time Machine exclusion. |

### Storage, imports and background work

| Variable | What to set |
|---|---|
| `CSR_NO_MIRROR` | Use `1` to stop copying transcripts into the local mirror. |
| `CSR_MIRROR_KEEP_IMAGES` | Use `1` to retain image payloads in mirrored transcripts. New copies normally omit those payloads. |
| `CSR_MIRROR_SEAL_SECS` | Seconds before an inactive mirrored transcript is eligible for sealing (default 3,600). |
| `CSR_NO_SECRET_SCRUB` | Disables secret scrubbing. Copies made with this override can retain credentials. |
| `CSR_NO_CODEX_IMPORT` | Use `1` to disable daemon import of Codex rollouts. |
| `CSR_SQLITE_CACHE_KIB` | Set a positive page-cache budget in KiB for SQLite read connections. |
| `CSR_TOKIO_WORKERS`, `CSR_EMBED_THREADS` | Worker thread count for the Tokio runtime and intra-operation thread count for embeddings. |
| `CSR_ENRICH_INITIAL_DELAY_SECS` | Initial enrichment delay in seconds. Default 120. Use 0 to start immediately. |
| `CSR_NO_MEMORY_REGISTRY`, `CSR_NO_PROVENANCE_BACKFILL` | Use `1` to skip daemon memory-registry work or background provenance backfill. |
| `CSR_NO_GRAPH_DRAIN`, `CSR_GRAPH_DRAIN_INTERVAL_SECS` | Disable background draining of graph work with `1`, or set the check interval in seconds. |
| `CSR_NO_HEALTH` | Disable the daemon's health measurement loop. |
| `CSR_NO_MALLOC_TUNING`, `CSR_NO_DAEMON_MALLOC_TUNING` | Opt out of role-specific allocator tuning or the daemon's allocator tuning. |
| `CSR_DAEMON_PROXY`, `CSR_NO_DAEMON_PROXY` | Request the daemon vector service or disable use of that service. |
| `CSR_NO_VECTOR_GEN` | Bypass the active vector generation and use the HNSW path. |
| `CSR_GEN_BUILD_THREADS` | Number of threads the regeneration child can use to build an index. |
| `CSR_GEN_REGEN_ROWS`, `CSR_GEN_REGEN_MIN_SECS`, `CSR_GEN_TICK_SECS` | Set the pending-row threshold, minimum regeneration interval and daemon check interval. The first two default to 10,000 rows and 1,800 seconds. Both intervals use seconds. |
| `CSR_NO_INDEX_KEEPWARM`, `CSR_INDEX_KEEPWARM_SECS` | Set the first to `1` to stop warming active index files. The second sets the activity window in seconds (default 1,800). |

### Search, MCP and hooks

| Variable | What to set |
|---|---|
| `CSR_SEARCH_MODE` | Choose `vector` or `fts` for one search channel. The default is hybrid. |
| `CSR_KEYWORD_ALL_TERMS` | Use `1` to search the full keyword expression instead of selecting a smaller set of terms from their corpus frequencies. |
| `CSR_CE_MODEL_DIR`, `CSR_STATIC_MODEL_DIR` | Local model directories for the cross-encoder and static embedder, respectively. |
| `CSR_CE_ARENA`, `CSR_CE_ARENA_SHRINK` | Use `0` for the first to disable the CPU arena when the large-block cache is off. Use `0` for the second to keep the arena at its largest run. |
| `CSR_RETRIEVAL_LEGACY`, `CSR_TRAINED_RERANK` | Use `1` to select the legacy retrieval policy or request the latest compatible trained reranker. |
| `CSR_EPISODES`, `CSR_NO_EPISODES`, `CSR_NO_EPISODE_VECTORS` | Opt into episode search, disable that channel, or disable just its dense-vector results. Each switch accepts a nonempty value other than `0`. |
| `CSR_NO_ECHO_FILTER`, `CSR_NO_SYNTHETIC_FILTER` | Use `1` to retain transcript echoes or synthetic rows normally filtered during recall. |
| `CSR_NO_SAME_TEXT_COLLAPSE`, `CSR_NO_RECALL_LANES` | Use `1` to retain repeated text or run recall reads on one lane. |
| `CSR_NO_VALIDITY_PARTITION`, `CSR_ACTIVE_FORGETTING` | Disable validity-based result partitioning or opt into faster temporal decay and score ordering. |
| `CSR_USER_DECISIONS`, `CSR_NO_ASSERTIONS` | Set the path to the owner-decision seed file, or disable the assertion rules in recall. |
| `CSR_MCP_HOOK_TOOL`, `CSR_MCP_TASKS` | Use `1` to expose the prompt-hook measurement tool or enable the optional MCP task path. |
| `CSR_NO_PROMPT_GATE` | Use `1` to bypass the prompt send gate. Normally a search block needs a top score of at least 0.45 and three rendered past-conversation items. Set the same value in the hook and daemon. |
| `CSR_NO_ANTI_PATTERNS`, `CSR_NO_GRAPH_SLICES` | Skip anti-pattern recall or code-graph slices in prompt injection. |
| `CSR_NO_RECAP`, `CSR_NO_LEARNT`, `CSR_NO_COMPACT_POINTER` | Remove the SessionStart recap, the separate learnt line, or the post-compaction transcript pointer. |
| `CSR_NO_INTENT_CAPTURE`, `CSR_NO_TASK_RESOLUTION` | Set the first to `1` to skip Stop intent capture. Setting the second to any value suppresses resolution proposals. |
| `CSR_STOP_INLINE` | Use `1` to run Stop work inside the hook process. |
| `CSR_HOOK_DEADLINE_SECS` | Set a positive deadline in seconds for `session-start`, `precompact`, `post-tool-use` and `session-briefing`. |
| `CSR_TIMING_LOG`, `CSR_NO_TIMING_DETAIL` | Override the hook timing log path. Use `1` for the second variable to suppress prompt detail lines while retaining timings. |
| `CSR_REACTION_SHADOW_DIR`, `CSR_NO_REACTION_SHADOW` | Set the reaction shadow model directory or disable shadow scoring. |

### Models, dreams and journal

Anthropic API workers resolve credentials separately from Claude Code. `companion api setup` can save a key in Keychain or register an environment file. The optional Batch API narrator reads `ANTHROPIC_API_KEY`. Claude CLI children can inherit that key. Worker validation, credit accounting and Console polling have separate credential paths.

| Variable | What to set |
|---|---|
| `CSR_NARRATIVE_MODEL`, `CSR_RATIFICATION_MODEL` | Override the narrative or ratification model. The CLI fallback tries `haiku` and then its own default. The Batch API narrator also reads the narrative override and otherwise uses `claude-haiku-4-5-20251001`. |
| `CSR_ANTHROPIC_VERSION` | Override the Anthropic API version header used by the batch client. Default `2023-06-01`. |
| `CSR_NO_AI_NARRATIVES` | Disable the Claude CLI narrative paths that honor this switch, including story rewrites and dream threads. Use `daemon --no-ai` to skip the separate Batch API narrator. Companion Dreams has its own writer selection. |
| `CSR_STORY_REWRITES` | Use `1` to request a metered CLI rewrite after compaction and at session end when there has been a new user request. |
| `CSR_HEADLESS_USER_SETTINGS` | Use `1` to retain user settings for headless Claude CLI children or `0` to force isolation. |
| `CSR_NO_RATIFICATION` | Disable ratification enrichment. |
| `CSR_RATIFICATION_INTERVAL_SECS`, `CSR_RATIFICATION_PER_HOUR`, `CSR_RATIFICATION_DAYS` | Set the ratification tick interval, hourly processing budget and active-conversation window. The latter two default to four conversations per hour and seven days. Set the day window to 0 to include all ages. |
| `CSR_LEDGER_REPOS` | Colon-separated repositories to search for commits supporting a ratification. |
| `CSR_DREAM_EFFORT`, `CSR_DREAM_THREAD_MODEL` | Choose `less`, `balanced` (default) or `max`. Their models are `haiku-4`, `sonnet-5` and `opus-5`. The explicit thread model overrides the tier's choice. |
| `CSR_DREAM_THREADS`, `CSR_DREAM_THREADS_CAP` | Use `1` to opt into metered thread synthesis. Set a positive candidate cap per pass. |
| `CSR_DREAM_BUDGET`, `CSR_DREAM_PLANS_CAP` | Set the nightly model-call allowance shared across passes (tier defaults 10, 25 and 50), or the number of dream items considered for plans per pass (default 20). |
| `CSR_NIGHT_ACTOR_CMD` | Select the external night actor command for dream work. |
| `CSR_DREAM_INTERVAL_SECS`, `CSR_DREAM_IDLE_MINS` | Set the normal cadence in seconds (default 21,600) and the idle threshold in minutes (default 30). |
| `CSR_DREAM_FLOOR_HOUR`, `CSR_DREAM_FLOOR_GRACE_HOURS` | Set the local hour (0 to 23, default 3) and the grace period in hours (1 to 23, default 6) for a missed pass. |
| `CSR_NO_DREAMING`, `CSR_NO_DREAM_ON_COMPACT` | Disable the dreaming pass or skip only its compaction trigger. |
| `CSR_NO_DREAM_INJECT`, `CSR_NO_DREAM_VERDICT` | Disable prompt-time dream injection or the Companion reply-verdict queue. |
| `CSR_DREAM_CONSUMPTION` | `annotate` (default) adds dream-verdict notes with commit receipts to search results and shows verdict counts in status. `full` (also `1` or `true`) additionally lowers the rank of affected results and adds the “Learnt-then-retired while away” recap. `off` (also `0` or `false`) disables all four effects. Unrecognized values use `annotate`. |
| `CSR_DREAM_WRITER` | Set to `claude` to select the Claude writer for Companion Dreams. |
| `CSR_JOURNAL_PORT`, `CSR_NO_JOURNAL_SERVER`, `CSR_JOURNAL_NO_SCAN` | Set the journal's loopback port, disable the server, or use `1` to skip report-time scanning. |

### Companion and Bridge

| Variable | What to set |
|---|---|
| `CSR_NO_BRIDGE` | Use `1` to disable Bridge for this process, including when the room has consent. |
| `CSR_NO_FACTORY_LEAD_HOLD` | Use `1` to opt out of keeping a lead eligible while its launched workers are alive. |
| `CSR_NO_CODEX_PANE_BINDING` | Use `1` to disable Codex pane binding. This can prevent a directed wake. |
| `CSR_NO_PANE`, `CSR_PANE_HERDR_EVENTS` | Use `1` for the first to suppress automatic panes. Use `0` for the second to stop subscribing to herdr events. |
| `CSR_PANE_NO_SLEEP`, `CSR_PANE_IDLE_MINS` | Use `1` to keep a pane awake, or set its idle timeout in minutes. |
| `CSR_COMPANION_THEME`, `CSR_COMPANION_PIXELS` | Select the `dark` or `light` pane palette. Use `0` for pixels to turn off terminal graphics. |
| `CSR_CARD_LIFE_S`, `CSR_MAP_HOLD_S` | Set the notice lifetime or map hold time in seconds. |
| `CSR_PANE_RINGS`, `CSR_PANE_ROAD` | Use `1` to display pane rings or the road view for live evaluations. |
| `CSR_NO_NATIVE_WARN`, `CSR_NO_CONTINUED`, `CSR_NO_STORY_MAP` | Suppress native compaction warnings, continuation lookup or the companion story map. |
| `CSR_NO_YSK_WATCH`, `CSR_NO_YSK_BRIEF` | Disable collection of You Should Know side notes or omit their brief from the dreamer. |
| `CSR_READER`, `CSR_NO_NEON` | Select `neon` to use the agy-backed reader. Use `1` for the second variable to disable it. |
| `CSR_AGY_BIN`, `CSR_NO_AGY` | Choose the agy executable used for usage readings, or use `1` to disable the reading. |
| `CSR_NO_CLAUDE_QUOTA` | Use `1` to disable Claude per-model limit reads even if setup has consent. |
| `CSR_ADMIN_COST`, `CSR_CONSOLE_BALANCE` | Use `off` or `0` to stop the corresponding Admin cost refresh or Console balance poll. |
| `CC_CTX_AMBER_TOKENS`, `CC_CTX_RED_TOKENS` | Masthead context thresholds. Defaults are 100,000 and 400,000 tokens. |
| `API_LANES_HOME` | Worker credit and ledger directory. Defaults to `$HOME/.agents/api-lanes`. |
| `CSR_ENGINE_BIN` | Override the engine executable used by Companion to rebuild a story. |

### Host settings used by CSR

| Variable | Where it applies |
|---|---|
| `CLAUDE_CONFIG_DIR`, `CODEX_HOME` | Claude's configuration root for session discovery and managed instructions, and Codex's configuration root for setup. |
| `MCP_CLIENT_CWD`, `CLAUDE_PROJECT_DIR` | The default project scope for recall first uses the MCP client's directory and then the Claude project directory when available. |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, `DISABLE_AUTO_COMPACT` | Claude Code's window override and disable switch. Companion reads them when deciding whether to show a native compaction warning. |
| `CODEX_USAGE_CEILING` | Percentage ceiling for the `codex-job.sh usage` gate read by lead election. Defaults to 90 for this command. |
| `XDG_CONFIG_HOME` | The code map looks for Git's global ignore file under `git/ignore` in this directory. |

### Code map

The daemon discovers repositories from named paths and recent session activity. An inactive repository keeps its stored map.

| Variable | What to set |
|---|---|
| `CSR_NO_CODEMAP` | Set to `1` or `true` to disable mapping, including the watcher, hook enqueue, commands and MCP map sections. |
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

Measure the data directory on the machine you plan to back up. For example, `du -sh "$HOME/.claude-self-reflect"` reports the allocated space for the directory. Measure the mirror, index generations and snapshots separately when budgeting for backups. Conversation counts alone cannot predict the size of their transcripts or embeddings.

### Diagnostics and test controls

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

## Where to go next

- [Check data exposure](#/docs/privacy) to see where each caller sends data and which account pays.

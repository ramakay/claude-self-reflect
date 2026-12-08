# Find a command and its flags

Look up a command, its arguments and the flags it accepts. Check the preview before applying a removal.

**Works in** Claude Code, Codex and agy for transcripts, mirror and Bridge commands. Plain `setup`, `hook`, `companion plugin` and episode dreams are Claude Code only.

## Find a command

Run `csr-engine <command> --help` for a command's arguments. The tables omit the `csr-engine` prefix. Angle brackets name required values. Square brackets enclose optional arguments. For commands that write reports, samples or files, inspect the destination first. Use a new path or empty output directory to keep existing results.

### Default (no args)

`csr-engine` starts the MCP server on standard input and output. Use `--serve` to request the server explicitly, including after an import.

### setup

`setup [--no-companion] [--anthropic-key <key>]` imports conversations, registers MCP, installs hooks and attempts companion installation. On macOS it also configures the launch agent unless daemon setup is disabled. `--no-companion` skips the plugin. `--anthropic-key` saves a key for API narrative enrichment. `setup --codex-only` takes the separate Codex MCP registration path and exits.

### uninstall

| Command | Effect |
|---|---|
| `uninstall` or `uninstall --dry-run` | Preview removal of setup integrations. Keep the data directory. |
| `uninstall --purge --dry-run` | Preview removal of integrations and data while retaining the transcript mirror. |
| `uninstall --purge-mirror --dry-run` | Preview removal of integrations and data, including the transcript mirror. If the vendor has deleted the original, purging the mirror can erase the only remaining copy of that session. |
| `uninstall --yes` | After reviewing a preview above, replace `--dry-run` with `--yes` and keep the same purge flags. Plain `uninstall --yes` removes integrations and the installed binary while keeping data. `--purge` also removes the data directory except the mirror. `--purge-mirror` removes it all. |

The command accepts only the default database path. If removal cannot finish, it exits with a nonzero status and lists what remains. If the daemon still owns the data, follow the printed retry instruction after it stops.

### status

`status` and `status --json` print JSON. `--compact` produces a status line. `--swiftbar` formats a menu-bar report. `--stale` checks for stale processes without gathering database statistics. `--deep` requests fresh integrity and provenance checks and is ignored in compact mode.

### hook

`hook <name>` reads the host event. Event names include `session-start`, `session-briefing`, `session-end`, `precompact`, `post-compact`, `stop`, `post-tool-use` and `prompt-submit`. `hook install` previews hook configuration. `hook install --apply` writes it. `hook stop-work --session <session>` is the detached Stop worker. `subagent-stop` is a deprecated no-op.

### daemon

`daemon [--batch-size <count>] [--batch-time <minutes>] [--no-ai]` starts the background service. API narrative batches default to 10 conversations or 30 minutes. Use `--no-ai` to skip that API narrator. For measurements, `daemon --serve-only` starts just the warm prompt socket.

### eval

| Command | Check |
|---|---|
| `eval` | Quick suite of six checks. |
| `eval --full` | Full suite of 25 results, plus a separate CSR-text census. Add `--refresh-recall-sample` to draw a new known-item sample. |
| `eval --continuity`, `eval --continuity-live` | Run the continuity gate or probe the live index. |
| `eval --provenance`, `eval --codegraph` | Run the provenance or code-graph gate. Add `--live` to measure the code-graph gate against the live database. |

### telemetry

`telemetry [--since <window>] [--json] [--tui]` reports hook latency, startup and enrichment. The default window is 24 hours. Examples include `30m`, `7d` and `all`. `--tui` opens the live dashboard.

### codemap

| Command | Effect |
|---|---|
| `codemap add <path>` | Register the repository containing the path. |
| `codemap status`, then `codemap remove <path>` | Check which repository and worktrees are mapped. Removal drops their stored map views and disables automatic rediscovery of that repository. |
| `codemap scan --repo <path> [--session] [--json]` | Scan one repository. The session hook uses `--session` for its own protected folder. |
| `codemap scan --all [--json]` | Scan registered and discovered repositories. |
| `codemap drain --repo <path> [--debounce <seconds>]` | Rescan queued edits in that repository. The debounce defaults to five seconds. |
| `codemap status [--json]` | Inspect mapped worktrees, skipped repositories and freshness. |
| `codemap query <text> [--json] [--limit <count>]` | Find definitions by name, signature or path. The limit defaults to 20. |
| `codemap watch [--for <seconds>]` | Run the freshness loop in the foreground. |

### quality

`quality <file>` analyzes a source file with AST patterns.

### Transcripts and mirror

`transcript <session> <view>` reads a JSONL path or resolves a session ID. The reader can use the scrubbed mirror after the source is deleted. If only indexed chunks survive, it labels the reconstruction as partial. The views are `receipt`, `stats`, `prompts`, `yourasks`, `tools`, `files`, `errors`, `slice` and `grep`.

| Options or command | Use |
|---|---|
| `--project <name>`, `--role <role>`, `--turns <range>`, `--last <n>` | Narrow an ID lookup by project, select a role, or select turns. Use `--turns 40..52` for an inclusive range. A range takes precedence over the last-N slice. |
| `--grep <regex>`, `--tool <name>`, `--include-system` | Supply a grep pattern, filter tools/files, or include normally hidden prompt and queued transport rows. |
| `--json`, `--budget-chars <n>`, `--result-chars <n>`, `--offset <n>` | Set the response format, character budget, slice item budget and first-turn character offset. Follow the returned turn and offset to continue a cut slice. |
| `--sidechains` | Reserved. The reader rejects this option. |
| `transcript-reach [--since <RFC3339>] [--json]` | Count local post-compaction transcript use. |
| `mirror sync` | Synchronize eligible project transcripts to the scrubbed, compressed mirror. |
| `mirror agents` | Mirror eligible local Codex and agy transcripts. |
| `mirror status` | Inspect mirror coverage and storage. |
| `mirror purge` | Preview how many compressed transcripts would be deleted and how much space they occupy. The mirror may hold the only copy of a session after its vendor deletes the original. `mirror purge --yes` deletes those transcripts and clears their state rows. |

### Dreams and evidence

| Command | Effect |
|---|---|
| `dream [--repo <repo>] [--dry-run]` | Check conclusions against code. The dry run skips verdict insertion but can append prerequisite span evidence. |
| `dream --report [--out <path>] [--no-open]` | Render the journal to HTML. |
| `dream --mark <mark>` | Label the live status marker with the trigger, such as `compact`. Skip this cycle if another is in flight. |
| `dream backfill [--project <name>] [--budget-calls <n>] [--dry-run] [--report] [--stage <n>] [--funnel]` | Mine and rank historical candidates. The default adjudication budget is 150 model calls. Dry run stops before adjudication. |
| `dream drain [--n <n>]` | Compose up to `n` dreams from the ranked queue. The default is 3. |
| `dreams [--project <name>] [--json] [--no-llm] [--as-of <date>]` | Report this week's findings. Use `--no-llm` for deterministic findings only. |
| `journal serve [--port <port>] [--open]` | Serve the local journal on loopback. |
| `lessons --project <name> [--since <date>] [--min-sessions <n>] [--json]` | Find repeated corrections and their source receipts. |
| `ratify <conversation-id>...` | Request extraction for the selected conversations. |
| `generate-story --transcript <file> --cwd <folder> [--from-compaction] [--rewrite]` | Generate a session story from the supplied transcript. |
| `symbol change --repo <root> --file <path> --oid <commit> [--symbol <name>] [--from <commit>]` | Check which commit authored a change. Alternatively, `symbol change --batch` reads JSON questions from stdin. |
| `symbol span --repo <root> --file <path> [--at <rev>]` or `symbol span --repo <root> --file <path> --stdin` | Read symbol spans from the working tree, a commit or standard input. |

### companion bridge

Prefix each entry in this section with `csr-engine companion bridge`. For example, `csr-engine companion bridge feed --since 30 --limit 10` shows up to ten room events from the last thirty minutes.

| Room command | Effect |
|---|---|
| `on`, `off` | Change the Bridge setting. |
| `status [--cwd <path>] [--json]` | Inspect consent, room, peers and item counts. |
| `feed [--cwd <path>] [--since <minutes>] [--limit <n>] [--json]` | Read the newest room activity, folded edits and ask/answer statistics. The default row limit is 30. `--json` returns the feed rows as an array. |
| `team [--cwd <path>] [--session <id>] [--json]` | Read the roster. Mark the supplied session as the viewer. |
| `brief [--session <provider:session>] [--json]` | Read a room brief without enrolling or marking it delivered. |
| `room list [--json]`, `room add <folder>`, `room remove <folder>` | List named folders and room IDs first. Adding registers a folder outside Git. Removing it deletes its room registration and leaves its files in place. |
| `join --provider <provider> --session <id> [--cwd <path>] [--pid <pid>] [--stream-json <path>]` | Enroll a Claude, Codex or agy session. Use an absolute stream-log path for an unmanaged agy run. |
| `team`, then `leave --session <id>` | Check the session ID in the roster first. Leaving ends enrollment and clears pending deliveries for that session. |
| `config check [--repo <path>]` | Validate effective Bridge settings and print their source lines. |
| `lead elect [--stats] [--json]`, then `lead take [--force]` | Inspect the candidates with `lead elect` and the current lead with `team`. Taking the lead transfers worker routing to your session. Use `--force` to override an active lead only on the owner’s explicit instruction. |
| `lead say <text>`, `lead wake` | Send an ask to the lead. The headless lead-seat wake entry is disabled. |

| Message command | Effect |
|---|---|
| `publish --kind <kind> --summary <text> [--data <json>] [--to <target>] [--wake]` | Publish from the enrolled caller. An explicitly requested wake targets a verified idle, unfocused pane with a pull-by-ID prompt. |
| `publish` attachment options | Supply `--body <text>` or `--body-file <file>`. `--body-kind <kind>` accepts `diff`, `file`, `transcript` or `tool_output`. Use `--caused-by <id>`, `--event-key <key>` and `--ttl-secs <n>` for threading, retry identity and expiry. |
| `pull [--kinds <list>] [--limit <n>] [--since-seq <seq>] [--since <seconds>] [--before <seconds>] [--thread <id>]` | Read the caller's room items. Here `--since` is an inclusive Unix timestamp and `--before` is exclusive. Kinds are comma-separated. |
| `read <id> [--offset <bytes>]`, `ack <id>...` | Read an item and its body page, or acknowledge items for the caller. |
| `ask <slug> <file>`, `note <slug> <file>` | Send a worker question and await the numbered answer, or post an outbox note from a file. |
| `hook <provider> <event>`, `tail [--codex-home <path>]` | Process a vendor lifecycle event or perform an incremental Codex rollout tail pass. |

| Worker or builder command | Effect |
|---|---|
| `run <lane> --brief <file>` | Start with `--worktree <path>` or `--new-worktree <branch> --from <sha>`. For an API lane, `--dry` sizes the first prompt without starting work. Dry mode accepts an existing worktree and conflicts with `--new-worktree`, `--from`, `--budget`, `--lead` and `--label`. Additional options are `--label <text>`, `--budget <points>` and `--lead <provider:session>`. |
| `resume <run> [--message <file>]` or `resume <run> --text <text>` | Continue the captured conversation with a file or an inline follow-up. |
| `ps [--json]`, `watch <run> [--until <event>]` | List runs or wait for `exit` (default), `note` or `ready`. |
| `ps`, then `stop <run>` or `steer <run> <file>` | Check the run ID and state with `ps`. Stopping interrupts the worker’s current execution after checking its process identity. Steering appends a lead decision. |
| `answer <run> <number> <file>`, `grant <run> <grant>` | Answer a question or grant a checked run-local permission and resume. |
| `gate <name>...` | Evaluate named gates. |
| `build -- <command>...` | Run the build command in the configured builder slot. |
| `commit --message <file> <file>...` | Commit selected paths through the builder's pre-commit hook. |
| `release` | Build the worker's clean tip and record the artifact and SHA-256. |
| `verify [--tip <sha>]` | Verify an exact commit in a fresh Studio worktree. |
| `recipe <name> --dry-run [--tip <sha>] [--label <text>]` | Preview the owner-defined recipe, including the installation target, backup and restart. Omit `--dry-run` to apply it and replace the target executable. |
| `evidence <run> <name> -- <command>...` | Export supported read-only evidence into the run. |

### companion api

`companion api setup` configures an Anthropic API worker lane. Use `--credit <usd>` with optional `--since <YYYY-MM-DD>` to record credit. The date defaults to today. Use `--key-from-env-file <path>` to read a key, optionally choosing `--var <name>` (default `ANTHROPIC_API_KEY`). With that file, `--no-keychain` records its path and variable instead of saving the key to Keychain.

`companion api setup --console [--org <uuid-or-name>]` sets up Console wallet polling with an organization and a Billing-role member’s session cookie. Setup saves the cookie in Keychain. Console setup is separate from the credit and API-key options.

### companion reader

`companion reader` and `companion reader status` report the reader. `companion reader host` selects the Claude Code host. `companion reader neon` selects a Gemini reader through agy and can send session material to Google.

| Other companion command | Inputs |
|---|---|
| `companion pane` | Choose one mode: `--watch`, `--frame`, `--json`, `--png <path>`, `--note <path>`, `--brief`, `--story-news`, `--lost`, `--keep <value>`, `--coach`, `--compact-plan` or `--compact-usual`. Options include `--repo <path>`, `--limit <n>`, `--sid <id>`, `--agent <pane>`, `--touch <text>` and `--ctx <n>`. Use `--cards` with `--json`. |
| `companion lease <step> --folder <path> --session <id> --root <value> --rank <n> --now <time> [--busy]` | Perform a lease step: `take`, `renew` or `release`. |
| `companion private write <path> [--redact]` | Inspect the target or choose a new path first. This replaces the file contents with standard input. Use `--redact-json` instead for JSON. |
| `companion private tighten` | Tighten permissions on companion storage. |
| `companion serve --sock <path> --relay <value>` | Serve the companion relay over a Unix socket. |
| `companion plugin emit <directory> [--sock-dir <path>] [--engine <path>]` | Write the plugin files for a selected engine and socket directory. |
| `companion plugin install` | Install the engine's local companion marketplace plugin. |

### Retrieval benchmarks and maintenance

| Command | Purpose and optional inputs |
|---|---|
| `bench --format <format> --data <path>` | Run `agentmemory` or `longmemeval` on supplied data. Options: `--queries <path>`, `--k <n>`, `--mode <vector/fts/hybrid>`, `--out <dir>`, `--drop-abstention=false`, `--limit <n>` and `--stratify <n>`. |
| `bench --probe` | Run the known-answer scorecard. Options: `--probes <path>`, `--audit <path>`, `--probe-out <path>` and `--dump <path>`. |
| `reaction-shadow <action> [--fixture <path>] [--max <n>]` | Inspect `status`, score one pass with `run`, or check a fixture with `parity`. |
| `audit-rerank-labels [--per-class <n>] [--near-misses <n>] [--json]` | Inspect a stratified sample of persisted labels. |
| `rebuild-index` | Rebuild the HNSW index from SQLite in the foreground. |
| `backfill-stories [--dry-run]`, `backfill-coedit [--dry-run]` | Reconstruct historical stories or the co-edit ledger. |
| `backfill-codex-timestamps` | Repair affected rollout chunk timestamps. |
| `backfill-codex-harness-strip` | Mark affected rollouts for a later reimport. |
| `backfill intent [--since <date>] [--project <name>] [--dry-run] [--ledger <path>]` | Extract historical intent events. |
| `backfill scrub --dry-run [--conversation <id>] [--agent-transcripts] [--include-active] [--force]` | Preview which indexed chunks a reparse would change. `--force` bypasses the database-holder check for this preview. The engine refuses to apply the scrub, so it deletes no chunks. |
| `identifiers backfill [--db <path>]`, `identifiers coverage [--db <path>]` | Populate exact-identifier postings or inspect their coverage. |
| `provenance backfill-artifacts [--db <path>]` | Populate artifact provenance. |
| `provenance backfill [--db <path>] [--dry-run] [--batch <n>] [--retry-unknown]` | Populate structural spans or revisit unknowns. |
| `codegraph backfill [--dry-run]`, `codegraph drain` | Backfill graph evidence or drain the pending graph queue. |
| `codegraph backfill-repo-root [--dry-run]`, `codegraph backfill-attribution [--dry-run]` | Backfill repository roots or symbol attribution. |
| `codegraph stamp-spans [--dry-run] [--at <rev>] [--repo <path>]` | Stamp source spans at a revision. |

### Embeddings, episodes and vector generations

Before activating or regenerating an index, list the files in `index-v3/` beside the selected database and check the generation numbers. Activation and regeneration have no dry-run mode.

| Command | Other options and effect |
|---|---|
| `embed sample --model <model> --dims <n> --in <path> --out <prefix>` | Inspect existing files with that prefix first, or use an unused prefix for a trial. `--force` replaces a finished run’s metadata, ID list and selected vector files. Other options are `--limit <n>`, `--batch <n>`, `--threads <n>`, `--max-tokens <n>` and `--model-root <path>`. |
| `embed compare --a <path> --b <path> --ids-a <path> --ids-b <path> --dims <n> --out <path>` | Compare vector files by matching chunk IDs. |
| `embed query-bench --model <model> --queries <path> --out <path>` | Measure query embedding. Options: `--dims <n>`, `--threads <n>`, `--max-tokens <n>` and `--model-root <path>`. |
| `episodes build --mirror-root <path> [--since-days <n>] [--stats-out <path>]` | Build episodes and session cards from mirrored transcripts. |
| `episodes export --out <path> [--since-days <n>]`, `episodes truth --probes <path> --out <path>` | Export episode records or probe session truth. |
| `assertions build --decisions <path> [--out <path>]`, `assertions list [--source <name>] [--limit <n>]` | Build retired-claim evidence or inspect recorded assertions. |
| `vindex export --out <dir>` | Export chunk vectors from the database. |
| `vindex truth --vec <dir> --out <dir> [--queries <n>] [--seed <n>] [--k <n>] [--threads <n>]` | Build exact-neighbor reference results. |
| `vindex build --vec <dir> --out <dir> [--generation <n>] [--threads <n>]` | Build a generation from exported vectors. |
| `vindex regen [--threads <n>]` | Build and verify a new chunk generation, then make it active. Pruning keeps the new generation and its most recent predecessor and removes the other chunk-generation files. |
| `vindex activate --gen-dir <dir> [--generation <n>]` | Compare the source and destination generation numbers first. Activation replaces same-named chunk index, ID and manifest files, verifies them and switches serving to that generation. |
| `vindex episodes-activate --vec-prefix <path> --generation <n> [--threads <n>]` | Choose an unused generation number to preserve earlier episode files. This builds the episode index, IDs and manifest, verifies them and switches the active episode generation. |
| `vindex recall --truth <dir> --vec <dir> --side <side> --out <path> [--k <n>]` | Measure against exact neighbors. Sides are `gen` and `hnsw`. |
| `vindex load-bench --out <path> [--runs <n>]` | Measure index loading. |
| `vindex serve-rss --server-bin <path> --probes <path> --audit <path> --out <path> [--audit-limit <n>] [--env <value>]` | Measure resident memory for the supplied serving binary. |

## Choose a root flag

| Root option | Effect |
|---|---|
| `--db-path <path>`, `--projects-dir <path>` | Global options for the SQLite corpus and Claude projects directory. |
| `--import [--limit <n>]` | Import conversations, optionally limiting the count. |
| `--serve`, `--watch` | Start the MCP server or watch for new transcripts. |
| `--enrich`, `--backfill-saga` | Backfill heuristic enrichment or chunk sequence and sidechain metadata. |
| `--bench` | Run the built-in engine benchmarks. For dataset benchmarks, use the `bench` subcommand. |
| `-h`, `--help`, `-V`, `--version` | Show root help or version. |

## Set variables for the calling process

Set variables in the process that reads them. `CSR_NARRATIVE_MODEL` selects a narrative model. `CSR_NO_AI_NARRATIVES=1` disables CLI narrative paths that honor it. The Batch API narrator is controlled separately by `daemon --no-ai`. `CSR_NO_CODEMAP=1` disables the code map.

## Locate engine data

| Default location | Contents |
|---|---|
| `$HOME/.claude-self-reflect/csr-engine.db` | SQLite corpus. Committed changes can also reside in its write-ahead log. |
| `$HOME/.claude-self-reflect/index-v3/` | HNSW cache and USearch generation files. With an active generation, chunk queries use its verified files. HNSW still serves reflections and fallback. |
| `$HOME/.claude-self-reflect/hook-timing.log` | Hook timings. |
| `$HOME/.local/bin/csr-engine` | Default executable installed by the shell installer. |
| `$HOME/.claude/projects/` | Claude source transcripts. |

## Where to go next

- [Configure a command](#/docs/configuration) to find its environment variables and configuration files.

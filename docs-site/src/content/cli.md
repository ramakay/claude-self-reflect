# Command line

Find the command for a job, then check its arguments with `--help`.

## Find a command

Run `csr-engine <command> --help` for a command's arguments. The tables omit the `csr-engine` prefix. Angle brackets name required values. Square brackets enclose optional arguments. Before a command that writes files, use a new path or an empty folder.

Transcript, mirror and Bridge commands serve Claude Code, Codex and agy. `companion plugin` is for Claude Code.

## Set up, check and remove

### Default (no args)

`csr-engine` starts the MCP server on standard input and output. Use `--serve` to request the server explicitly, including after an import.

### setup

`setup [--no-companion] [--anthropic-key <key>] [--codex-only] [--host-memory <codex|agy|off>...] [--what-if <agent> <on|off>] [--dreams-to-agent <on|off>]`

Plain `setup` imports conversations and checks MCP registration for Claude Code, Codex and agy. It registers detected hosts, installs local memory hooks and tries to install the Claude Code plugin. On macOS it also configures the launch agent unless daemon setup is disabled. `--no-companion` skips the plugin. `--anthropic-key` saves a key for API narrative enrichment.

Setup fetches missing search and import models for your settings and reports offline readiness. A failed model download is reported and setup continues. If MiniLM is unavailable, the foreground import and enrichment wait for a later run.

`setup --codex-only` checks or repairs the Codex MCP registration. It also applies the Codex compaction choice after successful registration.

`setup --host-memory codex agy` accepts one or both hosts. You cannot combine it with `--anthropic-key`, `--no-companion` or `--codex-only`. It installs three local memory hooks per host (`session-start-memory`, `prompt-submit-memory` / `pre-invocation-memory`, `post-tool-use-local`). It adds `stop-what-if` if what-if questions are on and the full Bridge Stop hook is absent. It leaves the database, Bridge consent, `.hook-trust` and MCP registrations alone. Review hooks in Codex with `/hooks` or start a new agy session.

`--dreams-to-agent on|off` sets only whether a new dream goes to your agent by itself, and exits ([what that means](#/docs/companion#dreams-that-go-to-your-agent)). A normal setup asks once.

`csr-engine setup --host-memory off` saves an opt-out for both Codex and agy. `csr-engine setup --what-if codex off` or `csr-engine setup --what-if agy off` turns off that host’s what-if reader. The full Bridge Stop hook stays.

### uninstall

| Command | Effect |
|---|---|
| `uninstall` or `uninstall --dry-run` | Preview removal of setup integrations. Keep the data directory. |
| `uninstall --purge --dry-run` | Preview removal of integrations and data while retaining the transcript mirror. |
| `uninstall --purge-mirror --dry-run` | Preview removal of integrations and data, including the transcript mirror. If the vendor has deleted the original, purging the mirror can erase the only remaining copy of that session. |
| `uninstall --yes` | After reviewing a preview above, replace `--dry-run` with `--yes` and keep the same purge flags. Plain `uninstall --yes` removes integrations and the installed binary while keeping data. `--purge` also removes the data directory except the mirror. `--purge-mirror` removes it all. |

The command accepts only the default database path. If removal cannot finish, it exits with a nonzero status and lists what remains. If the daemon still owns the data, follow the printed retry instruction after it stops.

### status

`status` and `status --json` print JSON. `--stale` checks for stale processes without gathering database statistics. `--deep` requests fresh integrity and provenance checks and is ignored in compact mode.

Full status includes `offline_ready` in JSON and prints `Offline ready: yes` when the needed models are verified on disk and the message index can answer with the current settings. Status gives the command to run when models or the index are missing.

For one line, run `csr-engine status --compact`. For the macOS menu bar, install SwiftBar and copy `scripts/csr-status.30s.sh` from the repository into its plugins folder. It runs `status --swiftbar`. If you use the npm package and already have a Claude Code status line wrapper, `claude-self-reflect statusline` adds the compact line to it, and `claude-self-reflect statusline --restore` undoes that.

### hook

`hook <name>` reads the host event. Event names include `session-start`, `session-briefing`, `session-end`, `precompact`, `post-compact`, `stop`, `post-tool-use` and `prompt-submit`. `hook install` previews hook configuration. `hook install --apply` writes it. `hook stop-work --session <session>` is the detached Stop worker. `subagent-stop` is a deprecated no-op.

## Search and build the index

Search through your agent's [MCP tools](#/docs/mcp-tools) or directly from the terminal.

| Command | Effect |
|---|---|
| `recall "<question>" [--all] [--limit <n>] [--json]` | Print matching messages, with their local date, agent, project and a command to open the message. The default limit is 5 and the maximum is 20. |
| `show <id> [--around <n>]` | Open the message by its recall ID. Add up to five messages on each side. The output names the live transcript or the saved copy it read. |

Recall uses the message index from the current project's family. Use `--all` to search every project. It needs the index and models on disk and never starts a download.

The daemon builds the message index, or an open session when no daemon runs. These commands build it by hand. A build downloads [the models it needs](#/docs/installation#what-the-first-run-downloads) first. The whole first run downloads at most 1,650 MB.

| Command | Effect |
|---|---|
| `vindex parts [--threads <n>]` | Build the message index to the end, at full speed. |
| `vindex parts --choose-model` | Print which embedding model this store would get and the share of its prompts that are not English. Builds and changes nothing. |
| `rebuild-index` | Rebuild the HNSW index from SQLite in the foreground. |

## Read past work

`transcript <session> <view>` reads a JSONL path or resolves a session ID. The reader can use the scrubbed mirror after the source is deleted. If only indexed chunks survive, it labels the reconstruction as partial. [`lessons`](#/docs/btw-these-too) finds corrections you repeated and prints them as candidate rules. It writes no rule.

The views are `receipt`, `stats`, `prompts`, `yourasks`, `tools`, `files`, `errors`, `slice` and `grep`.

| Options or command | Use |
|---|---|
| `--project <name>`, `--role <role>`, `--turns <range>`, `--last <n>` | Narrow an ID lookup by project, select a role, or select turns. Use `--turns 40..52` for an inclusive range. A range takes precedence over the last-N slice. |
| `--grep <regex>`, `--tool <name>`, `--include-system` | Supply a grep pattern, filter tools/files, or include normally hidden prompt and queued transport rows. |
| `--json`, `--budget-chars <n>`, `--result-chars <n>`, `--offset <n>` | Set the response format, character budget, slice item budget and first-turn character offset. Follow the returned turn and offset to continue a cut slice. |
| `--sidechains` | Reserved. The reader rejects this option. |
| `transcript-reach [--since <RFC3339>] [--json]` | Count local post-compaction transcript use. |
| `lessons --project <name> [--since <date>] [--min-sessions <n>] [--json]` | Find repeated corrections and their source receipts. |
| `mirror sync` | Synchronize eligible project transcripts to the scrubbed, compressed mirror. |
| `mirror agents` | Mirror eligible local Codex and agy transcripts. |
| `mirror status` | Inspect mirror coverage and storage. |
| `mirror purge` | Preview how many compressed transcripts would be deleted and how much space they occupy. The mirror may hold the only copy of a session after its vendor deletes the original. `mirror purge --yes` deletes those transcripts and clears their state rows. |

## Check decisions against your code

The daemon does this by itself. These commands run it by hand.

| Command | Effect |
|---|---|
| `dream [--repo <repo>] [--dry-run]` | Check conclusions against code. The dry run skips verdict insertion but can append prerequisite span evidence. |
| `dream --report [--out <path>] [--no-open]` | Render the journal to HTML. |
| `dreams [--project <name>] [--json] [--no-llm] [--as-of <date>]` | Report this week's findings. Use `--no-llm` for deterministic findings only. |
| `journal serve [--port <port>] [--open]` | Serve the local journal on loopback. |
| `symbol change --repo <root> --file <path> --oid <commit> [--symbol <name>] [--from <commit>]` | Check which commit authored a change. Alternatively, `symbol change --batch` reads JSON questions from stdin. |
| `symbol span --repo <root> --file <path> [--at <rev>]` or `symbol span --repo <root> --file <path> --stdin` | Read symbol spans from the working tree, a commit or standard input. |

## Work as a team

### companion bridge

Prefix each entry in this section with `csr-engine companion bridge`. For example, `csr-engine companion bridge feed --since 30 --limit 10` shows up to ten room events from the last thirty minutes.

| Room command | Effect |
|---|---|
| `on`, `off` | Change the Bridge setting. |
| `csr-engine companion bridge status [--cwd <path>] [--json]` | Inspect consent, room, peers and item counts. |
| `feed [--cwd <path>] [--since <minutes>] [--limit <n>] [--json]` | Read the newest room activity, folded edits and ask/answer statistics. The default row limit is 30. `--json` returns the feed rows as an array. |
| `team [--cwd <path>] [--session <id>] [--json]` | Read the roster. Mark the supplied session as the viewer. |
| `brief [--session <provider:session>] [--json]` | Read a room brief without enrolling or marking it delivered. |
| `room list [--json]`, `room add <folder>`, `room remove <folder>` | List named folders and room IDs first. Adding registers a folder outside Git. Removing it deletes its room registration and leaves its files in place. |
| `join --provider <provider> --session <id> [--cwd <path>] [--pid <pid>] [--stream-json <path>]` | Enroll a Claude, Codex or agy session. Use an absolute stream-log path for an unmanaged agy run. |
| `join ... --independent`, `join ... --participate` | Stay in the room and never take the lead, or restore lead eligibility. |
| `team`, then `leave --session <id>` | Check the session ID in the roster first. Leaving ends enrollment and clears pending deliveries for that session. |
| `config check [--repo <path>]` | Validate effective Bridge settings and print their source lines. |
| `lead elect [--stats] [--json]`, then `lead take [--force]` | Inspect the candidates with `lead elect` and the current lead with `team`. Taking the lead transfers worker routing to your session. Use `--force` to override an active lead only on the owner’s explicit instruction. |
| `lead say <text>`, `lead wake` | Send an ask to the lead. The headless lead-seat wake entry is disabled. |
| `wake [on\|off]` | Show or change automatic wakes for addressed asks and tasks. The setting defaults to on. |
| `codex-compact set <mode>` | Choose for every Codex session: `auto`, `ask` (default), `off`, or `same` to follow Claude Code's choice. [What each one does](#/docs/compaction#ask-auto-or-off). |
| `codex-compact status --thread <id>`, `now --thread <id>`, `cancel --thread <id>` | Show the state for one Codex session, compact it now when it is idle, or cancel an offer. |

| Message command | Effect |
|---|---|
| `publish --kind <kind> --summary <text> [--data <json>] [--to <target>] [--wake\|--no-wake]` | Publish from the enrolled caller. Addressed asks and tasks can wake idle peers by default. Request a wake with `--wake`, or skip it with `--no-wake`. |
| `publish` attachment options | Supply `--body <text>` or `--body-file <file>`. `--body-kind <kind>` accepts `diff`, `file`, `transcript` or `tool_output`. Use `--caused-by <id>`, `--event-key <key>` and `--ttl-secs <n>` for threading, retry identity and expiry. |
| `pull [--kinds <list>] [--limit <n>] [--since-seq <seq>] [--since <seconds>] [--before <seconds>] [--thread <id>]` | Read the caller's room items. Here `--since` is an inclusive Unix timestamp and `--before` is exclusive. Kinds are comma-separated. |
| `read <id> [--offset <bytes>]`, `ack <id>...` | Read an item and its body page, or acknowledge items for the caller. |
| `ask <slug> <file>`, `note <slug> <file>` | Send a worker question and await the numbered answer, or post an outbox note from a file. |
| `hook <provider> <event>`, `tail [--codex-home <path>]` | Process a vendor lifecycle event or perform an incremental Codex rollout tail pass. |

| Worker or builder command | Effect |
|---|---|
| `run [lane] --brief <file>` | Start with `--worktree <path>` or `--new-worktree <branch> --from <sha>`. Omitting `[lane]` ranks eligible plan lanes for the role and weekly allowance. Astra is only for design work that the owner approves. Use `--rework-of <run>` to count a linked rework round against the same task (capped at 2 rounds). For an API lane, `--dry` sizes the first prompt without starting work and conflicts with `--new-worktree`, `--from`, `--budget`, `--lead`, `--label` and `--rework-of`. Additional options are `--label <text>`, `--budget <points>` and `--lead <provider:session>`. |
| `resume <run> [--rework] [--message <file>]` or `resume <run> [--rework] --text <text>` | Continue the captured conversation with a file or an inline follow-up. Add `--rework` for a lead-requested rework round toward the 2-round task cap (omit for recovery and permission retries). |
| `ps [--json]`, `watch <run> [--until <event>]` | List runs or wait for `exit` (default), `note` or `ready`. |
| `ps`, then `stop <run>` or `steer <run> <file>` | Check the run ID and state with `ps`. Stopping interrupts the worker’s current execution after checking its process identity. Steering appends a lead decision. |
| `answer <run> <number> <file>`, `grant <run> <grant>` | Answer a question or grant a checked run-local permission and resume. |
| `approve-architecture --room <room> <digest>` | The account owner’s one-time consent for one complex architecture run with Astra. Copy the command from the refusal into your own terminal. It expires after 15 minutes. |
| `gate <name>...` | Evaluate named gates. |
| `build -- <command>...` | Run the build command in the configured builder slot. |
| `commit --message <file> <file>...` | Commit selected paths through the builder's pre-commit hook. |
| `release` | Build the worker's clean tip and record the artifact and SHA-256. |
| `verify [--tip <sha>]` | Verify an exact commit in a fresh worktree on the builder. |
| `recipe <name> --dry-run [--tip <sha>] [--label <text>]` | Preview the owner-defined recipe, including the installation target, backup and restart. Omit `--dry-run` to apply it and replace the target executable. |
| `evidence <run> <name> -- <command>...` | Export supported read-only evidence into the run. |

### companion goals

Shared goals for the repository. Prefix each entry with `csr-engine companion goals`. `--repo <path>` picks the repository (default: the current folder) and `--scope <scope>` narrows it.

| Command | Effect |
|---|---|
| `list`, `show <id>` | Read the goals. |
| `declare <title> [--private]` | Add a goal. |
| `convert <source> [--title <text>] [--share]` | Turn `bridge:<item>`, `practice:<tool>` or `dream:<id>` into a goal. `--share` needs `--title`. |
| `confirm <id> --revision <n> [--share]` | Confirm a goal. `--share` shares only the current wording with the room. |
| `reject <id> --revision <n>` | Reject a goal. |
| `correct <id> --revision <n> [--title] [--criterion] [--new-scope]` | Change its wording or scope. |
| `select-release <version>` | Select the release for this room and refresh its charter candidates. |

`CSR_GOAL_DELIVERY=0` stops goals from reaching your windows by themselves.

### companion api

`companion api setup` configures an Anthropic API worker lane. Use `--credit <usd>` with optional `--since <YYYY-MM-DD>` to record credit. The date defaults to today. Use `--key-from-env-file <path>` to read a key, optionally choosing `--var <name>` (default `ANTHROPIC_API_KEY`). With that file, `--no-keychain` records its path and variable instead of saving the key to Keychain.

`companion api setup --console [--org <uuid-or-name>]` sets up Console wallet polling with an organization and a Billing-role member’s session cookie. Setup saves the cookie in Keychain. Console setup is separate from the credit and API-key options.

## Use the Companion

| Command | Inputs |
|---|---|
| `companion pane` | Choose one mode: `--watch`, `--frame`, `--json`, `--png <path>`, `--note <path>`, `--brief`, `--story-news`, `--lost`, `--keep <value>`, `--coach`, `--compact-plan` or `--compact-usual`. Options include `--repo <path>`, `--limit <n>`, `--sid <id>`, `--agent <pane>`, `--touch <text>` and `--ctx <n>`. Use `--cards` with `--json`. |
| `companion plugin install` | Install the engine's local companion marketplace plugin. |

### companion reader

`companion reader` and `companion reader status` report the reader. `companion reader host` selects the Claude Code host. `companion reader neon` selects a Gemini reader through agy and can send scrubbed session material to Google ([how it reads](#/docs/how-the-companion-thinks)). `companion reader allow <lanes...>` authorizes fallback subscription reader lanes (`agy-claude`, `agy-gpt`, `codex-sol`, `host`) in preference order when Neon is selected, and `companion reader clear-failover` revokes all failover permissions.

## Run and watch the background service

### daemon

`daemon [--batch-size <count>] [--batch-time <minutes>] [--no-ai]` starts the background service. API narrative batches default to 10 conversations or 30 minutes. Use `--no-ai` to skip that API narrator. For measurements, `daemon --serve-only` starts just the warm prompt socket.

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

## Choose a root flag

| Root option | Effect |
|---|---|
| `--db-path <path>`, `--projects-dir <path>` | Global options for the SQLite corpus and Claude projects directory. |
| `--import [--limit <n>]` | Import conversations, optionally limiting the count. |
| `--serve`, `--watch` | Start the MCP server or watch for new transcripts. |
| `--enrich`, `--backfill-saga` | Backfill heuristic enrichment or chunk sequence and sidechain metadata. |
| `--bench` | Run the built-in engine benchmarks. For dataset benchmarks, use the `bench` subcommand. |
| `-h`, `--help`, `-V`, `--version` | Show root help or version. |

## Locate engine data

| Default location | Contents |
|---|---|
| `$HOME/.claude-self-reflect/csr-engine.db` | SQLite corpus. Committed changes can also reside in its write-ahead log. |
| `$HOME/.claude-self-reflect/index-v3/` | HNSW cache and USearch generation files. With an active generation, chunk queries use its verified files. HNSW still serves reflections and fallback. |
| `$HOME/.claude-self-reflect/hook-timing.log` | Hook timings. |
| `$HOME/.local/bin/csr-engine` | Default executable installed by the shell installer. |
| `$HOME/.claude/projects/` | Claude source transcripts. |

## Commands for maintainers

Most people never need these. Run `--help` for their options. Before you change an index, check the generation numbers in `index-v3/` beside the database.

| Command | Purpose and warnings |
|---|---|
| `eval`, `eval --full`, `eval --continuity`, `eval --continuity-live`, `eval --provenance`, `eval --codegraph [--live]` | Quality checks: six quick ones, or a full suite of 25. `--refresh-recall-sample` draws a new sample. |
| `bench --format <agentmemory/longmemeval> --data <path>`, `bench --probe` | Retrieval benchmarks. |
| `reaction-shadow <status/run/parity>`, `audit-rerank-labels` | Inspect ranking signals. |
| `vindex export`, `truth`, `build`, `recall`, `load-bench`, `serve-rss`, `parts-trace` | Build and measure vector generations. |
| `vindex regen` | Build, verify and activate a new chunk generation. It removes all but the new and the previous generation, then builds the message index. No dry run. |
| `vindex activate --gen-dir <dir>` | Replace the serving chunk index files and switch to them. No dry run. |
| `vindex episodes-activate --vec-prefix <path> --generation <n>` | Build and activate an episode generation. An unused number keeps the earlier files. |
| `embed sample`, `embed compare`, `embed query-bench` | Trial embedding models. `embed sample --force` replaces a finished run's files. |
| `episodes build`, `episodes export`, `episodes truth`, `assertions build`, `assertions list` | Build and inspect episode and retired-claim records. |
| `backfill-stories`, `backfill-coedit`, `backfill intent` | Rebuild historical records. Each takes `--dry-run`. |
| `backfill-codex-timestamps`, `backfill-codex-harness-strip` | Repair imported Codex rows. |
| `backfill scrub --dry-run` | Preview what a reparse would change. The engine refuses to apply it, so it deletes nothing. |
| `backfill secrets [--dry-run]` | Resume cleaning secrets from text in the main database. With `--dry-run`, print counts by table and kind without writing. `CSR_NO_SECRET_SCRUB=1` disables the pass. The `secret_sweep` status field reports completion and the number of changed texts. |
| `backfill skill-rows [--apply/--restore]` | Count, mark or restore older skill text rows. Close the daemon and other database clients first. Without a flag nothing changes. |
| `identifiers backfill`, `identifiers coverage`, `provenance backfill-artifacts`, `provenance backfill`, `codegraph backfill`, `codegraph drain`, `codegraph backfill-repo-root`, `codegraph backfill-attribution`, `codegraph stamp-spans` | Fill or inspect derived evidence. |
| `quality <file>` | Analyze a source file with AST patterns. |
| `ratify <conversation-id>...`, `generate-story`, `dream --mark <mark>`, `dream backfill`, `dream drain` | Run single enrichment and dream steps. `dream backfill` spends model calls (default 150). |
| `companion lease`, `companion private write`, `companion private tighten`, `companion serve`, `companion plugin emit` | Internal plumbing. `private write` replaces the file with standard input. |

## Where to go next

- [Configure a command](#/docs/configuration) to find its environment variables and configuration files.

---
title: Changelog
---

Release notes for 10.1.2 through 10.1.5. Older releases are in the [full CHANGELOG.md on GitHub](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md).

## [10.1.5] - 2026-12-09

Your coding agents can read the room feed and explicitly wake a verified idle, unfocused Claude Code, Codex CLI or agy pane in herdr. The transcript mirror omits recognized images from new writes. Recall changes focus on speed and availability. The recall ranker stays the same, with no claimed change in recall quality. Upgrading from 10.1.4 requires no corpus migration. The Bridge creates a table for Codex pane bindings automatically.

### Bridge

- **Read the room in one command.** `csr-engine companion bridge feed` shows decisions, asks, answers, blockers and run changes newest first, folds file edits by session and reports how long answers took. Direct replies settle only their linked ask, numbered replies from other sessions settle their question in the same run, and thread replies still count when the parent falls outside the feed window. Use `--since` to select recent minutes, `--limit` to cap rows or `--json` for scripts. The room brief hides completed and stale tasks, and hand-off offers show quota as the percentage left.
- **Wake an idle pane for an addressed note.** Request a wake with `wake: true` to send a pull-by-ID prompt to a verified, unfocused herdr pane. Codex can use a binding recorded during its turn. Set `CSR_NO_CODEX_PANE_BINDING=1` in the hook and waking processes to disable that path. For agy, herdr’s Antigravity integration must report the session ID.
- **Approve Bridge messaging tools during setup.** Setup and `companion bridge on` can preapprove `csr_bridge_pull`, `csr_bridge_publish` and `csr_bridge_ack` for Codex and agy. Codex keeps custom approval policies, and agy keeps existing ask and deny rules.
- **Keep a lead eligible while its run is alive.** Working in another pane no longer disqualifies the current lead solely for being unattended while a run it launched in the room is still live. Quota can still trigger a hand-off. Set `CSR_NO_FACTORY_LEAD_HOLD=1` to restore the previous behavior.
- **Start a budgeted lane after an idle period.** When a fresh weekly reading is unavailable, a lane can use an older reading from the current quota window if its own usage check confirms the same meter. After restarting the daemon on 10.1.5, enable the idle Codex baseline by setting `group = "Codex"` on the lane’s pre-launch command gate in `bridge.toml` (for example, `[gates.codex-quota]`).
- **Receive missed guard checks.** If an agy guard observation arrives while the run state is locked, the Bridge saves the reason and replays it so the lead can see the blocker.

### Companion

- **See which session a reading belongs to.** The work-status sheet identifies Codex and agy sessions and labels costs it cannot measure. Usage puts the viewer’s measured vendor first in its calm headline, and prompt actions name the target vendor.
- **Click the pane you can see.** During an input-triggered redraw, the pane discards pending clicks that would act on the next frame before it is visible. While a new item animates into view, a click acts on the row under the pointer. The Bridge turn list also avoids a repeated lookup when drawing busy rooms.
- **Keep your place.** An open popup or sheet stays open if its row disappears or the room briefly shows no data. A popup keeps showing the item you opened, even when another row has the same label.
- **New-session help.** A fresh Codex or agy session keeps its new-session help when a peer already has turns.

### Transcript mirror

- **Omit images from new mirror writes.** The mirror replaces recognized, complete base64 PNG, JPEG, GIF and WebP payloads with a marker before scrubbing secrets. The marker records the format, encoded length and a digest prefix. Set `CSR_MIRROR_KEEP_IMAGES=1` to keep image payloads or `CSR_NO_MIRROR=1` to turn off mirroring. Images already in an older mirror stay there. This release has no command to strip them.
- **Preserve the remaining transcript copy.** If the source is unavailable, recovery preserves the compressed mirror when its length disagrees with the saved record. Project transcripts also skip the directories reserved for Codex and agy snapshots.

### Recall

- **Check automatic recall coverage.** `csr-engine status` reports how many prompts received an answer, used the fallback, were undecided or timed out over the past week. It labels partial or unknown coverage. Scripts can read the same line in `recall_7d`.
- **Spend less time matching common words.** On large corpora, recall can narrow its keyword search to more selective terms. It retries with all terms if the narrower search returns too few rows. Set `CSR_KEYWORD_ALL_TERMS=1` to use the full query throughout.
- **Keep the serving index warm during activity.** On Unix, recent client contact, including a session start, lets the daemon warm the index files it is serving. Set `CSR_INDEX_KEEPWARM_SECS` to change the activity window in seconds or `CSR_NO_INDEX_KEEPWARM=1` to disable warming.

### CI, release workflow and tests

- **Run release checks in parallel.** CI shares a locked test archive across shards on each Linux architecture and still runs the threaded library suite. Tests for watcher events, daemon readiness and Bridge process age now tolerate scheduling delays.
- **Build from a clean release tip.** `companion bridge release` excludes its own top-level `.csr` and `.agents` directories from the clean-tree check. The builder verifies the requested commit and checks its worktree before the locked build.

## [10.1.4] - 2026-12-06

Lead leases and elections for the Bridge, first-call enrollment for Codex app-server threads, a multi-vendor Usage headline, dreamer-given session names, and reliability fixes for the Bridge card and release workflow. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code; restart open Codex and agy sessions so they pick up the new engine.

### Bridge

- **Bridge database integrity.** Bridge opens preserve SQLite's process locks, repeated I/O errors block writes, and the daemon keeps 24 verified snapshots for startup recovery while preserving damaged files.
- **First-call enrollment for Codex app-server threads.** ChatGPT desktop Work threads and other Codex app-server threads now enroll in the Bridge room on their first MCP call instead of failing with `"Session is not bound"`. Identity is verified from the live Codex process ancestry and request metadata (`_meta`), and the room is resolved from the unarchived root thread's working directory in Codex's local state database. Subagent metadata, non-agent callers, active threads owned by another app-server process, and sessions that ran `bridge leave` stay rejected; a thread whose prior app-server died and was reaped can re-enroll on a new live app-server.
- **Headless lead lease policy.** The lease policy defines vendor-specific prompt-cache windows. Production headless lead seats are disabled in 10.1.5, so the policy cannot keep a headless worker in the lead between turns.
- **Model gate on a 5-rung ladder.** Only lead-class models (rung 4 or 5: Claude Opus at high effort, Fable, OpenAI Astra at high or xhigh effort, Gemini Neon at high effort, and Orchestrator) may hold the lead. Worker-class models (Haiku, Sonnet, Sol, Luna, Mini, Hydrogen, Carbon, Argon, Flash), lower effort where readable, and unknown models are refused even with `--force`. The ladder and weights can be configured in `~/.claude-self-reflect/csr-companion/bridge-lead.toml` and checked with `csr-engine companion bridge config check`.
- **Lead elections, term fencing and inspection.** Every lead transfer increments the room's `term`, checks `CSR_LEAD_TERM` to refuse stale lead turns, and logs the reason and candidate scores in `bridge_lead_terms`. Elections rank eligible candidates by weekly quota headroom (40), capability rung (30), warm cache (10), holding open work (8), owner window (6), context headroom (4), and load (2), plus a +10 incumbent bonus (provider preference breaks near-ties by default). `csr-engine companion bridge lead elect` prints the live candidate ranking without changing state, and `csr-engine companion bridge lead elect --stats` prints per-term outcome metrics. `defaults.auto_handoff` stays `false` in the shipped `bridge.toml` template: when `false`, the monitor posts one addressed notice to the top-ranked candidate without moving the lead; automatic hand-off runs only when `defaults.auto_handoff = true`.
- **Headless lead seats stay off.** The seat code ships disabled at every entry point: no seat is launched, renewed, taken or elected. A lane configured with `job = "lead"` in `bridge.toml` (valid in 10.1.3) is accepted and runs as an ordinary worker; `csr-engine companion bridge config check` warns once.
- **Inline `bridge resume --text` and per-lane `loop_guard`.** `csr-engine companion bridge resume <run> --text "<text>"` sends an inline follow-up without a file, and `--message` gives a clearer hint when passed inline text instead of a path. Individual lanes in `bridge.toml` can set `[lanes.<name>.loop_guard]` (`output_tokens`, `input_tokens`, `repeated_lines`) to override `[safety] loop_guard`.
- **Managed run quota deltas.** Managed worker runs snapshot their own vendor meter gates before and after the run (polling up to 10 minutes for a post-run sample) and report the quota change in `bridge ps`, `bridge ps --json` (`gate_delta`, also present as `[]` on subagent rows alongside `seat: false`), `bridge watch`, and the supervisor log. Missing post-run readings report unknown rather than 0, and overlapping runs on the same meter are marked shared.
- **Codex fallback names and roster addresses.** Because Codex session IDs are UUIDv7 and share a clock prefix, Codex fallback names now use the last 4 characters instead of the first 4 so sessions no longer collide as `codex-01a2`. The Team sheet's copied roster now starts with a header row and gives every row a reach-with address (Claude Code's `SendMessage` name, or the bridge session ID for Codex and `agy`; worker runs without a session ID yet say so).
- **Workers land in their parent's room.** A headless Codex (`codex exec`) or `agy` worker launched from an enrolled session joins that session's room even when its working folder is outside any repo, and follows a later move into a repo. A removed named room is not reused, a shared Codex app-server root thread does not inherit, and paths with trailing spaces are kept as given.
- **Hand-off delivery.** A lead hand-off notice is claimed under the room lock before it is printed, so it is shown at most once, including mid-turn through `PostToolUse`. A lead in a long tool call keeps the lead (pane, team, take and the monitor agree it is active); a lead whose process died can be taken at once. `bridge ps` shows the run's launcher under `lead=`.
- **Session names in notices.** Lead-move notices and the brief name sessions by pane name and short ID instead of the bare vendor, screen private titles, and build the brief from cached titles without walking transcripts. `csr_bridge_pull` replies stay valid JSON within the size cap after redaction.
- **Read-only commands under a write-denied sandbox.** `bridge status`, `ps`, `team`, `lead elect` and the brief open `bridge.db` read-only (or from a private consistent snapshot) when it cannot be written, instead of failing.
- **Dated room brief timestamps.** In the room brief, the lead's "last active" time and the owner's "last prompt" time now include the date (for example `Mon 11-30 19:58 -08:00`) when the timestamp is from a prior day; same-day times stay bare.
- **Size an API run before it spends.** `bridge run <api-lane> --brief FILE --dry` counts the first prompt for free, prices the first turn from a dated price table and shows the cap; `api setup` records the account's rate limits with one 1-token call.
- **Claude models are counted wherever they are billed.** `bridge status`, the room brief, the lead hand-off and blocker text and the Usage head's direction line now read one view, `Claude models: plan 16% · agy 82% · API $200`; when the plan is low they name agy or an API lane before another vendor. A worker on an API lane is held to the credit gate, not the plan meter, and its run delta reads the credit.
- **Console balance.** `csr-engine companion api setup --console` pins your Console organization and keeps a Console `sessionKey` (use a Billing-role member) in the Keychain; the daemon reads the real prepaid wallet at most every 10 minutes. When a reading exists, the Usage card's API block shows that wallet as the amount left and labels it "Console balance"; otherwise it falls back to the cost API or the ledger.
- **API lanes on the Bridge.** A Claude lane with `billing = "api"` runs `claude --bare` on your Anthropic API key with a per-run `cap_usd`, a `kind = "credit"` gate, and one row per finished worker in the api-lanes ledger that the Usage card reads. `csr-engine companion api setup` checks and stores the key. A Claude plan lane is unchanged.

### Companion

- **Larger masthead name and workers by vendor.** The pane's top row draws the session name at 22.5 pt (17 pt on small rows, 12.5 pt in a short pane's one-line header). Its second row counts workers by vendor, `Claude 0 · Codex 1 · API 1 · agy 0`, then peers and asks, so a Claude session that runs no Claude worker reads `Claude 0`. A subagent counts under its own vendor only while it works, an interactive session counts as a peer, and API workers count from the API lanes' live files on this Mac (`API off` when no API source is set up). The row shows with the Bridge on or while any worker runs. The Home Bridge card and the text rows keep their words.
- **Usage card redesign.** The card reads: the headline (its pace lines are gone), an **API lanes** block on top (credit left of the recorded credit, `by ledger` or `by cost API`, a spent / running / left bar, today, 7 days, and when it runs out at this pace), the vendor columns with pace as a mark and a `runs out Tue` chip instead of sentence lines, Context, the Self-Reflect rings, a **Needs you** strip (at most 3 items, each with the action that clears it), and one `*` footnote for estimates. The API month, tier cap and auto-reload move to the block's detail (a tap). Every Usage headline now joins its two sentences with a full stop.
- **Usage card headline for all vendors and work direction.** The Usage card head now leads with a work-routing direction line (using the Bridge's 75%/90% headroom thresholds and weekly bucket, for example directing bulk work to `agy` when Gemini has headroom while keeping Claude and Codex for lead and review) followed by one severity-colored forecast line per read vendor (`Claude`, `Codex`, `agy Gemini`, `agy Claude/GPT`) instead of naming only the soonest window to run out. Unread or stale vendors stay omitted.
- **Dreamer-given masthead session names.** Sessions without a `/rename`, registry name, or transcript title now receive a short display-only name (2 to 4 words, sanitized and capped at 48 characters) from the existing dreamer look (no extra model call), shown in the pane masthead and Team sheet. Explicit renames and titles still win, and the display name is never an address: the Team sheet keeps each session's real address (including Claude's handle/name) and copied TSV addresses are unchanged.
- **Held work names.** A dreamer-given work name changes only after two looks agree on it. The masthead shows the held name with the session's address (for example `csr-engine-50`) as quiet text after it when it fits.
- **Where the work stands.** Tap the masthead name or press `N` to open a sheet: the work name with its address and age; Done, Now, Next and Blocked lines; this session's CSR cost and value in input-price tokens, with unknown costs marked as unknown; and this session's share of Claude's week. `T` opens the Team sheet and `c` copies each row with its source.
- **API lane on Home and worker counts on the Bridge headers.** When an API source is set up and the card has room, the Home meters add an API row (credit left and today's spend). The Home Bridge card and the Bridge page headers count Claude, Codex, API and agy workers instead of a single agent count.
- **Silent faults in Needs you.** Repeated daemon errors (for example Bridge disk I/O errors) and stale or missing usage readings now appear first in the Usage card's Needs you strip, checked once a minute.
- **Subagents on the Bridge map.** Subagents now draw as branch rows under their parent on the Bridge node map, folding and then hiding before they can push a turn off the first page; stale unfinished subagents are marked done.
- **Bridge card keeps just-stopped runs.** Fixed a race where post-exit `state.json` rewrites (`gate_delta::settle`) moved the file's mtime past the pane's frame clock and caused the Bridge card to drop a worker right after a loop, ceiling, or manual stop. The card now prefers the run's recorded `window.ended_at` and clamps mid-frame stop timestamps to the frame clock.
- **Bridge page routing card and dead-run states.** Grouped the Bridge page's load-balancer, route, hand-off, week-left, run, and unattached context-window lines into one compact card aligned with the node cards while keeping first-screen turn counts intact. Runs whose process is no longer live now clear `"working"` and display `"lost · last seen <age> ago"` or `"<state> · ended <age> ago"`.

## [10.1.3] - 2026-11-30

The Bridge: Claude Code, Codex and Antigravity (`agy`) can pass short notes to each other through one local store. It is on by default: setup says what it shares, lists the disclosed agents’ integration destinations, and tells you how to turn it off (`csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1`). An answer you gave before is kept, so an upgrade never turns on a Bridge you turned off. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code. With the Bridge on, also accept the CSR hook once in an interactive `codex`, and restart open agy sessions.

### Known limits

- **Dreams need Claude Code.** The dreamer runs inside the Claude Code plugin. A machine with only Codex or only agy gets the Bridge but no dreams in 10.1.3.

### Bridge (on by default)

- **Notes between agents.** Each Claude Code, Codex and agy session in a git repository can publish typed notes: decision, changed file, blocker, task, waiting on, context state, ask and answer. Sessions in one repository share a room; linked worktrees are in the same room. The notes go into one local database, `~/.claude-self-reflect/csr-companion/bridge.db`, apart from the corpus.
- **Delivery.** In 10.1.3 ordinary notes waited for an active session. In 10.1.5 explicit addressed wake can send a pointer to a verified idle pane.
- **MCP tools.** With the Bridge on, the MCP server lists five more tools: `csr_bridge_publish`, `csr_bridge_pull`, `csr_bridge_ack`, `csr_bridge_mute` and `csr_bridge_take_lead`. The caller's identity comes from the agent's process and its start time, never from a tool argument. With the Bridge off, the server lists the same 16 tools as before.
- **What crosses.** Note summaries, and bodies up to 64 KiB: edit diffs, the contents of a file an agent wrote, tool output, and any body an agent attaches. Changed-file notes carry the diff (or, for a Claude Code `Write`, the contents) without anyone asking. An excerpt of each agent turn is kept in the store for the Bridge page. A note that reaches an agent is read by that agent's model. Recognized credentials are replaced with `[secret redacted: <kind>]` before a note is stored; a note that still holds a credential is rejected, and with `CSR_NO_SECRET_SCRUB=1` set every note is rejected. Text in `<private>` tags is removed, an unclosed tag to the end. CSR's own output is removed, and each note carries the `[[CSR:BRIDGE]]` mark so it is never published again as new work.
- **How long notes are kept.** Decisions, tasks, asks, answers, blockers, waiting-on notes and turn excerpts have no expiry unless the publisher set one; retention rules here apply to active rows. Backups can retain earlier copies. Changed-file notes stay 7 days, context state 1 day. `csr-engine uninstall --dry-run --purge` previews removal of the database, including saved Bridge notes. The mirror is retained.
- **Setup.** On a first run the installer and `csr-engine setup` show what the Bridge shares and the agents installed here, then ask "Keep the live bridge on? [Y/n]": Enter keeps it on, `n` turns it off. A setup run with no terminal turns it on and prints the notice. `CSR_NO_BRIDGE=1` at setup records off and writes no agent files. A later setup keeps the answer on file. With the Bridge on, setup adds CSR's hooks to `~/.codex/hooks.json` (when Codex is installed) and a `csr-bridge` block to `~/.gemini/config/hooks.json` plus the `claude-self-reflect` server in `~/.gemini/config/mcp_config.json` (when agy is installed). It keeps every other entry and writes a backup first. It never writes Codex's hook trust: Codex asks once at its next start. `csr-engine companion bridge on|off|status|join|leave` does the same by hand. `csr-engine uninstall` removes only CSR's entries.
- **Kill switch.** `CSR_NO_BRIDGE=1` stops the Bridge in the process that has it set. The daemon sees it only after `csr-engine setup` runs again with it set; `csr-engine companion bridge off` stops it everywhere at once.
- **Hand-off.** When Fable's weekly share is at least 90% used and the Codex week or agy's Gemini week is under 75% used, both read in the last 10 minutes, the pane offers to send the current task there, for example "Send fixture review to Codex". You press the key; the offer publishes a task note and nothing switches lanes by itself. The Fable reading needs the model limits switch (macOS, opt-in). One session per room can take the lead ("Take lead") and gets the newest ask, live runs and open questions. Automatic lead hand-off is off by default; setup asks, and the answer is `auto_handoff` in `~/.claude-self-reflect/csr-companion/bridge.toml`.
- **Managed worker runs (advanced).** With lanes and kits defined in `bridge.toml`, the Bridge can start and watch worker runs. Native workers can receive a command guard. Codex checks guard trust at launch. Bare API workers use lane permissions without the Bridge hook. Workers are stopped when they loop, repeat output or overrun their input or quota budget. Run folders live under `<repo>/.csr/bridge-runs/`, which CSR adds to `.git/info/exclude`. `csr-engine companion bridge config check` prints each setting and its file line.
- **Subagents take part.** Claude Code subagents and Codex helper threads are tracked as members of their lead's team. A note addressed to a subagent lands in its turn, and notes it publishes through MCP carry its identity. The node map draws subagents under their lead and counts background tasks.
- **Session brief.** Eligible enrolled agents can receive a room brief. Solo rooms can suppress it. `csr-engine companion bridge brief` requests it explicitly.
- **Named folders.** A folder that is not a git repository can be its own room; a nested git repository inside it keeps its own room.
- **Instruction files.** With the Bridge on, setup writes a marked `csr:bridge` block to `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md` and `~/.gemini/GEMINI.md` that tells each agent how to use the Bridge. `bridge off` takes the block out.

### Companion

- **Session header.** Available rows and team details depend on host, pane size and room state.
- **Usage by vendor and role.** The usage page shows available vendor limits and reset forecasts, and the tokens Self-Reflect spends by role (dreamer, pane runner).
- **Dream learn score.** The Dreams page shows how agents judged the dreams they were sent. Their replies are read back into the next dream, and dreams run again after a run of ignored ones.
- **"You should know" per session.** Self-Reflect sees "You should know" notes per session and keeps the notes forwarded to it when `ysk_watch` is on.
- **Bridge cards.** "Bridge overview" on the home page shows one row per agent, what it is doing and how much of its week is left, then the notes waiting on Claude. The Bridge page shows the room's notes, a node map and the hand-off offer. A note's body opens in a popup, in monospace.
- **Bridge map alignment, roles, precedence and live states.**
  - Arrival rings and flight paths now centre on each node's icon on both the Home card row and the Bridge page's router tree (following peer → bus → hub on the Bridge page).
  - The Bridge page shows each node's role (`lead`, `builder`, `reviewer`, `dreamer`, `browser`), highlights the node selected for the next queued ask with a ring and `next: <task>` (also shown on the Home card), ranks other eligible nodes (`2nd`, `3rd`, ...), and dims ineligible nodes with the reason (such as quota or capacity/muted), sharing the same routing logic as the dreamer's fleet block.
  - Peer nodes show live state and time in priority order instead of plain "idle": `compacting · <n>s`, `working · <age>`, `running <label> · <age>` (with milestone if present), `paused · quota <n>%` (with reset time), `muted` (with `until <HH:MM>`), `looping, stopped` or `stopped · ceiling` (for 30 minutes after a stop), `ready` with `last turn <age> ago` (only when recently seen and gate checks pass), or `away` with `seen <age> ago`. Neon keeps its `dreamer` role line.
- **Limits as one column chart.** The limits card draws available quota windows as one chart, grouped by whose limit it is: Claude's 5 Hour and Weekly, a column per model with its own weekly share, the Codex week, and each agy group's 5 Hour and Weekly. The line under the chart names each part. Weekly reset countdowns fit on the home card.
- **Model limits (macOS, opt-in).** Each Claude model's own weekly limit, as `/usage` shows it. To read it, CSR takes Claude Code's login token from the Keychain and asks Anthropic's usage endpoint every 5 minutes; the token is never stored or logged. Setup and the installer ask once, default no. `CSR_NO_CLAUDE_QUOTA=1` turns it off.
- **agy limits.** When agy is installed and logged in, the pane shows its quota. The reading runs `agy -p /usage` and `agy -p /credits` outside the frame, at most once every 5 minutes. A reading over 1 hour old is not drawn. `CSR_NO_AGY=1` turns it off.
- **Panes for Codex and agy sessions.** Inside herdr, an interactive Codex or agy session gets its own pane, opened by its session-start hook once the Bridge hooks are installed. `CSR_NO_PANE=1` turns that off.
- **Dormant panes wake when the engine binary is replaced**, so they pick up the new build.
- **Live what-if dreams (Claude Code only).** Fixes to what-if dreams and how they score your own lines. The story refreshes from recent session work, and recent receipts come first.
- **Fleet orders in suggestions.** When the Bridge is on, a dreamer or "You should know" suggestion that proposes work ends with an assignment block (Assign, When, Watch, Step in if, Command) for the room's lead. Without a Bridge snapshot the prompts are unchanged.
- **Neon reader (opt-in).** `csr-engine companion reader neon` makes the companion's reader Gemini 4 Neon through agy, gated on the Gemini quota. Session text from Claude Code then goes to Google through agy. `csr-engine companion reader host` switches back; `CSR_NO_NEON=1` keeps it off. The default stays the host reader.

### Transcripts and search

- **Codex and agy sessions in the transcript mirror.** The daemon can mirror Codex rollouts and agy sessions alongside Claude Code transcripts. Your coding agents can read captured, scrubbed turns if the vendor copy disappears. An agy session whose workspace is a project Self-Reflect already indexes is indexed too. `CSR_NO_MIRROR=1` stops the copies; `CSR_NO_CODEX_IMPORT=1` stops the Codex part.
- **Compressed Codex rollouts are read.** Codex compresses older rollouts to `.jsonl.zst`; the importer now reads them.
- **Linked runs.** A hand-off gets one id, so a session's transcript can bring back the agent sessions that worked on it.

### Installer

- The installer can ask about model limits, Bridge consent and automatic handoff. Setup receives the choices. Later vendor additions or handoff edits can prompt again. `CSR_AUTO_SETUP=1` uses unattended settings.
- **Setup on a busy database.** Setup no longer stops with "database is locked" when the daemon, MCP servers or panes hold the database. Writes that upgrade a read now take the lock up front and wait their turn; a step that still finds the database held prints one warning line and setup goes on.

### Daemon

- **Health check (#326).** The duplicate check uses per-row digests in place of a distinct-content query over full chunk text.

### Docs

- New page: "The Bridge". The features, privacy, installation, upgrading, configuration, MCP tools, CLI, hooks and troubleshooting pages cover the Bridge, the new limits readings and agy sessions.

## [10.1.2] - 2026-11-23

A fixes release. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code.

### Companion

- **`CSR_NO_DREAMING=1` now stops the companion's looks.** Before, it stopped only the daemon's dream cycle, and the pages said it stopped dreams. The companion's looks (the main schedule, an agent's completion look, the compaction carry-over and the prompts kept for the dreamer) were gated only by the Dreams row in `/config`. The variable now also stops them, and it wins over a Dreams row that is on. `1` or `true` in any case turns it on, the same rule the daemon uses. The companion reads the variable from the environment Claude Code runs in; an installed daemon sees it only after `claude-self-reflect setup` runs again with it set, and the setup text now says so.
- **The panes, `/csr dreams` and the status text now say when `CSR_NO_DREAMING` has stopped dreams.** Before, with the variable set and the Dreams row on they read as on, and with the row off the panes offered a press that could not help. `/csr dreams` and the Claude Code pane now say "Dreams are stopped. CSR_NO_DREAMING is set where Claude Code runs. Unset it and start Claude Code again to dream." The terminal pane tags its dreamer card "Stopped by CSR_NO_DREAMING" and gives the same steps under the tag, wrapped onto rows. When the Dreams row is off too, each of them adds that dreams are also off in `/config`. The status text ends with "dreams stopped by CSR_NO_DREAMING". The terminal pane and the status text learn it from a flag in the session's usage file, from the session's first usage report on. With the variable unset and no such flag, nothing changes.
- **A Dreams row turned off in `/config` mid-session now stops the look for a finished agent.** Before, the part of the companion that watches agents asked `/config` once and kept the answer. A row you turned off (or on) after that read was ignored by the look for a finished agent until Claude Code started again, so an agent that reported could still start a look. The row is now read each time, as the main schedule already read it. A look that is already running is not cancelled.

### Security

- **Cookie dependency.** The release lockfile records the updated `cookie` dependency.
- **Security workflow.** The repository configures history scanning and fingerprint exceptions. Consult the run for its result.

### Docs

- **New page: "How the companion thinks."** It says how a companion look starts, what the model sees, what is checked, what it costs and how to turn it off.
- **The switch lines match the code.** The features, privacy and troubleshooting pages and the setup text now say what `CSR_NO_DREAMING=1`, the Dreams row in `/config` and `CSR_NO_AI_NARRATIVES=1` each stop. `CSR_NO_AI_NARRATIVES=1` stops the dream model calls; the local dream cycle and the companion's looks keep running.

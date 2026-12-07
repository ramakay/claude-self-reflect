---
title: The Bridge
---

The Bridge lets the coding agents on your machine pass short notes to each other. It works with Claude Code, Codex and Antigravity (`agy`). It is on by default; you can turn it off at any time.

## What it does

- Each agent session in a git repository publishes small typed notes: a decision, a changed file, a blocker, a task, what it waits on, its context state, a question or an answer.
- The notes go into one local database, `~/.claude-self-reflect/csr-companion/bridge.db`.
- Sessions in the same repository share one room. A main checkout and its linked worktrees are one room. Another repository, or a folder outside git, is not in the room. A folder outside git can get its own room with `csr-engine companion bridge room add <folder>`, and a headless Codex or `agy` worker launched from an enrolled session joins its parent's room even outside a repository.
- The companion pane shows the notes and who is working.
- A note alone never starts a turn: it does not wake an idle session and does not press Enter. The one exception is an explicit wake, described below.

## How a note reaches an agent

- **At the next prompt.** The agent's prompt hook adds at most 2 notes, in at most 512 bytes. Each note carries its id.
- **During a running turn.** A note addressed to one session can arrive inside that session's running turn, at most 3 times per turn:
  - Claude Code: after its next edit, write or shell command.
  - Codex: after its next tool call.
  - agy: at its next model call inside the turn.
- **At the end of a turn.** An urgent note addressed to a Claude Code session can hold the turn open once, through the Stop hook, so Claude reads it before it stops.
- **At a new session's first prompt.** A session of any vendor gets one room brief, once per session, in place of that prompt's note push. It is 2,048 bytes at most. It names the lead, the owner's window (the session where you last typed), the live runs (3, then a count), the open tasks (5) and your newest asks (3, quoted). It is a set of facts, not orders. A session alone in its room, a managed worker run and a subagent get no brief. Import removes the brief from the transcript, so it never appears in search as the session's own words.
- **On request.** An agent reads the whole note, including any attached body, with the MCP tool `csr_bridge_pull`.
- **Explicit wake (`--wake` / `wake: true`).** Only when requested on an addressed note, CSR sends a pull-by-ID pointer to the recipient's verified idle herdr pane; agy wake needs herdr's agy integration, installed with `herdr integration install antigravity-cli`.
- Only notes from the last 24 hours are pushed.

## On by default

The Bridge is on by default. The installer's first screen and `csr-engine setup` show a 3-line notice: what the Bridge shares, every file it writes (for the agents installed here: Codex's `hooks.json`, agy's `~/.gemini/config/hooks.json` and `mcp_config.json`, and a marked `csr:bridge` block in `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md` and `~/.gemini/GEMINI.md`), and how to turn it off. Claude Code gets no new hook entries. The question "Keep the live bridge on? [Y/n]" keeps it on unless you type `n`; a setup run with no terminal turns it on and prints the notice. To keep it off, answer `n`, run `csr-engine companion bridge off` at any time, or set `CSR_NO_BRIDGE=1` (at install, setup then records off and writes no files). An answer on file is kept: an upgrade never turns on a Bridge you turned off.

You can also turn it on or off at any time:

```bash
csr-engine companion bridge on
csr-engine companion bridge off
csr-engine companion bridge status
```

When you turn it on, setup (or `bridge on`) does these steps:

1. Writes your answer to `~/.claude-self-reflect/csr-companion/bridge.json`, with the agents it found.
2. If Codex is installed (`$CODEX_HOME`, else `~/.codex`): adds CSR's hooks to `hooks.json` there. It keeps your other hooks and writes a `hooks.json.csr-backup-<time>` copy first.
3. If agy is installed (`~/.gemini/antigravity-cli` or `~/.gemini/config`): adds a `csr-bridge` block to `~/.gemini/config/hooks.json` and registers the `claude-self-reflect` MCP server in `~/.gemini/config/mcp_config.json`. It writes backups first and never replaces an entry that is not CSR's.
4. Claude Code needs nothing new. The Bridge uses the hooks setup already installs.

Then do these steps:

1. **Codex:** start `codex` once in a terminal and accept the new CSR hook when Codex asks. CSR never writes Codex's trust for you. Codex skips a hook that is not trusted, without a message. Codex app-server threads (such as ChatGPT desktop Work threads) enroll on their first MCP call.
2. **agy:** restart agy sessions that were open. agy reads its hooks when it starts. To enroll a running agy session without a restart, run `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>`.
3. **Claude Code:** restart open sessions. The five bridge MCP tools are listed only by an MCP server that started with the Bridge on.

## What crosses, and what never does

When the Bridge is on, these can cross from one agent to another:

- note summaries (at most 240 bytes each);
- bodies attached to a note (at most 64 KiB each): edit diffs, the contents of a file an agent wrote, tool output, and any body an agent attaches with `csr_bridge_publish`.

CSR captures some of these by itself. When an agent edits or writes a file, the changed-file note carries the diff, or the written contents for a Claude Code `Write`. CSR also keeps an excerpt of each agent turn (the prompt and the reply) in the store, for the Bridge page's view of each agent's turns.

A note that reaches an agent is read by that agent's model. So its vendor (Anthropic, OpenAI or Google) sees it, as it sees the rest of that session.

These never cross:

- **Secrets.** API keys, tokens, `Authorization` headers and passwords are replaced with `[secret redacted: <kind>]` before a note is stored. If a credential is still found after that, the note is rejected. With `CSR_NO_SECRET_SCRUB=1` set, the Bridge rejects every note.
- **Text in `<private>...</private>` tags.** It is removed. An unclosed tag removes everything after it.
- **CSR's own output.** Tool results and hook text that CSR wrote are removed from bodies and rejected in summaries. Every note carries the `[[CSR:BRIDGE]]` mark, so CSR never publishes a note again as new work.

Identity: CSR binds each session to the process of its agent and the start time of that process. An agent cannot claim another session's name in a tool call.

## How long notes are kept

| Kind | Kept |
|------|------|
| Decision, task, question, answer, blocker, waiting on, turn excerpt | No expiry, unless the agent that published it set a shorter one. They stay until you delete `bridge.db` |
| Changed file | 7 days |
| Context state | 1 day |

`csr-engine companion bridge off` stops capture and delivery. It does not delete `bridge.db`. To delete the notes, turn the Bridge off and delete `~/.claude-self-reflect/csr-companion/bridge.db`. `csr-engine uninstall --purge` deletes it with the rest of `~/.claude-self-reflect/`.

## Turn it off

| What you do | What stops | What stays |
|-------------|------------|------------|
| `csr-engine companion bridge off` | Capture, delivery, the bridge MCP tools (after the MCP server restarts), the daemon's lead checks | `bridge.db`. The Codex and agy hooks stay installed and do nothing, except that the session-start hook still opens a CSR pane for Codex and agy sessions inside herdr (`CSR_NO_PANE=1` stops that) |
| `CSR_NO_BRIDGE=1` where an agent runs | Everything the Bridge does inside that agent's hooks and MCP server | The daemon keeps its copy of the environment. It sees the variable only after `csr-engine setup` runs again with it set |
| `csr-engine uninstall` | Removes CSR's entries from `~/.codex/hooks.json`, `~/.gemini/config/hooks.json` and `~/.gemini/config/mcp_config.json` | Other hooks and servers. The `*.csr-backup-*` copies |

## Hand-off and the lead

- One session in a room can be the lead. Say "Take lead" in that session, and it calls `csr_bridge_take_lead` (or run `csr-engine companion bridge lead take`). The lead sees new asks, answers and open work.
- **Model gate (5-rung ladder):** Only top-tier lead-class models (rung 4 or above: Opus at high effort, Fable, Astra at high or xhigh effort, Neon at high effort, Orchestrator) can lead. Worker-class models (Haiku, Sonnet, Sol, Luna, Mini, Hydrogen, Carbon, Argon, Flash), lower-effort variants where effort is checked, and unknown models are refused even with `--force`. The ladder and weights live in `~/.claude-self-reflect/csr-companion/bridge-lead.toml` (`csr-engine companion bridge config check` prints the effective policy).
- **Headless lead lease:** A headless lead whose turn ended holds the lead between turns for one prompt-cache lease: Claude Code 1 hour or 5 minutes (read from its transcript's cache creation class), Codex and `agy` 15 minutes by default (`[lease]` in `bridge-lead.toml`). Inside the lease, its next turn renews the same term; after the lease expires, the lead reads `gone` and another eligible session or election takes over with `term + 1`.
- **Headless lead seats are disabled:** In 10.1.4, headless lead seats ship disabled at every entry point: no seat is launched, renewed, taken, or elected. A lane with `job = "lead"` in `bridge.toml` (valid in 10.1.3) still loads and runs as an ordinary worker, and `csr-engine companion bridge config check` prints one warning. `csr-engine companion bridge lead wake` returns the disabled message. To send an ask to the room's current lead from a terminal, use `csr-engine companion bridge lead say "<text>"`, or send a follow-up to a worker run with `csr-engine companion bridge resume <run> --text "<text>"`.
- **Lead elections and terms:** Every lead transfer increments the room's `term` and logs a row with reason and candidate scores in `bridge_lead_terms`. Elections rank eligible candidates by weekly quota headroom (40), model capability rung (30), warm cache (10), holding the work (8), owner's window (6), context headroom (4), and load (2), plus a +10 incumbent bonus (`prefer_mode = "tiebreak"` uses `prefer` only for near-ties). Inspect the live ranking or per-term outcome metrics without changing state:

```bash
csr-engine companion bridge lead elect
csr-engine companion bridge lead elect --stats
```

- The room always has a lead record. Automatic lead hand-off (`auto_handoff` in `bridge.toml`) is off by default; when off, the monitor posts an addressed notice to the top-ranked candidate without moving the lead.
- The pane's limits chart shows how much of each agent's week is left. When Fable's weekly share is at least 90% used and the Codex week or agy's Gemini week is under 75% used, the pane offers to send the current task to that lane, for example "Send fixture review to Codex". Both readings must be less than 10 minutes old. You press the key (`h`, or click). The offer publishes a task note; nothing switches lanes or presses Enter by itself.
- The Fable reading comes from the model limits switch (macOS, off unless you said yes at setup). Without it, the pane makes no hand-off offer.

## Reading the Bridge page

- **Node map and arrival highlights:** The room's lead is always the root of the map, even when its record says it ended. The other sessions are connected to it through a bus. `you are here` marks your own window, the session where you last typed. It can sit on any node, the root or a child. Arrival rings centre on each node's icon on both the Home card row and the Bridge page tree, and arrival dots follow the tree (peer → bus → hub) on the Bridge page.
- **Captions and counts:** On the Bridge page, a node that holds one session is captioned with the session's name, with `vendor · model` under it (see "Who is in the room" below). The Home card keeps the vendor captions. A Claude Code session that holds background shells or monitors shows their count as `bg` on its line, for example `lead · 3 sub · 9 bg`. A label that does not fit its column shows only the model word, for example `Fable`.
- **Teams:** The nodes sit under team headings of the form `<task title> · led by <lead>`. A team is one open bridge task, the session that sent it, and the sessions bound to it. A subagent follows its parent, so it is in its parent's team. A node bound to no open task sits under `Other`. A task stays open until another session answers it or ends a turn on it, and for 12 hours at most. The page shows up to four teams, newest first, and cuts a long title to 56 characters.

![The Bridge page with teams: the Claude Code lead at the root with "you are here", and a team heading, "Build the pane · led by Claude Code (Opus)", over the nodes of that task. Other nodes sit under "Other". Three load-balancer lines sit above the team.](images/bridge-teams-1013.webp)

- **Routing card:** On the Bridge page, the load-balancer, route, hand-off setting, week-left, run, and unattached context-window lines sit in one compact card:
  - `Load balancer · Lead: <name>` names the lead, or says `Lead: none yet`.
  - `Auto lead hand-off: on (below floor + N points)` or `Auto lead hand-off: off (setup can turn it on)` repeats the `auto_handoff` setting, with its margin.
  - `Week left · Claude N% · Codex N% · Gemini N%` shows how much of each vendor's own week is left. A reading older than an hour adds `(old)`. A vendor with no reading says `no reading`.
  - `Run <label> went to the <lane> lane (<agent>) · <state>` says which lane each run went to.
- **Subagents:** Subagents draw as branch rows under their parent on the map and fold out 2 minutes after finishing.

![The Bridge page with a Codex lead at the root of the map. "You are here" is on the Claude Code child below it. The load-balancer lines sit under the routing lines.](images/bridge-lead-root-1013.webp)

- **Roles and next-ask precedence:** Under each icon on the Bridge page, CSR shows the node's role (`lead`, `builder`, `reviewer`, `dreamer` or `browser`). The node picked for the next queued ask gets a highlight ring and `next: <task>` (also shown on the Home card). Other eligible nodes show their rank (`2nd`, `3rd`, ...). Nodes that cannot take work are dimmed with the reason (such as quota below floor, full capacity or muted). With no queued task, routing follows the configured task-kind picks (`Build`, `Research / images`, `Browser`, `Review / install`) using the same shared ranking function as the dreamer's fleet block.
- **Live state and time:** Instead of plain "idle", peer nodes show the first applicable state in order, with time or context on a second line:
  - `lost` with `last seen <age> ago` (when a run's process died without recording an exit)
  - `compacting · <n>s`
  - `working · <age>`
  - `running <label> · <age>` (with current milestone, if any)
  - `paused · quota <n>%` (with `resets <HH:MM>`, if known)
  - `muted` (with `until <HH:MM>`)
  - `looping, stopped`, `stopped · ceiling` (shown for 30 minutes after a ceiling stop), or `stopped` (for a manual stop)
  - `<state>` with `ended <age> ago` (for an ended run whose session still holds an unclosed turn)
  - `ready` with `last turn <age> ago` (only when seen within 5 minutes and gate checks pass)
  - `away` with `seen <age> ago`
  Neon keeps its `dreamer` role/state line.

## Who is in the room

Every pane page has a header. Row 1 shows the session's work name (with its address after it in quiet text when they differ) and `ctx N%` at the right. `ctx --` means there is no reading. The percentage turns amber and then red as the context fills. Row 2 appears when the Bridge is on or while any worker runs. It counts workers by vendor (`Claude 0 · Codex 1 · API 1 · agy 0`, or `API off` when no API source is set up), then peers and asks, prefixed with `lead <name> ·` when another session leads. A short pane shows one line, the name and `ctx N%`. See [The Companion pane](#/docs/companion) for details on work names and counts.

![The Home page with the header: the session name and ctx 62% on row 1, and "lead astra-01a2 · team 3" on row 2.](images/bridge-header-1013.webp)

Tap row 1 (or press `N`) to open **Where the work stands**. Tap row 2 (or press `T` on the Home page) to open the Team sheet. It lists every session in the room, the lead first. Each entry shows:

- the name, and the role: `lead`, `you`, `worker` or `peer`;
- the vendor and the model, the context use, and the state (`busy`, `idle`, `running` or `ended`);
- the full session id. A worker run adds its label and run id. A session in another worktree adds the worktree path.

Press `c` to copy the whole roster: a tab-separated header row followed by one line per session with `name`, `vendor`, `role`, `session-id`, `address`, and `reach-with` (`SendMessage` name for Claude Code, bridge session id for Codex and `agy`, or empty for a worker run without a session id yet). `g` goes back and `esc` closes the sheet.

![The Team sheet over the Home page: three sessions, a Codex lead, the Claude Code session marked "you", and an agy worker with its run label.](images/bridge-team-sheet-1013.webp)

The same list is available from a terminal. It is read-only.

```bash
csr-engine companion bridge team
csr-engine companion bridge team --json
```

Add `--cwd <folder>` to name a folder in the repository, and `--session <id>` to mark the asking session as `you`.

Where a name comes from, first match wins:

| Agent | Source | Fallback |
|-------|--------|----------|
| Claude Code | The name in its session registry (`~/.claude/sessions/<pid>.json`, which `/rename` updates), then the transcript's rename or title, then a dreamer-given work name | `claude-<first 4 characters of the id>` |
| Codex | `thread_name` in `~/.codex/session_index.jsonl`, the newest line, then a dreamer-given work name | `codex-<last 4 characters of the id>` |
| agy | The title, then the agent name, in `~/.gemini/antigravity-cli/conversation_summaries.db`, then a dreamer-given work name | `neon-<first 4 characters of the id>` |

A worker run shows as `worker`, with its run label for its name.

## Managed worker runs (advanced)

The Bridge can also start and watch worker runs on lanes that you define. This needs lanes and kits in `~/.claude-self-reflect/csr-companion/bridge.toml` (below). `csr-engine companion bridge config check` prints each setting and the file line it came from.

- Run folders are written under `<repo>/.csr/bridge-runs/`. CSR adds `/.csr/bridge-runs/` to the repository's `.git/info/exclude`.
- A Codex lane starts only when CSR's Codex `PreToolUse` hook is installed and trusted.
- An agy or Claude Code worker gets its own command guard in its run folder.
- A worker is stopped when it loops, repeats output, or goes over its input or quota budget.

### bridge.toml

Setup writes this file when it asks the hand-off question. It starts with no lanes. Every table rejects keys it does not know.

| Table | Keys | What it sets |
|-------|------|--------------|
| top level | `schema` (1), `lanes` | Format version; the lanes |
| `[defaults]` | `timezone`, `watch_poll_secs`, `auto_handoff` (default `false`), `auto_handoff_margin_pct` | Clock, watch interval, automatic lead hand-off |
| `[safety]` | `forbid_args`, `forbid_grants`, `deny`, `agy_workdir_without_env`, `one_implementer_per_worktree`, `stop_only_own_pid`, `max_live_runs`, `loop_guard` | Commands a worker may not run, and run limits. A `deny` entry is `{argv_contains = "..."}`, `{argv_prefix = [...], unless_arg_prefix = "..."}` or `{env_assign = "..."}`. `loop_guard` sets `output_tokens` (default 32,000), `input_tokens` (150,000) and `repeated_lines` (20) |
| `[api]` | `api_key_env_file`, `api_key_var` | Fallback env file and variable when the Keychain has no API key |
| `[gates.<name>]` | `kind = "reading"`: `group`, `window`, `min_left_pct`, `max_age_secs`; `kind = "credit"`: `min_left_usd` (default `5`) | A lane starts only when that limit or credit reading has room. The template has `claude`, `codex`, `neon` and `agy-claude-gpt` |
| `[kits.<name>]` | `rules`, `kickoff`, `studio` (`"none"` or `"builder"`) | The rules and the first message a worker gets |
| `[lanes.<name>]` | `provider` (`codex`, `agy` or `claude`), `binary`, `model` (a name, or `{resolve = [command...]}`), `gates`, `kit`, `max_live`; optional `billing` (`"plan"` or `"api"`), `cap_usd`, `advisor`, `api_key_env_file`, `api_key_var`, `job` (`"lead"` is accepted for compatibility, warns once in `config check`, and runs as an ordinary worker in 10.1.4; refused on `billing = "api"` lanes), `effort`, `sandbox`, `args`, `env_unset`, `budget`, `builder`, `grants`, `loop_guard` (`output_tokens`, `input_tokens`, `repeated_lines` overriding `[safety] loop_guard`), `allow_unguarded` | One worker lane |

Setup writes a plain kit to `~/.claude-self-reflect/csr-companion/bridge-kits/plain/` (`RULES.md`, `KICKOFF.md`). A minimal lane that uses it (delete the `lanes = {}` line first):

```toml
[kits.plain]
rules = "/Users/<you>/.claude-self-reflect/csr-companion/bridge-kits/plain/RULES.md"
kickoff = "/Users/<you>/.claude-self-reflect/csr-companion/bridge-kits/plain/KICKOFF.md"
studio = "none"

[lanes.codex]
provider = "codex"
binary = "codex"
model = "<model name>"
gates = ["codex"]
kit = "plain"
max_live = 1
```

A repository can add `.csr/bridge.toml` to change values for that repository. It cannot add `recipes`.

### API lanes

A Claude lane with `billing = "api"` spends your Anthropic API credit, not your Claude plan. Run `csr-engine companion api setup` once: it checks your key with the free `count_tokens` call, stores it in the Keychain (service `csr-anthropic-api`), records the credit you added (`--credit 200 --since 2026-12-05`), and adds a disabled example lane to `bridge.toml`. `--key-from-env-file <path> --var <name>` reads the key from a file instead of asking; add `--no-keychain` to keep it there and record only the path and variable. Use a key made inside a workspace: a key that is not scoped to one is refused with HTTP 400.

```toml
[gates.api-credit]
kind = "credit"          # credit.json less the ledger, less the caps of running API workers
min_left_usd = 5         # a run is refused when its own cap would take the credit below this

[lanes.api-sonnet]
provider = "claude"
billing = "api"          # default "plan"
cap_usd = 5              # most one run may spend (--max-budget-usd); required
model = "claude-sonnet-5-5"
advisor = "claude-opus-5-5"   # "none" turns it off
gates = ["api-credit"]
binary = "claude"
kit = "plain"
max_live = 1
```

- The key is read from the Keychain, else from `api_key_env_file` and `api_key_var` (on the lane or in an `[api]` table). It is set only in the worker's environment, never in a command line, file or log. With no key the run does not start and the error names `csr-engine companion api setup`.
- A worker runs `claude --bare -p`. `--bare` skips hooks, so the Bridge's command guard hook does not run for an API worker; the lane's `grants` still become `permissions.allow` rules, which Claude Code enforces itself.
- When a worker ends, it adds one row to `ledger.jsonl` in the api-lanes folder (`$API_LANES_HOME`, else `~/.agents/api-lanes`). While it runs, it writes a file in `live/` (for example `live/csr-<run>.json`) so its cap counts against the credit. Both the Usage card and the Bridge read that ledger.
- The room names the worker with its lane and "API", for example `api-sonnet (API)`. An API worker is headless and never holds the lead; a lane with `job = "lead"` is refused.
- The Usage card shows credit left (`Console balance` when connected and fresh, `by cost API` with an admin key, or `by ledger`), what the lane spent today and in 7 days, and the workers running with their caps. With no key or credit it shows `API lanes off` and points to the setup step in Needs you.

#### Size before spend

`csr-engine companion bridge run <api-lane> --brief FILE --dry` counts the kickoff and the brief with the free `count_tokens` call, prints the input tokens, the first turn's input cost from a dated price table (which names the Anthropic pricing page), the lane's cap as the ceiling and the credit left, and starts nothing. `csr-engine companion api setup` also makes one 1-token call on the cheapest current model (`claude-haiku-5-5`) and keeps the account's limits (input, output, requests, tokens a minute) as figures and a time in `~/.claude-self-reflect/csr-companion/api-limits.json`, for the API detail page.

#### Claude models in three places

Claude models are billed on the plan, in agy's Claude/GPT pool and on the API credit. `bridge status`, the room brief and the hand-off text show them together: `Claude models: plan 16% · agy 82% · API $200` (the API figure is the Console balance when it is connected, else the ledger). When the plan is under its floor the advice names the next Claude source with room first: agy Opus for a lead or interactive work, an API lane for headless workers; only when neither has room does it name Codex or Gemini. A worker on a `billing = "api"` lane is held to the `credit` gate, never to the plan meter, and `bridge ps` shows its cost as a change in the credit left.

#### Console balance

The ledger only counts what the lanes spent. To see the real prepaid wallet, run `csr-engine companion api setup --console`. It asks for the `sessionKey` cookie of a Claude Console session (hidden input), lists the organizations with API access by name, and pins the one you pick (`--org <uuid-or-name>` skips the question). The key is kept in the Keychain (service `csr-anthropic-console`) and is given to `curl` on stdin only.

Use a separate Console member with the **Billing** role for this cookie, never your Admin login: the Billing role can see billing but cannot manage API keys or users (the Console has no read-only billing role). A member without it gets "this Console member cannot see billing (needs the Billing role)".

The daemon reads the wallet at most every 10 minutes and caches figures and times only (`~/.claude-self-reflect/console-balance.json`). States: Connected; Expired (the Console refused the session: "Console session expired, run `csr-engine companion api setup --console`"); Offline (the last figure stays, marked old); Unchecked. If the pinned organization is no longer listed, the answer is "Console org not found", never another organization's money. The API block is labelled "Console balance" when it shows this figure, "by cost API" with a connected admin key, and "by ledger" otherwise. When the wallet includes promotional credit it says "incl. promo $X". The route is the Console's own, not a documented API; `CSR_CONSOLE_BALANCE=off` stops the poll.

## Status

```bash
csr-engine companion bridge status          # consent, kill switch, room, peers, item counts, bridge.db size
csr-engine companion bridge status --json
```

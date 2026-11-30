---
title: The Bridge
---

The Bridge lets the coding agents on your machine pass short notes to each other. It works with Claude Code, Codex and Antigravity (`agy`). It is on by default; you can turn it off at any time.

## What it does

- Each agent session in a git repository publishes small typed notes: a decision, a changed file, a blocker, a task, what it waits on, its context state, a question or an answer.
- The notes go into one local database, `~/.claude-self-reflect/csr-companion/bridge.db`.
- Sessions in the same repository share one room. A main checkout and its linked worktrees are one room. Another repository, or a folder outside git, is not in the room.
- The companion pane shows the notes and who is working.
- A note never starts a turn. It never wakes an idle session and never presses Enter.

## How a note reaches an agent

- **At the next prompt.** The agent's prompt hook adds at most 2 notes, in at most 512 bytes. Each note carries its id.
- **During a running turn.** A note addressed to one session can arrive inside that session's running turn, at most 3 times per turn:
  - Claude Code: after its next edit, write or shell command.
  - Codex: after its next tool call.
  - agy: at its next model call inside the turn.
- **At the end of a turn.** An urgent note addressed to a Claude Code session can hold the turn open once, through the Stop hook, so Claude reads it before it stops.
- **On request.** An agent reads the whole note, including any attached body, with the MCP tool `csr_bridge_pull`.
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

1. **Codex:** start `codex` once in a terminal and accept the new CSR hook when Codex asks. CSR never writes Codex's trust for you. Codex skips a hook that is not trusted, without a message.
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

- One session in a room can be the lead. Say "Take lead" in that session, and it calls `csr_bridge_take_lead`. The lead sees new asks, answers and open work.
- The pane's limits chart shows how much of each agent's week is left. When Fable's weekly share is at least 90% used and the Codex week or agy's Gemini week is under 75% used, the pane offers to send the current task to that lane, for example "Send fixture review to Codex". Both readings must be less than 10 minutes old. You press the key (`h`, or click). The offer publishes a task note; nothing switches lanes or presses Enter by itself.
- The Fable reading comes from the model limits switch (macOS, off unless you said yes at setup). Without it, the pane makes no hand-off offer.
- Automatic lead hand-off is off by default. Setup asks: "Move the lead to another agent when the lead's weekly allowance runs low?" The answer is stored as `auto_handoff` in `~/.claude-self-reflect/csr-companion/bridge.toml`.

## Reading the Bridge page

- **Node map and arrival highlights:** The current session sits at the hub (`you are here`) above peer nodes connected through a bus. Arrival rings centre on each node's icon on both the Home card row and the Bridge page tree, and arrival dots follow the tree (peer → bus → hub) on the Bridge page.
- **Roles and next-ask precedence:** Under each icon on the Bridge page, CSR shows the node's role (`lead`, `builder`, `reviewer`, `dreamer` or `browser`). The node picked for the next queued ask gets a highlight ring and `next: <task>` (also shown on the Home card). Other eligible nodes show their rank (`2nd`, `3rd`, ...). Nodes that cannot take work are dimmed with the reason (such as quota below floor, full capacity or muted). With no queued task, routing follows the configured task-kind picks (`Build`, `Research / images`, `Browser`, `Review / install`) using the same shared ranking function as the dreamer's fleet block.
- **Live state and time:** Instead of plain "idle", peer nodes show the first applicable state in order, with time or context on a second line:
  - `compacting · <n>s`
  - `working · <age>`
  - `running <label> · <age>` (with current milestone, if any)
  - `paused · quota <n>%` (with `resets <HH:MM>`, if known)
  - `muted` (with `until <HH:MM>`)
  - `looping, stopped`, `stopped · ceiling` (shown for 30 minutes after a ceiling stop), or `stopped` (for a manual stop)
  - `ready` with `last turn <age> ago` (only when seen within 5 minutes and gate checks pass)
  - `away` with `seen <age> ago`
  Neon keeps its `dreamer` role/state line.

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
| `[gates.<name>]` | `kind = "reading"`: `group`, `window`, `min_left_pct`, `max_age_secs` | A lane starts only when that limit reading has room. The template has `claude`, `codex`, `neon` and `agy-claude-gpt` |
| `[kits.<name>]` | `rules`, `kickoff`, `studio` (`"none"` or `"builder"`) | The rules and the first message a worker gets |
| `[lanes.<name>]` | `provider` (`codex`, `agy` or `claude`), `binary`, `model` (a name, or `{resolve = [command...]}`), `gates`, `kit`, `max_live`; optional `effort`, `sandbox`, `args`, `env_unset`, `budget`, `builder`, `grants`, `allow_unguarded` | One worker lane |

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

## Status

```bash
csr-engine companion bridge status          # consent, kill switch, room, peers, item counts, bridge.db size
csr-engine companion bridge status --json
```

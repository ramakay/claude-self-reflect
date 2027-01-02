# The Bridge

The Bridge lets Claude Code, Codex and agy in one repository pass notes to each other, with one of them as lead.

## How a room works

![One room per repository, with one lead and other members. A note is kept in a local database and reaches the other agent at its next prompt.](images/diagrams/bridge.svg)

## Check the room and join it

```bash
csr-engine companion bridge status    # consent, room, peers, item counts (--json for scripts)
csr-engine companion bridge on
csr-engine companion bridge off
```

Setup asks whether to keep the Bridge on, and the default is yes. A setup with no terminal applies the default. A refusal is kept. `CSR_NO_BRIDGE=1` also turns it off where you set it.

A repository and its linked worktrees share one room. A folder without git can be a room too: see `csr-engine companion bridge room --help`.

### What turning it on changes

- It saves your answer in `~/.claude-self-reflect/csr-companion/bridge.json`.
- It writes a short block between `<!-- csr:bridge:start -->` and `<!-- csr:bridge:end -->` markers into each approved agent's instruction file. Claude Code gets `~/.claude/CLAUDE.md`. Codex gets `AGENTS.md` in its home folder, or `AGENTS.override.md` when you use that file. agy gets `GEMINI.md` or `AGENTS.md` under `~/.gemini`.
- It adds hooks and message tool permissions for Codex, and hooks, the MCP server and permissions for agy. Your other entries stay.

Run `csr-engine companion bridge off` to stop Bridge capture and delivery. It removes the instruction block and leaves installed hooks in place. `CSR_NO_BRIDGE=1` alone leaves the block in place.

Then finish on each agent:

1. **Claude Code:** nothing else. It uses the hooks that setup installed.
2. **Codex:** start `codex` once in a terminal and approve the new hooks with `/hooks`. Codex skips an untrusted hook without a message.
3. **agy:** restart open agy sessions. To join a running one, run `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>`.
4. Restart a client that still shows an old tool list.

Local memory and search are on by default in Codex and agy, even with the Bridge off.

## Use a session as a relay

A relay, or side window, can send and receive notes and never takes the lead. Typing in it does not mark it as your window.

1. If this session leads, hand the lead to another agent first. Confirm with `csr-engine companion bridge status`.
2. Ask the agent in this window to run `csr-engine companion bridge team` and find its session id.
3. Run the join command. The reply must include `"independent":true`.

```bash
csr-engine companion bridge join --provider claude --session SESSION_ID --independent
```

To start Claude Code as a relay, set `CSR_BRIDGE_INDEPENDENT=1` when you launch it. `/clear` and `/resume` keep relay mode in the same process. A resumed relay conversation stays a relay across restarts. In a new process, send one prompt before `/clear`.

To take part in elections again, restart without the variable and run the join command with `--participate`. `csr-engine companion bridge leave --session <id>` stops notes for a session.

## Send a pointer to the next agent

In the [refund example](#/docs/search#follow-a-decision-back-to-the-original-turn), ask Claude Code to send Codex the decision, the reason and a question. Include the session and turn, so Codex can read the original.

Run `csr-engine companion bridge team` for the recipient's session id. Then ask your agent to call `csr_bridge_publish`:

```json
{
  "kind": "decision",
  "to": "RECIPIENT_SESSION_ID",
  "summary": "Keep the random wait in RefundJob. With a fixed wait, every refund retried in the same second. Does the worker still add it after a restart? See session SOURCE_ID, turn 12."
}
```

## Read the room feed or pull your note

`csr-engine companion bridge feed` shows recent decisions, questions, replies and run changes. Use `--since`, `--limit` or `--json` to narrow or format it.

Your prompt hook shows a short summary with an id. Call `csr_bridge_pull` with that id for the whole note. Then call `csr_bridge_ack` with the id in `ids`.

A pull with no id, cursor or filter shows your notes first. These are notes with your session ID in `to` that you have not acknowledged. They come newest first and take at most half of the page. The rest of the list follows. `csr-engine companion bridge pull` does the same.

A note arrives like this:

- **At your next prompt:** at most 2 notes, in at most 512 bytes.
- **During a running turn:** a note addressed to you can arrive up to 3 times a turn. Claude Code gets it after an edit, write or shell command, Codex after a tool call, agy at its next model call.
- **At the end of a turn:** Claude Code and Codex pick up a waiting addressed ask or task when automatic wakes are on. An urgent note can hold the turn open once.
- **In a new session:** one brief about the room. Solo sessions, workers and subagents can be left out. `csr-engine companion bridge brief` prints it.

Ordinary hook pushes carry notes from the last 24 hours. A waiting ask or task can be picked up at Stop until it expires.

**Wake an idle agent.** An ask or task addressed to a live session can start a turn by itself, once per note and up to six automatic wakes per recipient per hour. A busy session receives the note through its usual hooks. Codex uses the session ID with `codex queue` when the thread is loaded in its app-server or its own process holds the thread's writer lock. An explicitly requested wake can queue behind a running turn in an own-process Codex session. Claude Code uses a Stop hook waiter in an interactive terminal, and its draft stays in place. Without a live waiter, Claude Code uses herdr. Older Codex versions and agy need herdr. An explicitly requested Codex wake can also use herdr when the app-server is unreachable and no live writer is found. For herdr, the pane must be idle, unfocused and have a verified empty prompt. For agy, herdr's agy integration must report the session ID.

The wake sends only a pointer to the note. For a peer ask or task it asks the agent to answer the sender. It spends the recipient's quota. A Claude Code waiter must take the pointer within two seconds for the sender to see `submitted`. A Codex stopped with Esc stays idle when the server reports the interruption, and the note arrives with the next prompt. Use `"wake":true` to request a wake explicitly or `"wake":false` to skip it. Turn automatic wakes off with `csr-engine companion bridge wake off` or `CSR_BRIDGE_AUTO_WAKE=0`.

An answer with `caused_by` pointing to a peer ask or task and no address goes to the asker.

## What can the recipient see?

- Note summaries, up to 240 bytes each.
- Attached bodies, up to 64 KiB each: edit diffs, the contents of a file an agent wrote, tool output, or a body an agent added.

Self-Reflect captures some of these itself, such as the diff when an agent edits a file. It also keeps a short excerpt of each turn for the Bridge page.

The recipient's vendor sees a note as it sees the rest of that session. Before delivery, Self-Reflect applies these checks:

- **Secrets:** known kinds are replaced with a marker. If one is still found, the note is rejected. With `CSR_NO_SECRET_SCRUB=1`, the Bridge rejects every note.
- **Private text:** `<private>` spans are removed. An unclosed tag removes everything after it.
- **Self-Reflect's own output:** removed from bodies and rejected in summaries.

Each session is tied to its agent's process, so an agent cannot claim another session's name.

| Note kind | Kept |
|------|------|
| Decision, task, question, answer, blocker, waiting on, turn excerpt | No expiry unless the sender sets one |
| Changed file | 7 days |
| Context state | 1 day |

`bridge off` keeps the database `bridge.db`, and backups can hold earlier copies. Codex and agy SessionStart hooks can still open a pane in herdr unless you set `CSR_NO_PANE=1`. The daemon keeps the environment it started with, so restart it after you set `CSR_NO_BRIDGE=1`. [Privacy](#/docs/privacy) covers removal.

## Find the lead for a handoff

A room has at most one lead. The lead sees new asks, answers and open work. To take the lead, say "Take lead" in that session, or run `csr-engine companion bridge lead take`.

**Who can lead.** Only top-tier models: Opus at high effort, Fable, Astra at high or xhigh effort, Neon at high effort, and Orchestrator. Worker-class and unknown models are refused, even with `--force`.

**How the lead is chosen.** Mainly by quota and ability. First, a candidate is out if its 5-hour window has under 10% left or its week is at or below the floor. The rest are scored:

| Factor | Points |
|---|---|
| Weekly quota left | 40 |
| Model ability | 30 |
| Warm cache | 10 |
| Holds the work | 8 |
| Verified owner window | 6 |
| Free context | 4 |
| Load | 2 |
| Current lead | +10 |

Prompt input cannot establish that a person typed it. The latest apparent interactive prompt routes goals and replies but supplies no owner-window points. Typing does not move the lead.

**When it hands over.** The seat is checked every 60 seconds. Automatic hand-off is on by default and needs the daemon. The lead moves when it is gone with work waiting, is no longer eligible, or its week falls within 5 points of the floor. Nothing else moves it: a live lead keeps its seat however quiet its window is, and no candidate replaces it on score. A running agent keeps its seat if its attached pane closes or moves. A stopped herdr server needs confirmation on the next poll. To decide yourself, answer `n` at the handoff prompt, or set `auto_handoff = false` under `[defaults]` in `bridge.toml`.

```bash
csr-engine companion bridge lead elect            # preview, changes nothing
csr-engine companion bridge lead elect --stats    # outcomes by term
csr-engine companion bridge lead say "<text>"     # send an ask to the lead
```

Ladder and weights are in `bridge-lead.toml`, next to `bridge.json`. Headless lead seats are disabled.

**Hand-off offer.** When Fable's week is at least 90% used and the Codex or agy Gemini week is under 75% used, the Companion offers to send your task there. Press `h` or **Accept**. It only publishes a task note. It needs the Claude limits meter (macOS, opt-in).

## Invite a teammate

Open **Bridge** in the Companion and press **Copy invite**. On the classic cards, press `T`, then `c`. This copies the roster. For a verified session it adds the folder, room id and steps to reach you, so share it with care. It does not start an agent.

1. Start the new agent in that folder, on the same machine and user. For a fresh Codex: `CSR_BRIDGE_INDEPENDENT=1 codex`, with trusted Bridge hooks.
2. In that agent, run `csr-engine companion bridge status --json`. The room id must match.
3. Confirm with `csr-engine companion bridge join --provider codex --session "${CODEX_THREAD_ID:?}" --independent`. Both `joined` and `independent` must be true.
4. Run `csr-engine companion bridge team`, send an `ask` with `csr_bridge_publish`, and agree who owns each edit.

## Read the Bridge page

![The Bridge page with invented data: Claude Code leads and is marked You are here; Codex and agy hang under it, each with a subagent; below, the load balancer and the room’s activity](images/pane/panel-bridge.webp)

- **Room threads:** grouped bubbles, vendor icons, dated events and folded file edits.
- **The team:** the lead is on top. **You are here** marks your window. A worker or a subagent hangs under the session that started it. **Org** shows the team as a tree, **Graph** as a net.
- **A card for each session:** its task, model, state, progress and last note. States include `working`, `idle`, `compacting`, `muted`, `ready` and `lost`. The one picked for the next ask shows `next: <task>`. Click a card for details, and to mute that session for an hour.
- **What waits:** a question for you or a hand-off offer stands above the team.
- **Load balancer:** the model for architect calls, the model for worker calls, and what each plan has left. A plan has room when 25% or more is left and it lasts to its reset. Of those, the plan that resets first gets the work. A pick stays until its weekly reset, unless its quota runs out first. The lead's prompt names both picks. A model marked "asks you first" starts only after your approval. **Use <lane>** prepares the next ready task in the verified lead’s prompt. **Today** counts the models that helpers started with.
- **Room activity:** the notes, in the groups **For you**, **Now** and **Earlier**.

The classic cards show the same room in another form:

![The Bridge page on the classic cards: Claude Code as lead and “you are here” on top, Codex and agy under it, the load balancer, the tasks and the earlier notes](images/pane/bridge.webp)

## Identify a session in the room

The top line of the Companion shows the session's name, how full its context is, and who is in the room. Press `N` for **Where the work stands**, or `T` for the team. See [The Companion pane](#/docs/companion).

The same list is available from a terminal. It changes nothing:

```bash
csr-engine companion bridge team
csr-engine companion bridge team --json    # also --cwd <folder> and --session <id>
```

A name comes from the first source that has one:

| Agent | Source | Fallback |
|-------|--------|----------|
| Claude Code | Session registry (`/rename` updates it), then the transcript title, then a given work name | `claude-` and the first 4 characters of the id |
| Codex | `thread_name` in `~/.codex/session_index.jsonl`, then a given work name | `codex-` and the last 4 characters |
| agy | agy's conversation title or agent name, then a given work name | `neon-` and the first 4 characters |

A worker run shows as `worker`, named by its run label.

## Configure a managed worker

The Bridge can start and watch worker runs on lanes that you define. A new `bridge.toml` has no lanes, so define one first. Setup, or `bridge on`, writes the file and a plain kit in `bridge-kits/plain/`, both in `~/.claude-self-reflect/csr-companion/`.

```toml
# delete the "lanes = {}" line first
[kits.plain]
rules = "/Users/<you>/.claude-self-reflect/csr-companion/bridge-kits/plain/RULES.md"
kickoff = "/Users/<you>/.claude-self-reflect/csr-companion/bridge-kits/plain/KICKOFF.md"
studio = "none"

[lanes.sol]
provider = "codex"
binary = "codex"
model = "<sol-model>"
effort = "medium"        # "medium" (default) or "high"
gates = ["codex"]
kit = "plain"
max_live = 1
```

An unnamed `csr-engine companion bridge run --brief FILE --worktree PATH` ranks configured, consented plan lanes for the task’s role, preferring eligible weekly allowance. A named lane is an explicit choice. Design, capacity and quota gates still apply. If all compatible lanes are blocked, the run is refused. `csr-engine companion bridge config check` prints each setting and the line it came from.

**Limits a run obeys:**

- At most 3 live runs (`max_live_runs`), and each lane's `max_live`.
- A run stops when it loops, repeats output, or passes its input or quota budget.
- Rework on one task stops after 2 rounds, and the lead gets a blocker.
- A gate refuses a launch when a week is below its floor: Claude 15%, Codex 10%, Gemini 25%, agy Claude and GPT 15%. A reading older than an hour does not count.

**Safety:**

- The command guard checks managed workers’ `Bash` calls in Claude Code and Codex and `run_command` calls in agy. Other tools fall outside this guard. Codex requires a trusted hook by default. `allow_unguarded` can waive this for ordinary lanes. Architecture lanes always require it.
- A worker on agy starts only when agy is signed in and online. In its commands, `open` and `xdg-open` do nothing, so no sign-in page can appear.
- Run folders go in `<repo>/.csr/bridge-runs/`, which Self-Reflect adds to `.git/info/exclude`.
- A repository can override values in `.csr/bridge.toml`. It cannot add `recipes`.

### Approve one architecture design

For a hard architecture decision, you can allow one Astra attempt. Set up a guarded Codex lane with an explicit Astra model and an absolute path to `codex`. Use a clean git worktree, and keep the Codex and approval folders outside it.

1. Request the design through the lane. The Bridge pauses and prints a command.
2. In your own terminal, run `csr-engine companion bridge approve-architecture <digest> --room <room>`. Check the details and type `APPROVE`.
3. Retry the same launch within 15 minutes. A changed task or a resume needs a new approval.

The approval covers the managed launch only. Another process under your account can still change your files.

### bridge.toml

| Table | What it sets |
|-------|--------------|
| top level | `schema` (1) and `lanes` |
| `[defaults]` | `timezone`, `watch_poll_secs`, `auto_handoff` (default `true`), `auto_handoff_margin_pct` (default `5`) |
| `[safety]` | `forbid_args`, `forbid_grants`, `deny`, `agy_workdir_without_env`, `one_implementer_per_worktree`, `stop_only_own_pid`, `max_live_runs`, `loop_guard` (`output_tokens` 32,000, `input_tokens` 150,000, `repeated_lines` 20) |
| `[api]` | `api_key_env_file`, `api_key_var`, used when the Keychain has no key |
| `[gates.<name>]` | A reading, credit, command or builder disk space gate |
| `[kits.<name>]` | `rules`, `kickoff`, `studio` (`"none"` or `"builder"`) |
| `[lanes.<name>]` | `provider` (`codex`, `agy` or `claude`), `binary`, `model`, `gates`, `kit`, `max_live`, and optional `billing`, `cap_usd`, `advisor`, `api_key_env_file`, `api_key_var`, `job`, `effort`, `sandbox`, `args`, `env_unset`, `budget`, `builder`, `grants`, `loop_guard`, `allow_unguarded` |

Unknown keys are rejected.

### API lanes

A Claude lane with `billing = "api"` spends your Anthropic API credit, not your Claude plan. Run `csr-engine companion api setup` once. It checks your key, stores it in the Keychain (service `csr-anthropic-api`), records the credit you added (`--credit 200 --since 2026-12-05`) and adds a disabled example lane. To keep the key in a file, use `--key-from-env-file <path> --var <name> --no-keychain`. The key must belong to a workspace.

```toml
[gates.api-credit]
kind = "credit"          # credit less what was spent and what running workers may spend
min_left_usd = 5

[lanes.api-sonnet]
provider = "claude"
billing = "api"          # default "plan"
cap_usd = 5              # required: the most one run may spend
model = "claude-sonnet-5-5"
advisor = "claude-opus-5-5"   # "none" turns it off
gates = ["api-credit"]
binary = "claude"
kit = "plain"
max_live = 1
```

- An API worker runs `claude --bare -p`. That skips hooks, so no command guard runs. Claude Code enforces the lane's `grants` as permissions.
- The key goes only into the worker's environment. It is never put in a command line, file or log.
- Each run adds a row to `ledger.jsonl` in `$API_LANES_HOME`, else `~/.agents/api-lanes`. The Usage card and the Bridge read it.
- An API worker never holds the lead.
- `csr-engine companion bridge run <lane> --brief FILE --dry` counts the input tokens, shows the first turn's cost and the cap, and starts nothing.

**Console balance.** `csr-engine companion api setup --console` asks for your Claude Console `sessionKey` cookie and the organization (`--org`), and keeps the cookie in the Keychain (service `csr-anthropic-console`). The daemon reads the balance at most every 10 minutes. It uses a Console page, not a documented API. `CSR_CONSOLE_BALANCE=off` stops it.

## Where to go next

- [See the recipient and the pending note in the Companion](#/docs/companion).

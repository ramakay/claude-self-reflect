---
title: What's new in 10.1
---

## 10.1.5

- **Read the room.** Run `csr-engine companion bridge feed` for recent decisions, questions, replies and run changes. Add `--since`, `--limit` or `--json` to narrow or export the feed. Direct replies settle only their linked ask, numbered replies from other sessions settle their question in the same run, and thread replies still count when the parent falls outside the feed window.
- **Wake a verified pane.** Your coding agents can request a wake for an addressed note. Claude Code, Codex CLI and agy can receive its pointer in a verified idle, unfocused herdr pane.
- **Use an idle Codex reading.** After restarting the daemon on 10.1.5, enable the idle Codex baseline by setting `group = "Codex"` on the lane’s pre-launch command gate in `bridge.toml` (for example, `[gates.codex-quota]`).
- **Keep your place in Companion.** An open popup or sheet stays open if its row disappears or the room briefly shows no data. A popup keeps showing the item you opened, even when another row has the same label. While a new item animates into view, a click acts on the row under the pointer.
- **New-session help.** A fresh Codex or agy session keeps its new-session help when a peer already has turns.
- **Keep images out of new mirror writes.** Recognized images become markers before secret scrubbing. Use `CSR_MIRROR_KEEP_IMAGES=1` to keep them. Older copies retain their images.
- **Keep recall responsive.** The daemon can warm the serving index during recent activity, and recall can use more selective keyword queries on large corpora. The recall ranker stays the same, with no claimed change in recall quality.

See the [Changelog](#/docs/changelog) for the full 10.1.5 notes and configuration switches.

## 10.1.4

- **Held masthead session names and Where the work stands.** Sessions without an explicit rename get a short (2 to 4 word) display name from the dreamer's existing look with no extra model call. A new name replaces the held one only when it changes more than half of the words, two consecutive looks agree on it, and those looks are at least 30 minutes apart and at least 30 minutes after the shown name. Tap the masthead name or press `N` to open **Where the work stands** (Done, Now, Next, Blocked, session cost and value in input-price tokens with unknown costs marked `unknown`, and share of Claude's week). See [The Companion pane](#/docs/companion).
- **API lanes, `companion api setup`, and the API row on Home.** Run headless Claude workers on Anthropic API credit (`billing = "api"`, `cap_usd`, `kind = "credit"` gate) with free prompt sizing (`csr-engine companion bridge run <api-lane> --brief FILE --dry`), Keychain and Console balance setup (`csr-engine companion api setup`, plus `--console`), one unified Claude capacity line (`Claude models: plan … · agy … · API …`), an **API lanes** block at the top of the Usage card, and an API row on the Home meters when the card has room.
- **Per-vendor worker counts on headers.** The larger masthead (22.5 pt full rows, 17 pt small rows, 12.5 pt short-pane header) and both Bridge headers count live workers by vendor (`Claude 0 · Codex 1 · API 1 · agy 0`, or `API off` in the masthead when unconfigured), counting active subagents under their own vendor and interactive sessions as peers.
- **Bridge lead elections.** The release includes lead eligibility and lease policies. Managed headless lead seats are disabled. Inspect candidates with `csr-engine companion bridge lead elect --stats`. See [The Bridge](#/docs/bridge).
- **Silent faults in Needs you.** Once a minute, local checks inspect daemon logs and usage feeds (with no model calls or network requests) and place silent faults first in **Needs you**: 5 or more daemon `WARN` or `ERROR` lines in 30 minutes (`Run: csr-engine status --deep`), or stale/missing feeds (`Reopen the pane.`).
- **Bridge database integrity and read-only sandbox access.** Bridge opens preserve SQLite process locks, repeated I/O or integrity errors block writes, the daemon keeps 24 verified hourly snapshots for startup recovery while quarantining damaged files, and read-only commands (`status`, `ps`, `team`, `lead elect`, `brief`) open `bridge.db` read-only or from a private snapshot under write-denied sandboxes.

See [CLI Reference](#/docs/cli) for new flags and [Changelog](#/docs/changelog) for the full 10.1.4 notes.

## 10.1.3

- **The Bridge is on by default.** Claude Code, Codex and Antigravity pass short notes to each other through one local store. Setup shows a 3-line notice: what the Bridge shares, the disclosed agents’ integration destinations, and how to turn it off. `csr-engine companion bridge off` or `CSR_NO_BRIDGE=1` turns it off. An upgrade keeps the answer you gave. See [The Bridge](#/docs/bridge).
- **Room brief.** An eligible enrolled session can receive the brief once. A solo room can suppress it.
- **Lead.** An eligible lead appears at the root of the map. A room can be vacant or have no eligible candidate.
- **Teams and load balancer.** The Bridge page groups nodes under `<task title> · led by <lead>` and shows who leads, the hand-off setting, how much of each vendor's week is left, and the lane each run went to.
- **Pane header.** The name row opens work status. The team row or `T` opens Team. See [Who is in the room](#/docs/bridge).
- **Usage.** Your coding agents show available vendor readings. Missing or stale readings can be unknown.
- **Dreams flow again.** Dreams run again after ignored dreams, and the Dreams page shows a learn score: what became of each reader's dreams over 7 and 30 days.
- **"You should know" watch (opt-in).** Set `ysk_watch` and CSR sees Claude Code's "You should know" notes per session and keeps the ones forwarded to it. Off by default. `CSR_NO_YSK_WATCH=1` stops it.
- **Limit columns.** The chart uses the windows available for each installed vendor. Some readings require opt-in.
- **Codex and agy sessions in the mirror.** Your coding agents can read captured Codex, agy and Claude Code turns from a scrubbed mirror.

10.1.0 is the first public 10.x release. It upgrades from 9.5.8 and replaces it. Self-Reflect stays one Rust binary, `csr-engine`, with no Python, Docker or Qdrant. To upgrade, see [Upgrading](#/docs/upgrading).

## Context on arrival

- **Opening recap (Claude Code only).** SessionStart can assemble a paragraph from evidence. Shorter fallback lines remain available.
- **Learnt line (Claude Code only).** A separate line at startup or resume names what CSR stored for the previous session: memory notes, `csr_resolve` verdicts you confirmed, and anchors a commit retired. Each clause carries a receipt, and there is no line when there is no evidence. `CSR_NO_LEARNT=1` turns it off.
- **Compact receipts (prototype).** A compact leaves pointers to the turns it replaced, with `csr_transcript` slice calls to read them back. `CSR_NO_COMPACT_POINTER=1` turns the pointer off.

## Dreaming and witness anchors

- CodeWitness checks anchored spans against git history. Six hours is the daemon’s configurable baseline. Idle, floor and deferral rules affect when checks run.

## More sources

- Your coding agents can search imported conversation sources. The registry supplies coverage metadata separately.
- `csr_transcript` and `csr-engine transcript` read available session history. The base router has 16 MCP tools, with additional Bridge and measurement registrations behind their gates.

## Code map

- A live map of definitions in supported source files in the repos your sessions work in, per worktree. `csr_search_by_file` and `csr_code_graph` use it, so they answer for code no conversation touched.

## Provenance and self-contamination guard

- The importer filters recognized CSR output. Retrieval can demote detected echoes. CSR no longer embeds its own MCP tool calls, their results, or hook-injected blocks.

## Companion plugin

- A pane beside the session. The companion now runs inside the engine (`csr-engine companion serve`); no Node, TypeScript or Python runs at run time. See [Choose your view](#/docs/companion-views).
- `csr-engine setup` also registers the MCP server with Codex when the `codex` CLI is on `PATH`.

## Installer

- `csr-engine setup` repoints the MCP registration on upgrade, and the installers report when another `csr-engine` is still in use.

---

See the [full changelog](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md) for release history, performance notes and limitations.

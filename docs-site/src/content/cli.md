---
title: CLI Reference
---

## Commands

### Default (no args)
Starts MCP server (stdio mode).

### setup
One-shot: import + MCP registration + hook installation + the background daemon (a launchd agent on macOS; `CSR_NO_DAEMON=1` skips it) + the csr-companion plugin (written by this binary as a local marketplace and installed from it through Claude Code's plugin CLI; retry with `csr-engine companion plugin install`).
```bash
csr-engine setup
csr-engine setup --no-companion   # skip the plugin
```

### status
```bash
csr-engine status           # Full JSON (incl. "narratives" block: AI calls/tokens today + total)
csr-engine status --compact  # One-line for statusbar, e.g. "AI 3c/12.4k tok today" or "AI off"
csr-engine status --deep     # Force a fresh integrity check and exact provenance counts (slower on large DBs)
```

### hook
```bash
csr-engine hook install --apply  # Install all hooks
csr-engine hook session-start    # Run specific hook (called by Claude Code)
```

### daemon
Background enrichment for Layer 3 AI narratives, and the dreams. `csr-engine setup` installs it as a launchd agent on macOS.
```bash
csr-engine daemon --batch-size 10 --no-ai
```

### eval
```bash
csr-engine eval                   # Quick (6 checks)
csr-engine eval --full            # Full (24 results plus a census line)
csr-engine eval --continuity-live # Live continuity probe vs the real index
```

### telemetry
Ops dashboard: hook latency percentiles, startup timings, enrichment health.
```bash
csr-engine telemetry              # Text report
csr-engine telemetry --since 7d   # Window: 30m|24h|7d|all
csr-engine telemetry --json       # Machine-readable
csr-engine telemetry --tui        # Live ratatui dashboard
```

### codemap
Live code map: a per-worktree map of definitions in supported source files in your repos, so CSR can answer for code no conversation touched. Off with `CSR_NO_CODEMAP=1`.
```bash
csr-engine codemap add <path>             # Register a repo (any path inside it) and list its worktrees
csr-engine codemap remove <path>          # Stop mapping a repo: drops its views, keeps discovery from re-adding it
csr-engine codemap scan --repo <path>     # Map one repo's worktrees
csr-engine codemap scan --all             # Every registered repo plus the ones discovery finds
csr-engine codemap status [--json]        # Per repo and worktree: branch, head, files, dirty, untracked, age; totals
csr-engine codemap query <text> [--json] [--limit 20]   # Find a definition by name, signature or path
csr-engine codemap watch [--for <secs>]   # Run the daemon's freshness loop in the foreground and log each action
```
`query` shows which worktrees hold the same blob. `status` also lists the repos the map skips and why (`protected-folder: mapped by session only`, `idle > <N>h`, `cap <N>` or `CSR_NO_CODEMAP`).

`scan --session` and `drain` are what the hooks start for repos in macOS-protected folders; you rarely run them by hand. `scan --session` lets one scan enter the protected folder `--repo` is in, and `drain --repo <path>` rescans the queued edits of that repo and exits. The daemon never passes `--session`.

### quality
AST-based code quality analysis.
```bash
csr-engine quality src/main.rs
```

### companion bridge

| Command | What it does |
|---------|--------------|
| `csr-engine companion bridge on` / `off` | Turn the Bridge on or off |
| `csr-engine companion bridge status [--cwd <path>] [--json]` | Consent, kill switch, room, peers, item counts, `bridge.db` size |
| `csr-engine companion bridge team [--cwd <folder>] [--session <id>] [--json]` | List every session in the folder's room (read-only) |
| `csr-engine companion bridge brief [--session <provider:session>] [--json]` | Print the room brief a session receives at its first prompt (read-only) |
| `csr-engine companion bridge room add <folder>` | Give a folder outside git its own room |
| `csr-engine companion bridge room remove <folder>` | Stop treating a folder outside git as a room |
| `csr-engine companion bridge room list [--json]` | List named folders and their room IDs |
| `csr-engine companion bridge join --provider <claude\|codex\|agy> --session <id> [--cwd <repo>] [--pid <pid>] [--stream-json <path>]` | Enroll a running session by hand |
| `csr-engine companion bridge leave --session <id>` | Leave the Bridge and clear the session's waiting notes |
| `csr-engine companion bridge config check [--repo <path>]` | Print each Bridge setting and the file line it came from |
| `csr-engine companion bridge lead take [--force]` | Take the room lead and read the hand-off (subject to the 5-rung model gate) |
| `csr-engine companion bridge lead elect [--stats] [--json]` | Show the live lead candidate ranking or per-term outcome metrics (read-only) |
| `csr-engine companion bridge lead say "<text>"` | Send an ask to the room's current lead |
| `csr-engine companion bridge lead wake` | **Disabled since 10.1.4** (headless lead seats ship off at every entry point) |
| `csr-engine companion bridge run <lane> --brief <file> (--worktree <path> \| --new-worktree <branch> --from <sha> \| --dry) [--label <text>] [--budget <points>] [--lead <provider:session>]` | Start a worker run in a worktree, or size an API lane prompt with `--dry` |
| `csr-engine companion bridge resume <run> [--message <file> \| --text "<text>"]` | Send a follow-up prompt to a worker run |
| `csr-engine companion bridge ps [--json]` | List runs, live status, quota deltas, and subagents |
| `csr-engine companion bridge watch <run> [--until exit\|note\|ready]` | Wait for a worker run to exit, post a note, or write `ready-for-review.md` |
| `csr-engine companion bridge stop <run>` | Stop a live worker run after verifying its process identity |
| `csr-engine companion bridge steer <run> <file>` | Append a lead decision to the run brief |
| `csr-engine companion bridge answer <run> <number> <file>` | Reply to a numbered worker question |
| `csr-engine companion bridge grant <run> <grant>` | Add a checked run-local permission and resume the worker |
| `csr-engine companion bridge gate <names>...` | Evaluate the named budget, credit, or reading gates |
| `csr-engine companion bridge publish --kind <kind> --summary "<text>" [--data <json>] [--to <target>] [--wake] [--body <text> \| --body-file <file>] [--body-kind diff\|file\|transcript\|tool_output] [--caused-by <id>] [--event-key <key>] [--ttl-secs <n>]` | Publish a sanitized note from the current enrolled session |
| `csr-engine companion bridge pull [--kinds <list>] [--limit <n>] [--since-seq <seq>] [--since <unix>] [--before <unix>] [--thread <id>]` | List Bridge notes in the current session's room |
| `csr-engine companion bridge read <id> [--offset <n>]` | Read a Bridge note and its paged body |
| `csr-engine companion bridge ack <id>...` | Acknowledge Bridge notes for the current enrolled session |

### companion api

Set up an Anthropic API key for `billing = "api"` worker lanes, or set up Claude Console prepaid wallet polling:

```bash
csr-engine companion api setup
csr-engine companion api setup --credit 200 --since 2026-12-05
csr-engine companion api setup --key-from-env-file ~/.env --var ANTHROPIC_API_KEY --no-keychain
csr-engine companion api setup --console [--org <uuid-or-name>]
```

| Flag | What it does |
|------|--------------|
| `--credit <usd>` | Record the API credit you added in dollars |
| `--since <YYYY-MM-DD>` | Date the credit counts from (default: today; requires `--credit`) |
| `--key-from-env-file <path>` | Read the API key from an env file instead of prompting |
| `--var <name>` | Variable name in that file (default: `ANTHROPIC_API_KEY`; requires `--key-from-env-file`) |
| `--no-keychain` | Keep the key in the env file and record its path and variable in `bridge.toml` instead of storing in the Keychain (requires `--key-from-env-file`) |
| `--console` | Store a Claude Console `sessionKey` cookie (from a Billing-role member) in the Keychain (`csr-anthropic-console`) and pin an organization; conflicts with `--key-from-env-file`, `--var`, `--credit`, `--since`, `--no-keychain` |
| `--org <uuid-or-name>` | Pin the Console organization by UUID or exact name without prompting (requires `--console`) |

### companion reader

`csr-engine companion reader neon|host|status` chooses who reads the session for the companion: the host Claude model (default) or Neon, a Gemini model run through agy (session text then goes to Google through agy).

## Flags

| Flag | Description |
|------|-------------|
| `--db-path <path>` | SQLite database file (global; default `~/.claude-self-reflect/csr-engine.db`) |
| `--projects-dir <path>` | Claude projects directory (global) |
| `--import` | Import conversations |
| `--enrich` | Backfill enrichment |
| `--watch` | Watch for new conversations |
| `--version` | Print version |

## Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| CSR_NARRATIVE_MODEL | (none) | Override AI narrative model (chain: this → `haiku` → CLI default) |
| CSR_NO_AI_NARRATIVES | (none) | Set to `1` to disable AI narratives |
| CSR_NO_CODEMAP | (none) | Set to `1` to turn the code map off. See [Configuration](#/docs/configuration) for the other `CSR_CODEMAP_*` variables |

## Data Locations

| Path | Contents |
|------|----------|
| ~/.claude-self-reflect/csr-engine.db | SQLite database |
| ~/.claude-self-reflect/index-v3/ | HNSW cache |
| ~/.claude-self-reflect/hook-timing.log | Hook performance |
| ~/.local/bin/csr-engine | Binary |

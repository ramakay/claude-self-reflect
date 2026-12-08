---
title: Privacy & Security
---

## Local by Default

The timing log holds timing, counts, sizes and scores. Each prompt detail holds only its character count and a salted 8-hex hash, never prompt text. The salt stays in a local `0600` file. At daemon startup, a one-time scrub removes prompt and old session-start previews from the current and rotated logs. For old prompt entries, the count and hash cover only the saved preview; if the salt is unusable, the scrub writes only the count. New prompt detail lines are omitted if the salt is unusable. Set `CSR_NO_TIMING_DETAIL=1` where Claude Code starts to turn off prompt detail lines; timing lines stay on.

| Component | Cloud? |
|-----------|--------|
| Conversation source | Local Claude Code logs, Codex rollouts or agy SQLite records |
| Embeddings | Local, FastEmbed |
| Vector search | Local HNSW or a memory-mapped USearch generation |
| Storage | Local, SQLite |
| MCP server | Local, stdio |
| Bridge notes | Local SQLite. A note that reaches an agent is read by that agent's model |

Your coding agents search locally. The engine records local telemetry. The documentation site separately embeds a GoatCounter page-view script. The table below identifies remote requests and their controls.

## Consent-Gated Activation

The installer can download the binary without activation. `CSR_AUTO_SETUP=1` requests unattended setup. An npm upgrade on macOS can restart an already-loaded daemon. See [Installation](#/docs/installation) for `CSR_SKIP_SETUP` and first-run behavior.

## Code Map

The code map stores repository metadata in SQLite. Its traversal guards avoid designated sensitive locations. `CSR_NO_CODEMAP=1` disables code mapping.

## Network and model use

| Caller | What is sent | Recipient | Credential or payer | When enabled | How to stop it | Source receipt |
|---|---|---|---|---|---|---|
| Installer | Release metadata and binary download request | GitHub or configured release mirror | No model account | During online installation | Supply local tarball and checksums | `scripts/install.sh:11–29` |
| Embedding model | Model artifact request on cache miss | Hugging Face model host | No model inference charge | On first model load | Use a populated local cache | `embeddings/mod.rs:220–257` |
| Session briefing | Selected project episodes | Claude via headless CLI | CLI login or inherited provider credentials | Eligible Claude Code SessionStart | `CSR_NO_AI_NARRATIVES=1` | `hooks/session_briefing.rs:32–43` |
| Narratives and session stories | Selected session material or summary | Claude via headless CLI | CLI login or inherited credentials | Eligible sessions. Compaction rewrites require opt-in | `CSR_NO_AI_NARRATIVES=1` | `narrative.rs:12–44, hooks/session_end.rs:114` |
| Ratification | Eligible conversation evidence | Claude via headless CLI | CLI credentials | Eligible daemon queue, paced | `CSR_NO_RATIFICATION=1` or `CSR_NO_AI_NARRATIVES=1` | `daemon/ratification.rs:34–38, daemon/ratification_pace.rs:86` |
| Nightly model threads | Eligible episodes and planning evidence | Claude via headless CLI | CLI login or inherited credentials | Claude Code only, opt in | Leave `CSR_DREAM_THREADS` unset or disable dreaming | `dream/threads.rs:120–159` |
| Strategy, backfill and journal report | Candidate evidence or headline prompt | Claude via headless CLI | CLI credentials | Invoked by command | Skip model stage or set `CSR_NO_AI_NARRATIVES=1` | `dream/threads.rs:120, narrative.rs:12` |
| Batch narrator | Conversation material in a batch | Anthropic API | Configured API key | With usable key and batching enabled | Remove key from daemon and MCP server. `daemon --no-ai` disables daemon batching | `daemon/mod.rs:364–388` |
| Live what-if look | Session fork and prepared brief | Host model via Claude Code | Host session account | Claude Code only, enabled with companion unless disabled | Dreams off in `/config` or `CSR_NO_DREAMING=1` in host | `companion/app/dreamer/look.rs:371–418,610` |
| Neon reader | Scrubbed evidence packet | Google Gemini via agy | Configured agy account | Opt in | Set `CSR_NO_NEON=1` or select `companion reader host` | `companion/neon/mod.rs:14–37` |
| Bridge delivery | Addressed notes, including permitted excerpts, diffs and tool output | Receiving Claude Code, Codex or agy model provider | Recipient session credentials | First setup defaults on for disclosed vendors. Prior refusal persists | `CSR_NO_BRIDGE=1` or `companion bridge off` | `setup_consent.rs:417,497–502, bridge/claude.rs:8` |
| Managed native workers | Kickoff, brief and worker session context | Selected native CLI provider | Selected worker account | Explicit lane run | Skip the lane run | `bridge/launch.rs:783–804` |
| API workers and sizing | Brief and kickoff. Dry sizing sends prompt text for token counting | Anthropic API | Lane API key. Token counting is free | Explicit API lane run or dry sizing | Skip API lane and remote sizing | `bridge/api_lane.rs:1, bridge/dry_run.rs:17–38` |
| API limits probe | Credential check with a fixed greeting, then a one-output-token limits probe | Anthropic count_tokens and Messages APIs | Configured API key | Explicit API setup | Skip the probe | `companion/api_setup.rs:130–133,288–291`, `bridge/api_limits.rs:87–89` |
| Claude limits | OAuth credential and usage request | Anthropic usage endpoint | Authorized macOS login for the account lookup | Opt in | `CSR_NO_CLAUDE_QUOTA=1` | `companion/claude_quota.rs:13–38` |
| agy usage and credits | Usage and credits requests | agy account service | Logged-in agy account | When installed and signed in | `CSR_NO_AGY=1` | `companion/agy.rs:33–38,277` |
| Organization cost and limits | Organization cost and spend-limit requests | Anthropic Admin API | Configured admin key | With authorized key | `CSR_ADMIN_COST=off` | `companion/admin_cost.rs:31–32,517–519` |
| Console balance | Organization and billing requests | Anthropic Console | Configured Console session cookie | Opt in through API setup | `CSR_CONSOLE_BALANCE=off` | `companion/console_balance.rs:32–35,237,439–441` |
| Backup shipping | Verified snapshot files given to configured command | Destination chosen by operator | Operator’s transport credentials | Only with a shipping command | Remove `ship_command` | `nightly_backup/mod.rs:32–59,221–224` |
| Remote builder and recipe | Selected worktree files, build commands and artifact requests | Configured builder host | Operator’s SSH credentials | Explicit remote build, commit or recipe | Skip those commands | `bridge/builder.rs:26,283–296`, `bridge/gates.rs:46`, `bridge/recipe.rs:154` |
| Docs page views | Page-view request from browser | GoatCounter | Site counter, no model account | On docs pages when script loads | Block the counter in the browser | `docs-site/index.html:22–24` |

Headless CLI calls inherit their process environment. Depending on the caller, a configured API key, credential helper or cloud-provider setting can determine which account pays. Inspect the credentials of the daemon, host or worker that starts the call.

Changing a daemon setting requires updating its environment. See [The Bridge](#/docs/bridge) for vendor consent and [Installation](#/docs/installation) for setup and removal.

## Data

Preview removal before deleting anything. The database contains imported work and saved reflections. The mirror may hold the last copy of a transcript. Standard removal retains both. Purging the data directory and purging the mirror are separate choices.
```bash
csr-engine uninstall --dry-run
```

Source conversations never modified.

## Security

- The MCP server speaks stdio and opens no port
- The journal binds to loopback. It defaults to port 7373 and can select another port. `CSR_JOURNAL_PORT` sets the port and `CSR_NO_JOURNAL_SERVER=1` disables the server.
- No code execution from search results
- Read-only access to conversations
- The scrubber replaces recognized credential patterns with markers. `CSR_NO_SECRET_SCRUB=1` disables it.
- The scrubber removes recognized, complete `<private>...</private>` spans within processed text.
- The transcript mirror (scrubbed, compressed copies of your transcripts) lives under `~/.claude-self-reflect/mirror/` with directories at `0700` and files at `0600`. `CSR_NO_MIRROR=1` turns it off
- Bridge notes are stored in a local database. Disabling the Bridge retains it. Retained snapshots and configured exports can contain earlier copies.

# Check what leaves your machine and who pays

Find the caller, the material it sends and the account it uses. Choose where to disable it.

**Works in** Claude Code and Codex for local search, agy for known or enrolled projects, and all three for Bridge delivery. Automatic briefings, nightly model threads and live companion looks are Claude Code only.

## What stays on your machine?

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

The code map stores repository metadata in SQLite. Its traversal guards avoid designated sensitive locations. `CSR_NO_CODEMAP=1` disables code mapping.

## Choose when setup activates integrations

The installer can download the binary without activation. `CSR_AUTO_SETUP=1` requests unattended setup. An npm upgrade on macOS can restart an already-loaded daemon. See [Installation](#/docs/installation) for `CSR_SKIP_SETUP` and first-run behavior.

## Which caller sends data, who pays and how do I stop it?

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

## Check live companion looks

**Works in** Claude Code for automatic live looks.

With Dreams enabled, the companion can ask the host model a question about the current session. The first scheduled look can run after six main-session steps in a new chapter. A finished background agent can also trigger a look. An open note, an unattended session, a spent chapter or the budget can hold it back.

The host reader sees the conversation and a brief containing selected files, changes, corrections and previous dreams. The optional Neon reader receives a prepared evidence packet through agy. The dream log keeps the brief. A compaction can discard the answer after the model has spent tokens.

The host budget estimates the next look from the last look or step. Without a Neon seat, its allowance is one token per ten Claude tokens spent in the session. A request has no token ceiling and can exceed that estimate. The next look waits for the share to recover. A failed fork is charged at its estimated usage.

Turn Dreams off in `/config` to stop new companion looks. A look already running can finish. Set `CSR_NO_DREAMING=1` before starting Claude Code to stop looks in that host. To stop the daemon’s dream cycle too, run setup with the variable set so the managed daemon inherits it. `CSR_NO_AI_NARRATIVES=1` controls host CLI narrative calls separately.

The **You should know** plugin can receive selected prior-session facts on its proposal request. Turning Dreams off in `/config` or setting `CSR_NO_DREAMING=1` leaves those additions enabled. Only `CSR_NO_YSK_BRIEF=1` stops them.

## Inspect the mirror before removing data

Preview removal before deleting anything. The database contains imported work and saved reflections. The mirror may hold the last copy of a transcript. Standard removal retains both. Purging the data directory and purging the mirror are separate choices.
```bash
csr-engine uninstall --dry-run
```

The importer leaves source conversations in place. `--purge` removes the database and its indexed fallback. `--purge-mirror` also removes the retained transcript copy. [Preview the exact removal level](#/docs/installation#preview-removal).

## Check how private text is handled

- The MCP server speaks stdio and opens no port
- The journal binds to loopback. It defaults to port 7373 and can select another port. `CSR_JOURNAL_PORT` sets the port and `CSR_NO_JOURNAL_SERVER=1` disables the server.
- No code execution from search results
- Read-only access to conversations
- The scrubber replaces recognized credential patterns with markers. `CSR_NO_SECRET_SCRUB=1` disables it.
- The scrubber removes recognized, complete `<private>...</private>` spans within processed text.
- The transcript mirror (scrubbed, compressed copies of your transcripts) lives under `~/.claude-self-reflect/mirror/` with directories at `0700` and files at `0600`. `CSR_NO_MIRROR=1` turns it off
- Bridge notes are stored in a local database. Disabling the Bridge retains it. Retained snapshots and configured exports can contain earlier copies.

A private span split across mirror records can leave text visible. The companion’s own data directories use `0700` permissions and its files use `0600`. The loopback journal requires a CSRF token for POST requests.

## Inspect the local journal

Open `http://127.0.0.1:7373/` if the journal is using its default port. Check the configured port if it is serving elsewhere.

- **Home:** the week's dreams.
- **`/board`:** open items at a glance. **`/corrections`:** your corrections over time.
- **`/dream/{id}`:** the code's shape before and after, as an AST diff.
- **Act in the browser:** resolve or dismiss a git-check dream.
- **Scripting:** `/api/dreams` (JSON) and `/healthz`.

## Where to go next

- [Choose install settings](#/docs/installation) to review consent and daemon settings before activating a caller.

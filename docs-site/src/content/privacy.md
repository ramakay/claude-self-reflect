# Privacy and remote calls

Search runs on your machine, and this page lists what crosses the network, who pays for it and how to stop it.

## What stays on your machine

- **Search.** Import, indexing and search run on your machine. After the search models are on disk, they need no network. Your coding agent still talks to its own model. See [how we tested it](#/docs/privacy#how-we-tested-search-offline).
- **Offline readiness.** Run `csr-engine status` to check the model files needed for import and search with your settings and whether the message index can answer. It verifies pinned model digests and checks that MiniLM loads from its local cache. Setup fetches missing models while online, and the index builder picks the embedding model from your prompts. `csr-engine recall "<question>"` can search the built message index without a network connection.
- **Your history.** The database, the message index and the compressed transcript copies are local files. The MCP server speaks over stdio and opens no port.
- **Bridge notes.** They sit in a local database. A note that reaches an agent is read by that agent's model.
- **The briefing label.** A briefing that a model wrote starts with `[briefing: model-derived, trust=…]`: model output, with its trust level.
- **The timing log.** It holds timing, counts, sizes and scores. For each prompt it keeps a character count and a salted hash, never the text. `CSR_NO_TIMING_DETAIL=1` turns off the prompt lines.
- **The code map.** It stores facts about your repositories in the local database. `CSR_NO_CODEMAP=1` turns it off.

## What crosses the network

![The calls that leave your machine, grouped as once, on by default, and only if you turn them on, with the switch for each. Import, indexing and search stay local.](images/diagrams/network.svg)

Local search and memory hooks are on by default in all three agents. Recall and opening recaps add relevant stored text to your agent’s context without a separate model request. Confirmed edits are stored locally. Turn off Codex and agy memory with `csr-engine setup --host-memory off`.

## Who calls, and how to stop each one

| Who asks | What is sent | To whom | Whose account | Default | Off switch |
|---|---|---|---|---|---|
| Installer | Release lookup and download request | GitHub, or your mirror | None | When you install online | Install from a file (`CSR_TARBALL`). For npm, `CSR_SKIP_BINARY_DOWNLOAD=1` |
| Search models | Requests for model files: about 960 MB on a Mac with a supported GPU, about 360 MB elsewhere, more for other languages ([full table](#/docs/installation#what-the-first-run-downloads)) | Hugging Face | None | During setup and when builds need missing files | `CSR_MESSAGE_PARTS=0` for the message search models. The small model is fetched once |
| Session briefings and stories | Selected session material | Claude, through the `claude` command | Your Claude login or key | On, in Claude Code | `CSR_NO_AI_NARRATIVES=1` |
| Checks on what you accepted | Conversation evidence | Claude | Your Claude login or key | On, in the daemon | `CSR_NO_RATIFICATION=1` |
| Claude Code what-if | Session and prepared brief | Anthropic through Claude Code | Your Claude plan | On unless you declined Dreams at setup | Dreams in `/config` or `CSR_NO_DREAMING=1` |
| Codex what-if | Scrubbed session text and earlier questions | OpenAI through Codex | Your ChatGPT plan | On unless you declined Dreams at setup | Dreams page, `csr-engine setup --what-if codex off`, or `CSR_NO_DREAMING=1` |
| agy what-if | Scrubbed session text and earlier questions | Google through agy | Your Google plan | On unless you declined Dreams at setup | Dreams page, `csr-engine setup --what-if agy off`, or `CSR_NO_DREAMING=1` |
| A dream that goes to your agent | The dream's question, title and text | That agent's model | That agent's account | On, with the Bridge; also with the next terminal message | `csr-engine setup --dreams-to-agent off`, the **Auto** switch on the Duck card, or `CSR_DUCK_AUTO_REVIEW=0` |
| Judging an agent's reply to a dream you sent it | The dream and the agent's reply | [The Neon reader](#/docs/how-the-companion-thinks#the-neon-reader) if on, else your session's model | That reader's account | On with Dreams | `CSR_NO_DREAM_VERDICT=1` |
| Codex compaction | A compact request. The note can include requests, rules, paused work, open steps, goals, files and commits | Codex’s model | Your Codex account | Ask needs the full Bridge Stop hook. Local or Bridge SessionStart can add a note | Run `csr-engine companion bridge codex-compact set off` first. It removes only Self-Reflect’s unchanged Auto line. New threads load the change. Then export `CSR_NO_CODEX_COMPACT=1` to stop notes too |
| Facts added to "You should know", a part of Claude Code | Changed code, your rules and corrections, earlier lines | The model Claude Code uses for it | Your Claude account | On when "You should know" runs | `CSR_NO_YSK_BRIEF=1`. Turning Dreams off does not stop it |
| agy usage meter | Usage and credit requests, about every 5 minutes. Signed out, it asks less often and never opens a sign-in page | agy account service | Your agy account | On when you have used agy, version 1.5.22 or later | `CSR_NO_AGY=1` |
| Bridge notes | Notes, which can hold diffs, file contents and tool output | The receiving agent's vendor | The recipient's account | On, if you keep the setup default | `csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1` |
| Goals for the lead and the window last used | Up to four goals of the repository, and a pointer typed into an idle pane | That agent's model | That agent's account | On, with the Bridge | `CSR_GOAL_DELIVERY=0` |
| Bridge wake for a note | A pull-by-ID pointer asking the agent to answer the sender for a peer ask or task | That agent's model | That agent's quota | On for addressed asks and tasks, with the Bridge | `csr-engine companion bridge wake off` or `CSR_BRIDGE_AUTO_WAKE=0` |
| Nightly threads | Past sessions and plans | Claude, or your own `CSR_NIGHT_ACTOR_CMD` | Yours | Off | Leave `CSR_DREAM_THREADS` unset |
| Dream strategy, backfill and journal report commands | Evidence or a headline prompt | Claude | Your Claude login or key | Only when you run them | `CSR_NO_AI_NARRATIVES=1` |
| Batch narratives | Conversation material | Anthropic API | Your API key | Off without a key in the daemon's environment | Remove the key, or run `csr-engine daemon --no-ai` |
| Neon reader | Scrubbed session text | Google Gemini through agy, plus readers you allow | Your agy account, or that reader's | Off | `csr-engine companion reader host`, or `CSR_NO_NEON=1` |
| Gemma model | Request for model files | Hugging Face | None | Off | Leave `CSR_GEMMA_DIMS` unset |
| Claude limits meter | Your login token and a usage request | Anthropic | Your Claude account | Off until you say yes (macOS) | `CSR_NO_CLAUDE_QUOTA=1` |
| API cost and balance meters | Cost, limit and billing requests | Anthropic Admin API or Console | Your admin key or Console cookie | Off until you add one | `CSR_ADMIN_COST=off`, `CSR_CONSOLE_BALANCE=off` |
| API setup and dry runs | A key check, a 1-token call, and prompt text for counting | Anthropic API | Your API key | Only when you run them | Do not run them |
| Worker runs | The brief and the worker's session | The lane's vendor | The lane's account or key | Only when you run a lane | Do not run it |
| Backup shipping | Verified snapshot files | Where your command sends them | Your credentials | Off | Remove `ship_command` |
| Remote builds | Worktree files, git pushes and build commands | Your builder host | Your SSH credentials | Only when you run them | Do not run them |
| These docs pages | A page view from your browser | GoatCounter | None | When the page loads | Block the counter in your browser |

- The Neon reader takes other readers only after you run `csr-engine companion reader allow`. `csr-engine companion reader clear-failover` removes them.
- A Bridge wake can start a turn with nobody watching, under the permissions that session already has. A session in bypass mode can act on a peer's request without asking. Turn automatic wakes off with `csr-engine companion bridge wake off` or `CSR_BRIDGE_AUTO_WAKE=0`. Turn the Bridge off to stop its delivery altogether.
- A small process waits beside each enrolled idle Claude Code terminal session while automatic wakes are on. It checks for a local item ID and ends when a prompt arrives or the session exits.
- A `claude` call inherits the environment of the process that starts it. An API key, a credential helper or a cloud provider setting there decides which account pays.
- A lane's own `resolve` and gate commands run what you wrote in them.
- Setup runs `claude plugin` and `claude mcp`. What Claude Code sends by itself is outside Self-Reflect.
- A running process keeps its environment. After you change a variable for the daemon, restart it. On macOS, `csr-engine setup` does that. [Configuration](#/docs/configuration) shows where each variable goes.

## How we tested search offline

On December 24, 2026 we ran the 10.1.6 build with default settings inside a macOS sandbox that refuses every network connection. There, `curl` failed. Self-Reflect imported 26 sessions, built its index and put the right passage first for two reworded questions. The models were already on the disk.

## What is removed before storage

- Known kinds of secrets are replaced with markers. `CSR_NO_SECRET_SCRUB=1` turns this off.
- In the background, CSR cleans text in the main database that an earlier scrubber missed. A change to the scrubber's rules starts another pass. The scan resumes from saved progress and checks up to 2,000 rows at a time. `csr-engine backfill secrets --dry-run` counts changes by table and kind. The original transcripts are untouched.
- Copies kept by an earlier version, including the transcript mirror and message index, may still hold secrets on disk that a newer pattern recognizes. CSR scrubs their text when showing it.
- Complete `<private>...</private>` spans stay out. A span split across two transcript records can leave text visible.
- Corrections that you typed get the same removal.
- The message index holds session text, tool calls and tool output, redacted by the same rules. A conversation that leaves the database leaves this index on its next pass.

## Files on your disk

Self-Reflect keeps its data in `~/.claude-self-reflect/`. The transcript copies are in `mirror/`, with folders at `0700` and files at `0600`. The Companion's folders use the same modes. `CSR_NO_MIRROR=1` stops new copies. Your source transcripts are only read.

## The local journal

The daemon serves a journal to your machine only, at `http://127.0.0.1:7373/`. It takes a free port if 7373 is busy. `CSR_JOURNAL_PORT` sets the port, and `CSR_NO_JOURNAL_SERVER=1` turns the server off. Changes need a CSRF token.

- **Home:** the week's dreams.
- **`/board`** shows open items. **`/corrections`** shows your corrections over time.
- **`/dream/{id}`** shows the code before and after.
- You can resolve or dismiss a git-check dream there.
- **`/api/dreams`** and **`/healthz`** serve scripts.

## Remove your data

A plain uninstall keeps your database and transcript copies, and deletes the downloaded models. `--purge` deletes everything in `~/.claude-self-reflect/` except the transcript mirror: database, message index, Bridge notes, settings and backups. `--purge-mirror` includes `--purge` and deletes the mirror too. The mirror can hold the only copy of a deleted transcript.

```bash
csr-engine uninstall --dry-run
```

See [preview removal](#/docs/installation#preview-removal) before you apply it.

## Where to go next

- [Choose install settings](#/docs/installation) before you turn on a caller.

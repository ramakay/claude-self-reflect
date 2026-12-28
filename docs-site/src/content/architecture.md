# Architecture

One Rust binary keeps your agents’ transcripts on your machine, searches them, and checks past edits against git.

## One binary, one store

![Claude Code, Codex and agy feed one binary, csr-engine, which keeps one local store and answers each agent with passages from past sessions](images/diagrams/system.svg)

`csr-engine` is the search server, the background service, the hooks, the command line and the Companion. Your agent starts the search server over stdio, and that server opens no port. It offers 16 tools, and 5 more with [the Bridge](#/docs/bridge).

## What goes in

| Source | What is read | Notes |
|---|---|---|
| Claude Code | `~/.claude/projects/*/*.jsonl` | Read by a file watcher and by the Stop and SessionEnd hooks. |
| Claude Code subagents | `<session>/subagents/agent-*.jsonl` | A subagent’s work is filed under its parent session. This is for Claude Code. |
| Codex | `~/.codex/sessions/**/rollout-*.jsonl` | Imported when Codex is installed. `CSR_NO_CODEX_IMPORT=1` stops it. |
| agy | `~/.gemini/antigravity-cli/conversations/*.db` | A copy is kept. It is searchable when the workspace already has indexed history or the session is in the Bridge. `CSR_NO_BRIDGE=1` stops the indexing. |
| Plans | `~/.claude/plans/*.md` | Your saved plans are searchable. The daemon reads them every 30 minutes. There is no switch. |
| Notes | `store_reflection` | What you asked an agent to remember. |
| Tasks | `~/.claude/tasks/<session>/` | The Stop hook records todos and outcome. |

Prompts you typed while the agent was busy are recovered from Claude Code transcripts and are searchable.

Two more files are read for names only. `~/.claude/history.jsonl` fills a session list. Memory files give a list of names and metadata (`CSR_NO_MEMORY_REGISTRY=1` stops it). Neither is indexed. Claude Code’s paste cache is not read.

### What stays out of the index

Loaded skill text and Self-Reflect’s own search pages stay out of the index. So do the blocks its hooks inject. The transcript copy can still hold them.

Known kinds of secrets are removed before storage, and so is text you mark `<private>`. See [Privacy](#/docs/privacy) for the limits.

## What is kept

![The life of a transcript: the agent writes its own file, Self-Reflect keeps a cleaned compressed copy, indexes it, and reads the copy back when the original is gone](images/diagrams/transcript.svg)

Everything is stored under `~/.claude-self-reflect/`.

| Store | What it holds |
|---|---|
| `mirror/` | A compressed copy of each transcript. It stays after Claude Code deletes its own file. |
| `csr-engine.db` | Conversation chunks, keyword index, notes, episodes and the code graph (SQLite). |
| `parts-v1/` | The message index: each part of a message, with its words and vectors. |
| `csr-companion/bridge.db` | Bridge notes, in a store of their own. |

The copy of a Claude Code transcript has secrets removed and images replaced by a short marker. `CSR_MIRROR_KEEP_IMAGES=1` keeps the images. `CSR_NO_MIRROR=1` turns the copy off. Codex and agy copies hold text, tool calls and tool output, but no reasoning and no images.

To back up a database, use an online backup. A live SQLite file can have recent pages in its write-ahead log.

## How it is searched

`csr_reflect_on_past` searches the **message index**. It looks at your words and the agent’s words, its thinking, its tool calls and their output, each on its own. A re-ranker then reads the top pieces against your question and returns eight results.

Every other search tool and every hook uses the **earlier search** over conversation chunks. It also answers `csr_reflect_on_past` when the message index cannot.

[Search](#/docs/search) follows one question through both.

## What runs in the background

`csr-engine daemon` does the work that no single question should wait for. On macOS, `csr-engine setup` can install it as a launch agent. `CSR_NO_DAEMON=1` skips that.

| Job | When | Switch off |
|---|---|---|
| Import new Claude Code transcripts | As files change; a catch-up sweep every 30 minutes when idle | |
| Copy transcripts to the mirror | First after 1 minute, then every 30 minutes | `CSR_NO_MIRROR=1` |
| Copy Codex and agy sessions | When their files change, and a sweep every 60 seconds | `CSR_NO_MIRROR=1` |
| Import Codex sessions into the index | Every 30 minutes | `CSR_NO_CODEX_IMPORT=1` |
| Build the message index | First after 30 seconds, then as sessions change, with a rest of up to 30 minutes after heavy work | `CSR_MESSAGE_PARTS=0` |
| Map your code | Polls each active repo every 60 seconds | `CSR_NO_CODEMAP=1` |
| Check past edits against git | Every 6 hours after an idle wait, or at Claude Code compaction | `CSR_NO_DREAMING=1` |
| Score how far the choices in each conversation were accepted (ratification), with a Claude call | Paced | `CSR_NO_RATIFICATION=1` |
| Serve the dream journal page | On 127.0.0.1, port 7373 or another free one | `CSR_NO_JOURNAL_SERVER=1` |
| Check that recall still finds known items | Every 6 hours, on the earlier search | |
| Check and repair keyword document and word totals | Weekly; retry the next day if a repair has to wait | |
| Build missing import indexes | One at a time while idle; after six hours of activity, between imports and at least a minute apart | |

The daemon also extracts summaries from sessions (see [Enrichment](#/docs/enrichment)) and answers the prompt hook over a private socket. It holds the models for message search and frees them 45 seconds after the last question.

The keyword totals check compares the index's document and word totals. It repairs a discrepancy in a short write transaction while ordinary imports continue. A repair that has to wait retries the next day without repeating the full store integrity check.

On battery, the first build of the message index adds words only. Without a daemon, as on Linux and WSL2, an open agent session builds the index and keeps it current. Codex and agy sessions, plans, git checks and nightly backups still need the daemon. See [Without a daemon](#/docs/installation#without-a-daemon).

[Session hooks](#/docs/hooks) lists what runs inside your agent’s session.

## Check a recorded edit against git

![A recorded edit is stamped at a commit, compared with later commits, and the old result gets a mark when the function changed or is gone](images/diagrams/edit-check.svg)

Self-Reflect records the code your agent edits. The daemon later compares that code with the committed history of the repository. No model takes part.

| Mark on an old result | Meaning |
|---|---|
| `[evolved]` | The function changed after this conversation. |
| `[stale anchor]` | The function is no longer in the current code. The mark names the commit. |

- The mark lifts when the same content returns in a later commit.
- A mark is a label. It does not change the rank by default.
- The check reads committed Rust, Python, TypeScript, JavaScript and Go. It says nothing when it cannot be sure.
- Claude Code tracks file edits and recognized `Bash` writes by default. Codex tracks confirmed `apply_patch` edits. agy tracks confirmed `edit_file` and `write_file` edits. Both exclude shell writes from local edit tracking.
- `CSR_NO_DREAMING=1` stops new marks. `CSR_DREAM_CONSUMPTION=off` hides them.

### The code map

Self-Reflect also maps the definitions in your repos, in five languages: Rust, Python, TypeScript, JavaScript and Go. It covers repos your sessions used in the last 24 hours, at most 16. It skips minified files, files over 512 KB, `.mjs` files and files past 5,000 per project. It only reads your repos. `csr_search_by_file` and `csr_code_graph` answer from the map for code that no conversation touched.

## With the network off

Import, indexing and search run on your machine. They need no network and no account once the search models are on disk.

The models download once from Hugging Face: about 960 MB on a Mac with a supported GPU, about 360 MB on any other machine. It is up to 1.65 GB and 710 MB when many of your prompts are not in English. See [what the first run downloads](#/docs/installation#what-the-first-run-downloads).

Your coding agent still needs its own model. Passages that a search returns go to that model’s provider. Session briefings and ratification call Claude too. Both are on by default, and each has a switch. [Privacy](#/docs/privacy) lists each caller and its switch.

## Where the source lives

![The source folders of csr-engine, grouped by what they do](images/diagrams/modules.svg)

The engine is in `csr-engine/src/`. `parts/` is the message search, `search/` is the earlier search, and `bridge/` is the Bridge. [Project structure](#/docs/structure) names each module.

## Where to go next

- [Follow a question through the search](#/docs/search).
- [See what runs on each session event](#/docs/hooks).
- [Change a setting](#/docs/configuration).

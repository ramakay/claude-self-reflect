# Self-Reflect features

Read this before you research or describe Self-Reflect. Find the feature, open its block, check the proof.

Version described: 10.1.7. Date checked: December 30, 2026. Method and gaps: [Checked how](#checked-how).

## Part 1: the blurbs

The agent column reads Claude Code / Codex / agy (Antigravity CLI). "yes" means that agent's user gets it. "not checked" means we did not verify. "CLI" is a command you run.

| id | name | what it does for you | CC / Cx / agy | default |
|---|---|---|---|---|
| transcript-copy | [Conversation copy](#1-conversation-copy-and-read-back) | Reads turns back after the file is gone. | yes / trimmed / trimmed | on |
| codewitness | [CodeWitness](#2-codewitness-decisions-checked-against-git) | Marks a past result when committed code changed. | yes / yes / yes | on, daemon |
| search | [Search](#3-search-and-its-public-result) | Finds past messages by words and meaning. | yes / yes / yes | on |
| terminal | [Terminal search](#3-search-and-its-public-result) | Asks the same search from your shell. No agent needed. | CLI | per run |
| exact-paste | Exact strings | A pasted error leads the page, within limits. | yes / yes / yes | on |
| scope | Project scope | Questions stay in your project unless you ask. | yes / yes / yes | on |
| hints | Rewordings and dates | Send other wordings, exact names or a rough time. | yes / yes / yes | per call |
| file-search | Search by file | Finds sessions that edited a file. | yes / yes / yes | on |
| time-search | Recent work | Searches a time window, or shows a timeline. | yes / yes / yes | on |
| why | Why and quick check | Asks why code exists, or if you did this before. | yes / yes / yes | on |
| views | Transcript views | Shows requests, files, errors, tools and more. | yes / yes / yes | on |
| clean-index | Clean index | Keeps its own search pages and loaded skill text out. | yes / yes / yes | on |
| queued | Queued prompts | Searches prompts you typed while the agent was busy. | yes / not checked / not checked | on |
| subagents | Subagent work | Files a subagent's work under its parent session. | yes / partly / not checked | on |
| plans | Saved plans | Makes Claude Code plan files searchable. | yes / yes / yes | on, daemon |
| codex-import | History import | Makes existing Codex history searchable. | yes / yes / yes | on |
| notes | Remember this | Saves a note you asked for. | yes / yes / yes | per call |
| resolve | Settle open items | You confirm an item as resolved, open or regressed. | yes / not checked / not checked | per call |
| task-proposals | Closing suggestions | Finished tasks suggest which open items they closed. | yes / not checked / not checked | on |
| offline | [Offline search](#4-offline) | Search works with the network off, after model downloads. | yes / yes / yes | on |
| recall | [Recall and recap](#5-recall-at-each-prompt-and-the-recap) | Adds fitting past work to prompts and session starts. | yes / yes / yes | on |
| briefing | Briefings and stories | A model writes session briefings and summaries. | yes / no / no | on |
| accept-checks | Accepted-work checks | A model notes what you accepted or rejected. | yes / not checked / not checked | on, daemon |
| compaction | [After compaction](#6-after-compaction) | Points to replaced turns, or restores a short note. | yes / yes / no | on |
| compact-offer | Compact offer | Offers to compact at a quiet moment. | yes / with Bridge / no | ask |
| dreams | [Dreams](#7-dreams-and-the-duck) | A model asks "what if" about the work in hand. | yes / yes / yes | on |
| duck | [The Duck](#7-dreams-and-the-duck) | Sends a dream to your agent and records its verdict. | yes / yes / no | on with Bridge |
| nightly-threads | Nightly threads | A model groups past sessions into threads. | yes / not checked / not checked | off |
| neon | Neon reader | A Gemini reader looks instead of your agent's model. | yes / yes / yes | off |
| ysk | "You should know" | Adds your facts to Claude Code's own side note. | yes / no / no | when that runs |
| journal | Local journal | A local web page with dreams and code changes. | yes / yes / yes | on, daemon |
| bridge | [Bridge](#8-the-bridge-and-its-lead) | Sessions in one repository share notes. | yes / yes / yes | asks, yes |
| lead | [Lead](#8-the-bridge-and-its-lead) | One session leads, chosen mainly by quota and ability. | yes / yes / yes | on with Bridge |
| independent | Side window | Joins the room and never takes the lead. | yes / yes / yes | per join |
| goals | Shared goals | Says what the repository work is for. | yes / yes / yes | on with Bridge |
| workers | Worker runs | Runs a brief on a configured lane, with limits. | yes / yes / yes | per run |
| balancer | [Load balancer and forecast](#9-load-balancer-and-quota-forecast) | Picks which plan and model should take work. | yes / yes / yes | on with Bridge |
| companion | [Companion panel](#10-companion-panel) | A side panel: story, dreams, changes, usage, team. | yes / yes / yes | on |
| usage | Usage and credit | Shows what is left on each plan or API key. | yes / yes / yes | mixed |
| coach | Shorthand key | One press adds your shorthand to CLAUDE.md. | yes / no / no | per press |
| lessons | [Lessons](#11-lessons-same-page-lost-and-found) | Lists corrections you repeated, as candidate rules. | CLI | per run |
| same-page | [Same page?](#11-lessons-same-page-lost-and-found) | A model's reading of asks your agent missed. | yes / not checked / not checked | on |
| lost | [Lost and found](#11-lessons-same-page-lost-and-found) | Brings back requests that went quiet. | yes / not checked / not checked | on |
| skills | Skill proposals | Finds repeated asks and drafts a skill or tool. | yes / not checked / not checked | on |
| secrets | [Secrets and private text](#12-secrets-and-private) | Removes known secret kinds and `<private>` text. | yes / yes / yes | on |
| backups | [Backups](#13-backups) | Checked nightly copy, and hourly Bridge copies. | yes / yes / yes | nightly off |
| setup | [One binary and setup](#14-one-rust-binary-setup-uninstall) | One command sets up. Uninstall shows its plan first. | yes / yes / yes | n/a |
| status | Status line | Status on one line, or for a menu bar. | CLI | per run |
| code-map | [Code map and graph](#15-code-map-and-code-graph) | Answers where symbols are and who calls them. | yes / yes / yes | on, daemon |
| gemma | Gemma embeddings | A different, optional embedding model. | not checked | off |

## Part 2: the details

"Proof" paths are relative to the repository root. "Daemon" is the background service (`csr-engine daemon`). On Linux and WSL2, setup does not start it.

### 1. Conversation copy and read back

- **What it does:** keeps the original conversation readable turn by turn, after your agent deletes its own file.
- **How it works:** each Claude Code transcript, subagents included, is scrubbed and appended as zstd frames to a mirror folder. `csr_transcript` reads the live file, then the mirror, then indexed chunks.
- **Limits, honestly:** secrets and `<private>` are removed and pictures become markers, so it is not byte for byte. Codex and agy copies hold text, tool calls and results only. A rebuild from chunks is lossy and says so. Read back after deletion is not yet tested for Codex.
- **Cost and network:** no model, no network.
- **Turn it off:** `CSR_NO_MIRROR=1`.
- **Proof:** `csr-engine/src/mirror.rs:2`, `csr-engine/src/mirror.rs:369`, `csr-engine/src/transcript/mod.rs:1636`.
- **Tools and commands:** `csr_transcript`, `get_full_conversation`, `csr-engine transcript`, `csr-engine show <id>`, `csr-engine mirror sync|agents|status|purge`.
- **Docs page:** `docs-site/src/content/recovery.md`.

### 2. CodeWitness: decisions checked against git

- **What it does:** tells you when the code behind a past decision or edit has changed.
- **How it works:** CodeWitness is the `codewitness` crate here. It stamps a file or symbol by content and orders commits by git ancestry, never clock time. The crate has four verdicts: **Intact** (content matches), **Drifted** (changed, no successor shown), **Superseded** (a committed successor proves it, with a commit id), **Vanished** (the anchor no longer resolves). The engine does not use those four: it uses the crate's stamps and ancestry, then records its own three events. `superseded_by` shows as `[evolved]`, `anchor_obsolete` as `[stale anchor]`, and `anchor_reinstated` lifts the mark. Search results and `csr_why` both show the marks, with the commit. The daemon checks every six hours.
- **Limits, honestly:** committed Rust, Python, TypeScript, JavaScript and Go only. It abstains when unsure. A mark is a label, not a judgement that the decision was wrong. By default it does not change rank.
- **Cost and network:** no model, no network.
- **Turn it off:** `CSR_NO_DREAMING=1` stops new marks. `CSR_DREAM_CONSUMPTION=off` hides them.
- **Proof:** `codewitness/src/verdict.rs:9`, `csr-engine/src/dream/mod.rs:153`, `csr-engine/src/mcp/code_marks.rs:139`.
- **Tools and commands:** `csr-engine dream`, `csr-engine symbol change`, `csr_why`.
- **Docs page:** `docs-site/src/content/architecture.md`, `codewitness/README.md`.

### 3. Search and its public result

- **What it does:** finds the message you mean, in any of your agents' past sessions.
- **How it works:** `csr_reflect_on_past` uses message search. It indexes words, thinking, tool calls and tool output separately, combines keyword and vector scoring, and re-ranks locally. A page holds up to 20,000 characters. `csr-engine recall "<question>"` asks the same index from a terminal, and `csr-engine show <id>` opens a hit. On 676 public questions, also used during development, with full ranking on Linux, the expected source came first on 442. Funes 1.14.0 had 295.
- **Limits, honestly:** other search tools use the earlier index. So does `csr_reflect_on_past` when a call sets `include_evidence` or `passage_offset`, and so does recall at each prompt. The score does not describe those. Within eight results the difference from Funes is inconclusive. CPU-only machines default to quick ranking: 421 first, 585 within eight. This measures retrieval, not whether an answer or code change was right.
- **Cost and network:** local models, no paid model call.
- **Turn it off:** `CSR_MESSAGE_PARTS=0` falls back to the earlier search. `CSR_PARTS_RANKING=full|quick` picks the ranking.
- **Proof:** `csr-engine/src/parts/mod.rs:90`, `csr-engine/src/mcp/tools_parts.rs:68`, `csr-engine/src/parts/cli.rs:63`, `docs-site/src/content/recall-eval.md:11`.
- **Tools and commands:** `csr_reflect_on_past`, `csr_quick_check`, `csr_search_by_concept`, `csr_search_insights`, `search_by_recency`, `get_recent_work`, `get_timeline`, `csr_get_more` (pages the earlier search), `csr-engine recall`, `csr-engine show`.
- **Docs page:** `docs-site/src/content/search.md`, `docs-site/src/content/recall-eval.md`.

### 4. Offline

- **What it does:** import, indexing and search run on your machine.
- **How it works:** local embedding and re-ranking models, SQLite, and a server over stdio. Model files download once. Message-search models are checked by SHA-256. `csr-engine status` prints `Offline ready: yes` when those files are on disk and the index can answer. If not, it names the command to run.
- **Limits, honestly:** this covers search, not your agent, whose model reads what search returns. Some helpers call a model and are on by default. The offline test used a macOS sandbox with models already on disk.
- **Cost and network:** one download from Hugging Face at first run. `privacy.md` lists every other call.
- **Turn it off:** nothing to turn off. Each remote caller has its own switch.
- **Proof:** `docs-site/src/content/privacy.md:61`, `csr-engine/src/status/message_parts.rs:108`, `csr-engine/src/parts/models.rs:51`, `csr-engine/src/parts/models.rs:75`.
- **Tools and commands:** `csr-engine setup`, `csr-engine status`, `csr-engine recall`.
- **Docs page:** `docs-site/src/content/privacy.md`.

### 5. Recall at each prompt and the recap

- **What it does:** past work arrives without you asking: with a prompt, and as a recap at session start.
- **How it works:** a hook sorts the prompt's intent, then searches the earlier index, within about 500 tokens. A send gate drops weak matches. The recap is composed from stored evidence, with no model call.
- **Limits, honestly:** this hook does not use the message search that scored 442. `CSR_NO_PROMPT_RECALL=1` stops recall at each prompt in all three agents; Bridge notes and dreams still arrive. In Codex and agy, `CSR_NO_HOST_MEMORY=1` stops recall, recap and edit tracking together. Very short prompts are skipped. Codex hooks need approval in `/hooks`.
- **Cost and network:** no model request of their own. The separate Claude Code briefing uses your Claude account.
- **Turn it off:** `CSR_NO_PROMPT_RECALL=1`, `CSR_NO_RECAP=1`, `CSR_NO_AI_NARRATIVES=1` (briefing), `CSR_NO_HOST_MEMORY=1`.
- **Proof:** `csr-engine/src/hooks/recap.rs:185`, `csr-engine/src/hooks/prompt_submit.rs:443`, `csr-engine/src/hooks/prompt_submit_search.rs:133`, `csr-engine/src/hooks/mod.rs:65`.
- **Tools and commands:** `csr-engine hook install`, `csr-engine setup --host-memory`.
- **Docs page:** `docs-site/src/content/hooks.md`.

### 6. After compaction

- **What it does:** the turns a summary replaced stay readable by number.
- **How it works:** at Claude Code SessionStart after a compaction, a pointer names the replaced turns. In Codex, a short note can restore requests, rules, paused work and open steps. The Companion can offer to compact when the agent is quiet: ask, auto or off. On auto, past a forced line, one line says it will compact when the turn ends. If a queued prompt starts the next turn first, the compaction stays owed and runs after that turn.
- **Limits, honestly:** it changes the moment, not the quality of the summary. We found no gain in the work that followed. The agent's own compaction can still come first. Claude Code's own summary already names its transcript file: the turn numbers, and a copy that outlives that file, are what this adds. It cannot compact inside a running turn. An engine restart forgets an owed compaction. agy gets no offer and no note.
- **Cost and network:** the pointer is local. The compaction runs on your agent's plan.
- **Turn it off:** `CSR_NO_COMPACT_POINTER=1`, `/config` in Claude Code, `csr-engine companion bridge codex-compact set off`, then `CSR_NO_CODEX_COMPACT=1`.
- **Proof:** `csr-engine/src/hooks/session_start.rs:232`, `csr-engine/src/companion/app/state.rs:40`, `csr-engine/src/companion/app/compactor/flow.rs:55`, `docs-site/src/content/compaction.md:47`.
- **Tools and commands:** `csr_transcript` (`receipt`, then `slice`).
- **Docs page:** `docs-site/src/content/compaction.md`.

### 7. Dreams and the Duck

- **What it does:** a model asks one "what if" question about a better path. The Duck takes it to your agent and brings back accepted, already done, not relevant or needs evidence.
- **How it works:** looks follow agent steps in Claude Code (the first after 6) and completed turns in Codex and agy. The reader gets your session and a local brief. With the Bridge on, a new dream goes to your agent after five seconds, unless you cancel. Each card shows the tokens its look used, new and from cache. "Dream" also names the git check (block 2).
- **Limits, honestly:** an idle agent gets no new looks, but one left working can. We have not measured that dreams improve results. The budget of one token in ten is checked before a look, so a look can exceed it. agy has no token counts, so its cards show none.
- **Cost and network:** your own plan: Anthropic, OpenAI or Google. Sending and judging a dream adds requests.
- **Turn it off:** Dreams in `/config`, `csr-engine setup --what-if codex off` (or `agy off`), `--dreams-to-agent off`, `CSR_DUCK_AUTO_REVIEW=0`, `CSR_NO_DREAMING=1`. Declining Dreams at setup stops live looks in all three agents, and the daemon's passes.
- **Proof:** `csr-engine/src/companion/app/pace/mod.rs:70`, `csr-engine/src/companion/dreams.rs:599`, `csr-engine/src/bridge/duck_verdict.rs:30`.
- **Tools and commands:** `csr-engine dreams`, `csr-engine companion reader neon|host`.
- **Docs page:** `docs-site/src/content/how-the-companion-thinks.md`.

### 8. The Bridge and its lead

- **What it does:** open Claude Code, Codex and agy sessions in one repository share notes, and one leads.
- **How it works:** a local database, one room per repository, worktrees included. Hooks deliver notes at the next prompt, and addressed notes while an agent works. A plain pull lists unread notes addressed to you first, on at most half of the page. The lead is scored mainly on weekly quota (40) and capability (30), and hands off when quota runs low.
- **Limits, honestly:** a question or task sent to an idle agent wakes it, up to six times an hour. Other notes wait for its next turn. Claude Code and Codex wake in any terminal, agy only in herdr. An agent you stopped yourself may stay idle until you type. A push carries at most 2 notes and 512 bytes, from the last 24 hours. One machine only. Only top-tier models can lead.
- **Cost and network:** notes can hold diffs, file contents and tool output. The receiving agent's vendor reads them, on that account.
- **Turn it off:** `csr-engine companion bridge off` or `CSR_NO_BRIDGE=1`. `auto_handoff = false` in `bridge.toml` stops hand-off.
- **Proof:** `csr-engine/src/bridge/scope.rs:10`, `csr-engine/src/bridge/lead/policy.rs:200`, `csr-engine/src/bridge/item.rs:493`, `csr-engine/src/bridge/store_history.rs:34`.
- **Tools and commands:** `csr_bridge_publish`, `csr_bridge_pull`, `csr_bridge_ack`, `csr_bridge_mute`, `csr_bridge_take_lead`, `csr-engine companion bridge status|join|lead|run`.
- **Docs page:** `docs-site/src/content/bridge.md`.

### 9. Load balancer and quota forecast

- **What it does:** shows which plan runs out first, and names the model for architect calls and for worker calls.
- **How it works:** one capacity view reads Claude, Codex, agy and API credit. A forecast extends the recent burn rate to the reset. Of the plans with room, the one that resets first gets the work.
- **Limits, honestly:** it advises and picks among lanes you configured. A forecast needs enough readings, and an unread meter shows as unknown. The Claude per-model weekly meter is macOS only and off until you say yes.
- **Cost and network:** reads local usage files. Some meters call the vendor's account service.
- **Turn it off:** `CSR_NO_AGY=1`, `CSR_NO_CLAUDE_QUOTA=1`, `CSR_ADMIN_COST=off`, `CSR_CONSOLE_BALANCE=off`.
- **Proof:** `csr-engine/src/bridge/capacity.rs:1`, `csr-engine/src/companion/forecast.rs:1`, `docs-site/src/content/bridge.md:160`.
- **Tools and commands:** `csr-engine companion bridge status`, the Usage and Bridge pages.
- **Docs page:** `docs-site/src/content/companion.md`.

### 10. Companion panel

- **What it does:** a panel beside your agent: your session as a story, dreams, goals, changes, usage, the team.
- **How it works:** the same binary draws it, in Claude Code or a herdr pane. Classic cards and text are fallbacks.
- **Limits, honestly:** some cards show a model's reading, so check the turn they point to. Codex and agy panes need herdr.
- **Cost and network:** the panel is local. Dreams inside it use your plan.
- **Turn it off:** `CSR_NO_PANE=1` stops automatic panes. See `companion.md`.
- **Proof:** `csr-engine/src/companion/render/card_registry.rs:14`, `csr-engine/src/companion/cli.rs:13`.
- **Tools and commands:** `csr-engine companion pane`, `csr-engine companion goals`.
- **Docs page:** `docs-site/src/content/companion.md`.

### 11. Lessons, Same page?, Lost and found

- **What it does:** brings back what you had to say twice, what your agent missed, and what went quiet.
- **How it works:** Lessons groups corrections found in two or more sessions. Same page? is a model's reading, written by the dreamer's look. Lost and found lists open threads.
- **Limits, honestly:** Lessons writes no rule by itself. Same page? numbers are a model's reading.
- **Cost and network:** Lessons and Lost and found read local data. Same page? costs what a dream look costs.
- **Turn it off:** Same page? goes off with Dreams.
- **Proof:** `csr-engine/src/eval/lessons.rs:57`, `csr-engine/src/companion/same_page.rs:4`, `csr-engine/src/companion/threads.rs:23`.
- **Tools and commands:** `csr-engine lessons --project <name>`.
- **Docs page:** `docs-site/src/content/btw-these-too.md`, `docs-site/src/content/companion.md`.

### 12. Secrets and private

- **What it does:** keeps known secret kinds and marked text out of storage.
- **How it works:** a pattern scrub of 19 kinds: provider keys, tokens, private key blocks, passwords in web addresses and named values such as `KEY=value`. `<private>...</private>` spans are stripped. Corrections you typed are cleaned too. When the rules grow, the daemon cleans the text already in the main database.
- **Limits, honestly:** listed patterns only, not all secrets. A span split across two transcript records can leave text visible. Mirror files and message-index rows written by an earlier version can still hold a newer kind on disk; it is removed when the text is shown. Source transcripts are not changed.
- **Cost and network:** local.
- **Turn it off:** `CSR_NO_SECRET_SCRUB=1`. Do not set it.
- **Proof:** `csr-engine/src/redact.rs:166`, `csr-engine/src/import/mod.rs:43`, `csr-engine/src/storage/secret_sweep.rs:120`, `csr-engine/src/mirror.rs:19`.
- **Tools and commands:** automatic. `csr-engine backfill secrets --dry-run` counts what a sweep would clean.
- **Docs page:** `docs-site/src/content/privacy.md`.

### 13. Backups

- **What it does:** protects the database and Bridge notes.
- **How it works:** an opt-in nightly SQLite backup, checked with `quick_check` before it replaces the last one. Bridge notes get hourly copies, the last 24 kept.
- **Limits, honestly:** nightly keeps one copy, not a history. Keep your own copy of the transcript mirror. The daemon must run.
- **Cost and network:** local, unless you set `ship_command`.
- **Turn it off:** `enabled = false` in `backup.toml`. Hourly Bridge copies have no switch.
- **Proof:** `csr-engine/src/nightly_backup/mod.rs:47`, `csr-engine/src/nightly_backup/snapshot.rs:173`, `csr-engine/src/bridge/integrity.rs:22`.
- **Tools and commands:** `backup.toml` beside the database.
- **Docs page:** `docs-site/src/content/configuration.md`.

### 14. One Rust binary, setup, uninstall

- **What it does:** one program is the search server, hooks, daemon, command line and panel. No Docker, no database server.
- **How it works:** `csr-engine setup` imports, registers the MCP server, installs hooks and the plugin. It works with any one of the three agents. With the Bridge on, it writes a marked block into the agent's instruction file.
- **Limits, honestly:** Apple silicon macOS, Linux x86_64 and ARM64. No Intel Mac build. The Bridge question defaults to yes.
- **Cost and network:** the installer downloads a release. `CSR_TARBALL` installs from a local file.
- **Turn it off:** `csr-engine uninstall --dry-run`, then `--yes`. Data stays unless you add `--purge`. The mirror stays unless you add `--purge-mirror`.
- **Proof:** `csr-engine/src/cli_args.rs:54`, `csr-engine/src/uninstall.rs:33`, `.github/workflows/release.yml:230`.
- **Tools and commands:** `setup`, `uninstall`, `status`, `daemon`, `rebuild-index`.
- **Docs page:** `docs-site/src/content/installation.md`.

### 15. Code map and code graph

- **What it does:** answers which sessions shaped a symbol, where it is defined and who calls it.
- **How it works:** ast-grep parses your repositories into a local SQLite map.
- **Limits, honestly:** five languages. One hop of callers and callees. Large, minified and `.mjs` files are not mapped.
- **Cost and network:** local, read-only on your repositories.
- **Turn it off:** `CSR_NO_CODEMAP=1`.
- **Proof:** `csr-engine/src/codemap/mod.rs:1`, `csr-engine/src/mcp/tools_code_graph.rs:235`.
- **Tools and commands:** `csr_code_graph`, `csr_search_by_file`, `csr-engine codemap add|scan|status|query`.
- **Docs page:** `docs-site/src/content/architecture.md`.

The MCP server offers 16 tools, and 5 more with the Bridge. Not named above: `store_reflection` (remember this), `csr_resolve` (settle an item), `get_session_learnings` (notes from earlier loop iterations).

## How we think: Intent, Deliberation, Outcome

Similar words are not enough. What matters is what you asked, how it was worked out and how it ended.

**What ships today:**
- A prompt is sorted into continue, state recall or explore, or left unsorted, with no model call: `csr-engine/src/hooks/intent.rs:23`.
- The Stop hook captures what you corrected or redirected: `csr-engine/src/hooks/stop.rs:2670`. It also stores tasks and an outcome: `csr-engine/src/hooks/stop.rs:2425`.
- Corrections feed the recap: `csr-engine/src/storage/recap_feeds.rs:89`.
- `csr-engine dream --report` shows ask, deliberation, steer, outcome: `csr-engine/src/dream/report.rs:4`.
- A model tags what you accepted or rejected: `csr-engine/src/daemon/ratification.rs:4`.

**Published findings** (paper "Similarity Drowns Intent", PDF in `docs/plans/`), on one person's history: a walk from first matches raised session coverage 53% over one-shot vector search. The same walk lost exact receipt lookup to hybrid search, 0.581 against 0.813. A global acceptance score showed no correlation with relevance.

**Idea only:** storing all past work as intent, deliberation and outcome at ingestion. Not shipped, not tested.

## Not shipped, do not claim

- A full intent, deliberation, outcome schema at ingestion.
- Separately weighted intent, deliberation and artifact ranking.
- Compaction help in agy.
- An Intel Mac build.
- A Bridge across machines, or a wake for agy outside herdr.
- Dreams "while you are away". Looks follow agent work.
- Lessons that write rules for you.
- Proof that agents do measurably better with Self-Reflect. We have not measured that.

## Checked how

- MCP tools: `#[tool(` entries in `csr-engine/src/mcp/mod.rs` and `bridge.rs`.
- Commands: `///` help text on the `Commands` enum in `csr-engine/src/cli_args.rs` and in `companion/cli.rs`.
- Hooks: `csr-engine/src/hooks/install.rs` and `install_codex.rs`.
- Switches: a search for `CSR_NO_*` in `csr-engine/src`.
- Also: `README.md`, `docs-site/src/content/`, `docs/plans/`, `codewitness/`.
- Changes since 10.1.6: read in the 10.1.7 code and tests, listed in `CHANGELOG.md`.
- Not verified: nothing was built, run or tested. Behavior comes from code and docs. Cells that say "not checked", the agy and Codex cells for usage and Neon, and each docs page line by line are open.

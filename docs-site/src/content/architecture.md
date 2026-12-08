# Trace a turn from capture to the index

Follow each host’s transcript into the mirror or index, then trace a recorded edit to its git receipt.

**Works in** Claude Code, Codex and agy for captured turns. The git check uses edits recorded by Claude Code only.

## Follow the session into local storage

Your coding agents start MCP servers from the Rust binary. The daemon and open companion processes can also stay running. The optional journal serves HTTP on loopback. On macOS, `csr-engine setup` can install a launch agent. `CSR_NO_DAEMON=1` skips daemon installation.

![CSR architecture: JSONL transcripts are imported, embedded locally and stored in SQLite with an HNSW index; the daemon enriches, the MCP server (16 tools) serves searches, and eight hooks on seven events inject and record context](images/system-map-10.svg)

## Which sources enter the index?

| Source | Read by | Stored as |
|---|---|---|
| `~/.claude/projects/*/*.jsonl` | the daemon's file watcher, and the Stop and SessionEnd hooks | conversation chunks (`source='conversation'`) |
| `~/.claude/projects/<project>/<session>/subagents/agent-*.jsonl` | the same watcher | sidechain chunks (`source='sidechain'`), scoped to the real project and linked to the parent session. In search the parent wins over the subagent. |
| `~/.claude/tasks/<session>/` | the Stop hook (Claude Code only) | an episode with the session’s todos and outcome. A finished task that matches a still-open item becomes a proposal; `csr_resolve` closes it. |
| `~/.claude/plans/*.md` | the daemon, every 30 minutes | plan chunks (`source='plan'`), linked to the conversation that wrote them when the match is clear |
| `~/.codex/sessions/**/rollout-*.jsonl` | the daemon, every 30 minutes, when Codex is installed (`CSR_NO_CODEX_IMPORT=1` stops it) | Codex chunks (`source='codex_rollout'`) |
| `~/.gemini/antigravity-cli/conversations/*.db` | the daemon watches agy databases and sweeps every 60 seconds | a local transcript mirror. Only enrolled sessions or known workspaces are eligible for indexing. |
| `~/.claude/history.jsonl` | the daemon, every 10 minutes | the session registry only. Never embedded, never injected. |
| `~/.claude/projects/*/memory/*.md` | the daemon, every 30 minutes (`CSR_NO_MEMORY_REGISTRY=1` stops it) | names and metadata only. The content is never embedded or injected. |

The importer can recover human-typed queued prompts from Claude Code transcripts. `aux.schema_misses` counts parse failures reported by supported auxiliary readers. Claude Code's paste cache is not read. Memory files and pastes stay out of the index on purpose: injecting them back would feed Claude its own notes, and pastes can hold private text.

### Scrub generated text before indexing

Every source passes through the same sanitizer before it is embedded. It drops the payloads of CSR's own MCP tools and the blocks CSR's hooks injected, so Self-Reflect does not index and re-serve its own output. `csr-engine status` counts what it removed: `csr_tool_blocks_suppressed` and `csr_hook_wrappers_scrubbed`.

## Follow the enrichment stages

1. At import, local extraction records requests, errors, tool use and file paths.
2. At session end or during daemon catch-up, V3 extraction adds a search summary, edit patterns and error recovery. A local session story can record the decisions.
3. Optional Batch narration sends selected material through the Anthropic API and charges the configured key. Host CLI briefings, stories and ratification have separate controls. See [which caller pays](#/docs/privacy).

Check `csr-engine status` for `enrichment.heuristic_completed`, `extracted_v3_completed` and `ai_narrative_completed`. The narratives block reports recorded attempts and tokens. Check the provider account for billed usage.

For Batch, use `csr-engine daemon --no-ai` to disable daemon batching. Host CLI briefings and stories try `CSR_NARRATIVE_MODEL`, then `haiku`, then the CLI default. Ratification has its own model variable. Dream threads use `CSR_DREAM_THREAD_MODEL` or the `CSR_DREAM_EFFORT` tier. A model-not-found error advances the fallback chain. A cached briefing can avoid another request.

## Check a recorded edit against git

**Works in** Claude Code today.

When Claude Code records edits, the git check can compare the stored code spans with repository history. With stamps at two distinct commits for the file and symbol, it can identify the commit that changed or removed the function. It can also abstain. In the deletion test, a later edit to the same file leaves the deletion commit as the receipt. Codex and agy edits do not supply these records.

## Trace the daemon’s background work

`csr-engine daemon` runs these jobs in the background:

- **Import:** watches `~/.claude/projects` for new and changed transcripts, and sweeps every 30 minutes, when idle, for files a watch event missed.
- **Plans, Codex rollouts, agy conversations, history and the memory registry**, on the cadences in the table above.
- **Enrichment:** V3 extraction on imported conversations, and AI narratives through the Batch API when an API key is set.
- **Dreaming:** the local daemon checks stored evidence against git. Six hours is the default cadence. Idle time and bounded deferral affect the run time. `CSR_DREAM_INTERVAL_SECS` changes the baseline and `CSR_NO_DREAMING=1` disables the cycle.
- **Ratification:** eligible conversations can trigger a headless model call. The rolling-hour and activity-window controls are `CSR_RATIFICATION_PER_HOUR` and `CSR_RATIFICATION_DAYS`. Either `CSR_NO_RATIFICATION=1` or `CSR_NO_AI_NARRATIVES=1` disables these calls.
- **Automatic prompt recall (Claude Code only):** it holds the search index in memory and answers the prompt hook over a private Unix socket.
- **Dream journal:** the HTTP listener uses loopback. Its default port is 7373 and it can select another port.

Run setup again to carry supported daemon settings into launchd. Setup filters reserved build variables and setup-only controls.

The daemon can catch up on eligible files after a deferral. It also runs a known-item recall check on a six-hour loop. A replaced daemon binary lets launchd restart the managed process.

## Trace a hook or companion event

Eight hooks fire on seven events during Claude Code sessions (SessionStart runs two). Each is a `csr-engine hook <name>` process that Claude Code starts. The prompt hook asks the daemon for its context block over a private Unix socket. When the daemon cannot answer in time, the hook falls back to a smaller in-process recall (keyword and identifier lookups, re-ranked with static vectors). It never loads the full index.

![Eight hooks on seven events: three inject context into Claude Code, three record the session into the store, two handle compaction](images/hook-flow-10.svg)

Hook errors normally allow the session to continue. Urgent Bridge delivery can hold Stop once.

Claude Code setup emits a companion relay script and plugin and marketplace manifests. The relay forwards plugin events over a Unix socket. See [Choose your view](#/docs/companion#choose-a-view) for the pane and `/csr` panel.

## Find the source modules

![Selected engine source modules in the 10.x diagram](images/module-map-10.svg)

### Engine orchestrator
`Engine` owns `Storage`, `EmbeddingEngine`, and `SearchEngine`.

### Thread safety
- `Storage` uses `Mutex<Connection>` for synchronized access.
- `EmbeddingEngine::embed` takes `&self` and synchronizes model access internally.
- `SearchEngine`: `tokio::sync::RwLock` for async access

### Hook error handling
Hook wrappers handle errors. The Bridge can deliberately hold Stop for urgent delivery.

### HNSW persistence
SQLite holds source records. The index follows its flush policy and can load an existing compatible generation.

### JSONL parser (`src/import/`)
Your coding agents can search imported Claude Code JSONL, Codex rollouts and recognized agy workspaces. agy can keep a local mirror without indexing an unenrolled, unknown workspace.

Conversations are embedded in batches.

### Embedding engine (`src/embeddings/`)
Uses FastEmbed with `all-MiniLM-L6-v2` to generate 384-dimensional vectors locally. Inference runs locally. An uncached model may need a download.

| Property | Value |
|----------|-------|
| Model file | Cached locally after the first download |
| Batching | Import accepts batches. Inference iterates over individual texts. |

### HNSW search index (`src/search/`)
Hierarchical Navigable Small World graph for approximate nearest neighbor search. Index lives in memory, persisted to disk for fast reload. In 10.1, chunk vectors are served from a USearch generation (`src/index_gen/`, an immutable memory-mapped f16 index) once one is built; reflections stay on the HNSW graph.

| Operation | Latency |
|-----------|---------|
| Index lookup (p95) | Timed by `csr-engine eval` on your own index; the target is under 1 ms. It covers the lookup only, not a full recall call. |
| Cached startup | Loads the saved index; the time grows with index size |
| Cold startup | Rebuilds the index from SQLite; slower than a cached load |

New data, missing or incompatible caches, corruption and explicit invalidation can trigger a rebuild.

### SQLite storage (`src/storage/`)
Single database at `~/.claude-self-reflect/csr-engine.db`. Thread-safe via `Mutex<Connection>`. WAL mode for concurrent reads. The Bridge uses its own store, `csr-companion/bridge.db` (SQLite, WAL), separate from the corpus database.

Stores: conversation chunks, vector embeddings, reflections (stored insights), enrichment state, retrieval events (for TAD scoring), import deduplication state.

### MCP server (`src/mcp/`)
Built on rmcp. Exposes 16 tools via Model Context Protocol. With the Bridge on, it lists 5 more. Your registered coding agents can start it as a stdio server. The MCP server opens no port. The optional `csr-engine daemon` does background work and hosts the loopback-only dream journal.

### AST code analysis (`src/extraction/ast_analysis.rs`)
Extracts structural metadata from code found in conversations using tree-sitter grammars via ast-grep. Instead of treating code as opaque text, CSR parses it into an AST and extracts function names, type definitions, and imports.

**Pipeline flow:**

```
source code → language detect → tree-sitter parse → AST → extract nodes → searchable metadata
```

| What's Extracted | Node Kinds |
|-----------------|------------|
| Functions | `function_item`, `function_definition`, `function_declaration` |
| Types/Structs | `struct_item`, `class_definition`, `class_declaration` |
| Imports | `use_declaration`, `import_statement` |

**Supported languages:**

| Language | Extension | Grammar |
|----------|-----------|---------|
| Rust | `.rs` | tree-sitter-rust |
| Python | `.py` | tree-sitter-python |
| TypeScript | `.ts` | tree-sitter-typescript |
| JavaScript | `.js`, `.mjs`, `.jsx` | tree-sitter-javascript |
| Go | `.go` | tree-sitter-go |
| TSX | `.tsx` | tree-sitter-tsx |

AST parsing catches panics at the parser boundary.

### Continuity engine (`src/provenance.rs`, `src/ledger/`, `src/governor/`)
Retrieval is provenance-aware. Every chunk carries speaker attribution, source conversation, and supersession state. Under `CSR_RETRIEVAL_LEGACY=1`, MCP search's re-ranker demotes assistant scaffold text (proposals, plans) and boosts primary sources (decisions, outcomes), so recall favors what actually happened. A Derivation Ledger tracks where injected context came from, and an Injection Governor applies reuse tracking and an anti-flap budget so repeated prompts don't thrash the same context in and out.

Verified live: `csr-engine eval --continuity-live` probes the real index (not fixtures) against a grep baseline.

### Code graph (`src/storage/codegraph.rs`)
Conversation-provenance code graph. AST anchors (function-level, body-hashed) link code symbols to the sessions that created or modified them. Queried via the `csr_code_graph` MCP tool.

### Code map (`src/codemap/`)
A live map of definitions in supported source files in your repos, per worktree. It is keyed by git blob oid: a worktree is a view of file paths and blob oids, and a blob is parsed once per extractor version however many worktrees hold it. Three signals keep it fresh: a 60 s poll of each active repo, a file watcher with a 5 s debounce, and a queue the PostToolUse hook fills with one insert and no parse. It maps the repos your sessions are in (last 24 hours, at most 16). It only reads repos and stores the map in the same SQLite database. `csr_search_by_file` and `csr_code_graph` answer from it for code no conversation touched.

### Injection engine (`src/injection/`)
Token-budgeted context injection for hooks (the prompt hook's budget is 500 tokens). The score adds five signals, weighted by hook phase (`src/injection/weights.rs`):

| Phase | Semantic | Recency | File overlap | Error match | Phase boost |
|-------|----------|---------|--------------|-------------|-------------|
| SessionStart | 25% | 10% | 15% | 10% | 40% |
| PromptSubmit | 30% | 25% | 20% | 10% | 15% |
| Stop | 20% | 10% | 10% | 25% | 35% |

## How does recency affect retrieval?

MCP search in 10.1 ranks with a cross-encoder by default, and that policy turns the time decay off: the order comes from the fused vector and keyword hits, re-scored by the cross-encoder (see [Search & Retrieval](#/docs/search)). `CSR_RETRIEVAL_LEGACY=1` brings back the older policy, which time-weights results with:

```
score = raw_score * ((1 - 0.3) + 0.3 * 2^(-age_days / 90))
```

That is a 90-day half-life. Under the legacy policy, results that were retrieved and led to successful sessions also get a TAD (Temporal Attention Decay) boost.

The prompt hook has its own recency signal: `2^(-age_days / 14)`, a 14-day half-life, weighted as in the Injection Engine table above.

## Disable a background task

Each one is an environment variable set to `1`. For the daemon, set it and run `csr-engine setup` again (see the daemon jobs above).

| Variable | Stops |
|---|---|
| `CSR_NO_DREAMING` | dreams |
| `CSR_NO_RECAP` | the session-start recap |
| `CSR_NO_AI_NARRATIVES` | the `claude -p` calls: briefings, stories, ratification, dream commands |
| `CSR_NO_RATIFICATION` | ratification only |
| `CSR_NO_CODEX_IMPORT` | the Codex rollout import |
| `CSR_NO_MEMORY_REGISTRY` | the memory-file registry |
| `CSR_NO_CODEMAP` | the code map |
| `CSR_NO_JOURNAL_SERVER` | the dream journal web page |
| `CSR_NO_MIRROR` | the transcript mirror |
| `CSR_NO_DAEMON` | the launch agent, at setup |

More are in [Configuration](#/docs/configuration). The companion has no variable: `claude plugin disable csr-companion@claude-self-reflect` turns it off.

## Why use these components?

**Why Rust?** One binary runs the MCP server, hooks, daemon and pane without Docker or Python.

**Why SQLite?** Corpus and Bridge data use separate stores. A live database can have committed pages in its write-ahead log. Use an online backup.

**Why HNSW?** It searches stored reflections in memory and backs up chunks when no USearch generation is active.

**Why FastEmbed?** Initial model acquisition can use the network. Subsequent local embedding uses the downloaded model.

## Where to go next

- [Inspect hook behavior](#/docs/hooks) to see which host events record edits or deliver context.

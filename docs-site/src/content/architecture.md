---
title: Architecture
---

## Overview

Your coding agents start MCP servers from the Rust binary. The daemon and open companion processes can also stay running. The optional journal serves HTTP on loopback. On macOS, `csr-engine setup` can install a launch agent. `CSR_NO_DAEMON=1` skips daemon installation.

![CSR architecture: JSONL transcripts are imported, embedded locally and stored in SQLite with an HNSW index; the daemon enriches, the MCP server (16 tools) serves searches, and eight hooks on seven events inject and record context](images/system-map-10.svg)

## What it reads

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

Claude Code's paste cache is not read. Memory files and pastes stay out of the index on purpose: injecting them back would feed Claude its own notes, and pastes can hold private text.

### One sanitizer

Every source passes through the same sanitizer before it is embedded. It drops the payloads of CSR's own MCP tools and the blocks CSR's hooks injected, so Self-Reflect does not index and re-serve its own output. `csr-engine status` counts what it removed: `csr_tool_blocks_suppressed` and `csr_hook_wrappers_scrubbed`.

## The daemon

`csr-engine daemon` runs these jobs in the background:

- **Import:** watches `~/.claude/projects` for new and changed transcripts, and sweeps every 30 minutes, when idle, for files a watch event missed.
- **Plans, Codex rollouts, agy conversations, history and the memory registry**, on the cadences in the table above.
- **Enrichment:** V3 extraction on imported conversations, and AI narratives through the Batch API when an API key is set.
- **Dreaming:** the local daemon checks stored evidence against git. Six hours is the default cadence. Idle time and bounded deferral affect the run time. `CSR_DREAM_INTERVAL_SECS` changes the baseline and `CSR_NO_DREAMING=1` disables the cycle.
- **Ratification:** eligible conversations can trigger a headless model call. The rolling-hour and activity-window controls are `CSR_RATIFICATION_PER_HOUR` and `CSR_RATIFICATION_DAYS`. Either `CSR_NO_RATIFICATION=1` or `CSR_NO_AI_NARRATIVES=1` disables these calls.
- **Automatic prompt recall (Claude Code only):** it holds the search index in memory and answers the prompt hook over a private Unix socket.
- **Dream journal:** the HTTP listener uses loopback. Its default port is 7373 and it can select another port.

Run setup again to carry supported daemon settings into launchd. Setup filters reserved build variables and setup-only controls.

## Hooks: the session loop

Eight hooks fire on seven events during Claude Code sessions (SessionStart runs two). Each is a `csr-engine hook <name>` process that Claude Code starts. The prompt hook asks the daemon for its context block over a private Unix socket. When the daemon cannot answer in time, the hook falls back to a smaller in-process recall (keyword and identifier lookups, re-ranked with static vectors). It never loads the full index.

![Eight hooks on seven events: three inject context into Claude Code, three record the session into the store, two handle compaction](images/hook-flow-10.svg)

Hook errors normally allow the session to continue. Urgent Bridge delivery can hold Stop once.

## The companion

Claude Code setup emits a companion relay script and plugin and marketplace manifests. The relay forwards plugin events over a Unix socket. See [Choose your view](#/docs/companion-views) for the pane and `/csr` panel.

## Components

### JSONL Parser (`src/import/`)
Your coding agents can search imported Claude Code JSONL, Codex rollouts and recognized agy workspaces. agy can keep a local mirror without indexing an unenrolled, unknown workspace.

Conversations are embedded in batches.

### Embedding Engine (`src/embeddings/`)
Uses FastEmbed with `all-MiniLM-L6-v2` to generate 384-dimensional vectors locally. Inference runs locally. An uncached model may need a download.

| Property | Value |
|----------|-------|
| Model file | Cached locally after the first download |
| Batching | Import accepts batches. Inference iterates over individual texts. |

### HNSW Search Index (`src/search/`)
Hierarchical Navigable Small World graph for approximate nearest neighbor search. Index lives in memory, persisted to disk for fast reload. In 10.1, chunk vectors are served from a USearch generation (`src/index_gen/`, an immutable memory-mapped f16 index) once one is built; reflections stay on the HNSW graph.

| Operation | Latency |
|-----------|---------|
| Index lookup (p95) | Timed by `csr-engine eval` on your own index; the target is under 1 ms. It covers the lookup only, not a full recall call. |
| Cached startup | Loads the saved index; the time grows with index size |
| Cold startup | Rebuilds the index from SQLite; slower than a cached load |

New data, missing or incompatible caches, corruption and explicit invalidation can trigger a rebuild.

### SQLite Storage (`src/storage/`)
Single database at `~/.claude-self-reflect/csr-engine.db`. Thread-safe via `Mutex<Connection>`. WAL mode for concurrent reads. The Bridge uses its own store, `csr-companion/bridge.db` (SQLite, WAL), separate from the corpus database.

Stores: conversation chunks, vector embeddings, reflections (stored insights), enrichment state, retrieval events (for TAD scoring), import deduplication state.

### MCP Server (`src/mcp/`)
Built on rmcp. Exposes 16 tools via Model Context Protocol. With the Bridge on, it lists 5 more. Runs as a stdio server that Claude Code starts on demand. The MCP server opens no port. The optional `csr-engine daemon` does background work and hosts the loopback-only dream journal.

### Enrichment Pipeline (`src/extraction/`)
Three-layer progressive enrichment. Each layer supersedes the previous in the search index:

| Layer | When | Cost |
|-------|------|------|
| L1 Heuristic | At import | Free |
| L2 V3 Extract | At session end, and the daemon catches up | Free |
| L3 AI Narrative | Batch daemon | Metered, optional |

### AST Code Analysis (`src/extraction/ast_analysis.rs`)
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

### Continuity Engine (`src/provenance.rs`, `src/ledger/`, `src/governor/`)
Retrieval is provenance-aware. Every chunk carries speaker attribution, source conversation, and supersession state. Under `CSR_RETRIEVAL_LEGACY=1`, MCP search's re-ranker demotes assistant scaffold text (proposals, plans) and boosts primary sources (decisions, outcomes), so recall favors what actually happened. A Derivation Ledger tracks where injected context came from, and an Injection Governor applies reuse tracking and an anti-flap budget so repeated prompts don't thrash the same context in and out.

Verified live: `csr-engine eval --continuity-live` probes the real index (not fixtures) against a grep baseline.

### Code Graph (`src/storage/codegraph.rs`)
Conversation-provenance code graph. AST anchors (function-level, body-hashed) link code symbols to the sessions that created or modified them. Queried via the `csr_code_graph` MCP tool.

### Code Map (`src/codemap/`)
A live map of definitions in supported source files in your repos, per worktree. It is keyed by git blob oid: a worktree is a view of file paths and blob oids, and a blob is parsed once per extractor version however many worktrees hold it. Three signals keep it fresh: a 60 s poll of each active repo, a file watcher with a 5 s debounce, and a queue the PostToolUse hook fills with one insert and no parse. It maps the repos your sessions are in (last 24 hours, at most 16). It only reads repos and stores the map in the same SQLite database. `csr_search_by_file` and `csr_code_graph` answer from it for code no conversation touched.

### Injection Engine (`src/injection/`)
Token-budgeted context injection for hooks (the prompt hook's budget is 500 tokens). The score adds five signals, weighted by hook phase (`src/injection/weights.rs`):

| Phase | Semantic | Recency | File overlap | Error match | Phase boost |
|-------|----------|---------|--------------|-------------|-------------|
| SessionStart | 25% | 10% | 15% | 10% | 40% |
| PromptSubmit | 30% | 25% | 20% | 10% | 15% |
| Stop | 20% | 10% | 10% | 25% | 35% |

## Time decay

MCP search in 10.1 ranks with a cross-encoder by default, and that policy turns the time decay off: the order comes from the fused vector and keyword hits, re-scored by the cross-encoder (see [Search & Retrieval](#/docs/search)). `CSR_RETRIEVAL_LEGACY=1` brings back the older policy, which time-weights results with:

```
score = raw_score * ((1 - 0.3) + 0.3 * 2^(-age_days / 90))
```

That is a 90-day half-life. Under the legacy policy, results that were retrieved and led to successful sessions also get a TAD (Temporal Attention Decay) boost.

The prompt hook has its own recency signal: `2^(-age_days / 14)`, a 14-day half-life, weighted as in the Injection Engine table above.

## Kill switches

Each one is an environment variable set to `1`. For the daemon, set it and run `csr-engine setup` again (see "The daemon" above).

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

## Design Decisions

**Why Rust?** Agents invoke the same engine executable for local services and tools.

**Why SQLite?** Corpus and Bridge data use separate stores. A live database can have committed pages in its write-ahead log. Use an online backup.

**Why HNSW?** The graph supports approximate nearest-neighbor lookup.

**Why FastEmbed?** Initial model acquisition can use the network. Subsequent local embedding uses the downloaded model.

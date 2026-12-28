# Project Structure

A map of the source folders in `csr-engine/src/`.

## Module map

![The source folders of csr-engine, grouped by what they do](images/diagrams/modules.svg)

| Module | Role |
|---|---|
| `import/` | Readers and watchers for Claude Code, subagents, plans, Codex and agy |
| `parts/` | Message search: its index, builder, models, re-ranker and result page |
| `search/` | The earlier chunk search: vectors, keywords, identifiers and its re-ranker |
| `embeddings/` | MiniLM (`all-MiniLM-L6-v2`, 384 dimensions) and static vectors for the earlier search |
| `index_gen/` | USearch vector files, and the opt-in Gemma vectors (`CSR_GEMMA_DIMS=768` or `256`) |
| `storage/` | The SQLite database, episodes and the code graph |
| `mcp/` | The stdio server with 16 tools, and 5 Bridge tools |
| `hooks/` | Claude Code hooks, and the default Codex and agy memory hooks |
| `injection/` | Scores and limits the context that hooks add |
| `transcript/`, `mirror.rs` | Transcript views and the compressed copies |
| `daemon/` | Background jobs |
| `bridge/` | Bridge store, lead, workers and API lanes |
| `companion/` | The Companion and its usage meters |
| `codemap/` | A map of definitions per worktree, keyed by git blob |
| `extraction/` | Events, provenance and code parsing |
| `dream/`, `journal/` | Checks past claims against git, and the local journal page |
| `status/` | The `status` report |

## Code parsing

`extraction/ast_analysis.rs` reads function, type and import names from code in conversations, with tree-sitter grammars. It handles Rust, Python, TypeScript, TSX, JavaScript (with `.mjs`) and Go.

## Key patterns

- **Engine.** `Engine` owns `Storage`, `EmbeddingEngine` and `SearchEngine`.
- **Thread safety.** `Storage` wraps its connection in a `Mutex`. `EmbeddingEngine::embed` takes `&self` and locks the model itself. `SearchEngine` sits behind a `tokio::sync::RwLock`.
- **Hook errors.** A hook failure normally does not block the agent. The Bridge can hold `Stop` once for an urgent note.
- **Vectors.** SQLite holds the source records. Chunk vectors use USearch files when they are present, and HNSW for notes and as a fallback. Message search keeps its own vectors in `parts-v1`.

## Where to go next

- [Set up for development](#/docs/dev-setup) to build and test.
- [See the architecture](#/docs/architecture) to follow a session from capture to search.

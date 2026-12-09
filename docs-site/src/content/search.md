# Find a turn by wording, file or date

Start with the clue you remember. Use the matching session to inspect the source turn.

**Works in** Claude Code and Codex for imported sessions. agy search covers known workspaces or enrolled sessions.

## Start with a clue

| What you remember | What to ask your agent to call |
|---|---|
| A phrase, error or identifier such as `token_bucket` | `csr_reflect_on_past` with that wording |
| A filename such as `config.yaml` | `csr_search_by_file` with the path |
| A date or time window | `search_by_recency` with your query and time bounds |
| The project you worked on this week | `get_recent_work` for recent sessions |
| A theme across projects | `csr_search_by_concept` with the concept |
| Whether an identifier came up at all | `csr_quick_check` with that identifier |

## Narrow the search

Try a symptom and an operation, such as “Docker container OOM during build”. Try a decision if you remember the alternatives: “how we decided between JWT and sessions”. Recall normally searches the current project and its aliases. Set `project="all"` to include other imported projects.

## Check the source turn

Take the session ID from a result. Ask for `csr_transcript` with `view="yourasks"` to find your request, then `view="slice"` for its turn range. If the search is empty, try a literal filename and check the import counts with `csr-engine status`. An agy session can be readable from the mirror even when its workspace is outside the index.

## How are results ranked?

Three channels feed one ranking:

1. **Semantic** matches an embedded query to chunk vectors in the active USearch generation or HNSW index. A failed generation can leave chunks on keyword-only search. Stored reflections use HNSW.
2. **Keyword (FTS5)** searches indexed chunks and stored reflections for terms such as error codes and paths.
3. **Identifier postings** contribute matches for code names. Stored reflections participate in semantic and keyword search.

Stages and controls used by `csr_reflect_on_past` include the following. Explicit stored memories and identifier matches receive separate treatment.

| Step | What happens |
|------|--------------|
| Scope | With no `project`, the search covers the current project and its aliases. It covers every project only when no current project resolves. |
| Vector candidates | Score is 1 minus cosine distance. Anything below `min_score` (default 0.3) is dropped here. |
| Project weight | Inside the scope 1.0x, outside 0.3x. With scope `all`, the current project gets 1.15x. |
| Keyword candidates | Rows found only by keyword get a flat score (0.45 for chunks). |
| Filters | Echo and synthetic filtering have separate switches: `CSR_NO_ECHO_FILTER` and `CSR_NO_SYNTHETIC_FILTER`. |
| Fusion | Reciprocal-rank fusion combines vector, keyword and weighted identifier matches (k = 60). Results collapse by session and partition by validity. |
| Cross-encoder | A compiled-in reranker (`ettin-reranker-32m`, tuned) re-scores the top 24 and reorders the sessions. Without the model it keeps the fused order. |
| Exact prefix | A reflection whose text starts with your query goes to the top. |
| Dedupe | A plan folds into the conversation that wrote it, a subagent into its parent, and a Codex copy into the same Claude text. |
| Cut | The first `limit` results (default 5). |

### Legacy policy

`CSR_RETRIEVAL_LEGACY=1` turns the cross-encoder off and brings back the 9.x ranking: time decay, TAD and provenance re-ranking. The decay multiplier is `0.7 + 0.3 * 2^(-age_days / 90)`:

| Age | Multiplier |
|-----|-----------|
| Today | 1.0x |
| 1 week | 0.98x |
| 1 month | About 0.94x |
| 3 months | 0.85x |
| 1 year | 0.72x |

Provenance re-ranking, in the legacy policy:
- **Scaffold demotion** lowers the score of proposals and plans.
- **Primacy boost** raises the score of an originating conversation. Other ranking signals still apply.
- **Supersession** - chunks marked superseded by later work rank lower

TAD (Temporal Attention Decay), in the legacy policy, tracks what you've retrieved before:
- Used + session succeeded → boost
- Used + session failed → reduce
- Never retrieved → neutral

## What if a tool returns partial information?

A `[keyword]` result can mean the vector path is unavailable. The server can suggest project, file, session and time arguments. Concept completion returns an empty list. Selected tools also support the opt-in MCP Tasks extension. Check `status://system-health` for engine health, and restart a stale session if the result reports an upgrade.

A storage request can proceed when confirmation is unsupported or fails. Only a matching accepted digest earns user-confirmed provenance for a resolution. See the [tool fields and gates](#/docs/mcp-tools).

## How should I read a quick-check score?

| Score | Meaning |
|-------|---------|
| 0.85 and above | Baseline high-similarity label |
| 0.45 to below 0.62 | Weak overlap in quick-check |
| Below 0.45 | Quick-check can abstain |
| 0.30 | Default configurable vector candidate cutoff for recall |

## Where to go next

- [Read the source](#/docs/recovery) to check the request and the turns on either side.

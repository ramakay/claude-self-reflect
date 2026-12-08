---
title: Search & Retrieval
---

## Hybrid Search

Three channels feed one ranking:

1. **Semantic** matches an embedded query to chunk vectors in the active USearch generation or HNSW index. A failed generation can leave chunks on keyword-only search. Stored reflections use HNSW.
2. **Keyword (FTS5)** searches indexed chunks and stored reflections for terms such as error codes and paths.
3. **Identifier postings** contribute matches for code names. Stored reflections participate in semantic and keyword search.

## Scoring Pipeline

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

## Search Tools

| Tool | Best For |
|------|----------|
| `csr_reflect_on_past` | General semantic search |
| `csr_quick_check` | Fast yes/no check |
| `search_by_recency` | Time-bounded queries |
| `csr_search_by_file` | File-based search |
| `csr_search_by_concept` | Theme-based discovery |
| `get_recent_work` | Activity overview |
| `get_timeline` | Day-by-day activity |
| `csr_search_insights` | Aggregated patterns |

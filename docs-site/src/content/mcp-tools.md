---
title: MCP Tools Reference
---

16 tools, available to Claude Code, Codex, and agy (with the Bridge on) through MCP. When the Bridge is on, the server lists five more (below).

## Search Tools

### csr_reflect_on_past
Semantic search across all past conversations.

| Param | Type | Default | Description |
|-------|------|---------|-------------|
| query | string | required | Search query |
| limit | int | 5 | Max results (1-50) |
| project | string | auto | Project filter. "all" for cross-project |
| min_score | float | 0.3 | Minimum similarity (0-1) |

### csr_quick_check
Fast existence check — count + top match only, with measured abstention.

The score floor is derived from probing topics that were never discussed
against the full corpus. Below the floor the tool refuses rather than
fabricates:

```xml
<quick_search>
  <found>false</found>
  <count>0</count>
  <best_rejected_score>0.31</best_rejected_score>
  <floor>0.45</floor>
</quick_search>
```

Every positive answer carries `<conversation_id>`, `<chunk_id>` and `<project>`
of the evidence, so you can open it with `csr_transcript` or `csr_reflect_on_past`.

When the query is, or holds, an exact identifier (a digit run of eight or more,
a token such as `Bond-ZZHE87751` or `INV_2024_0007`, a UUID, a commit SHA),
`<found>true</found>` means the identifier appears in the returned text, as a
whole token. The answer then carries `<exact>true</exact>` and
`<matched_identifiers>`. If no stored text holds it, the answer is
`<found>false</found>` with `<exact>false</exact>`; a chunk that is only similar
is listed under `<nearest_related>`, labelled as not containing the
identifier. Restatements of your own question do not count as evidence.

Scores in the weak band (0.45–0.62) are returned but carry an explicit
warning — matches there are not distinguishable from never-discussed topics,
so the preview is the evidence, not the score:

```xml
<relevance>weak</relevance>
<warning>weak match — may be spurious. Scores in 0.45–0.62 are not
distinguishable from topics that were never discussed. Read the preview
before treating this as evidence the topic came up.</warning>
```

### search_by_recency
Time-constrained search. Supports: "today", "last week", "last 3 months", etc.

The header prints the exact UTC bounds that were searched. "last month" and
"last week" are calendar periods: on 17 November, "last month" is 1 October up
to 1 November, so a session from 2 November is outside it ("last 2 months" or
"last 30 days" holds it). When the window holds nothing that clears the
relevance floor, the answer says so and names the next wider window.

### Result pages (csr_reflect_on_past)
A row marked `<tier>weak</tier>` is a keyword-only hit, or a score under the
relevance floor, that holds no identifier of your query. It keeps its place so
paging holds; read it as a lead, not an answer. The first row is never marked.
Rows are in ranked order (the vector, keyword and identifier channels fused by
reciprocal rank, then reranked), and the score `s` of a row is its own
similarity, so it need not fall from row to row; when it does not, the page's
`<meta>` carries an `<order>` note. Identical text held by more than one
conversation is shown once, and `<same-text-collapsed>` counts the copies left
out (`CSR_NO_SAME_TEXT_COLLAPSE=1` shows them all). When copies of one text fill
the first candidate window, the search reads one wider window (three times the
first), so the page still fills with distinct rows that sit beyond the copies.
When copies fill that window too, the page is short and its `<meta>` carries a
`<short-page>` line saying distinct rows may sit beyond it. The pages of `csr_get_more`
carry the same `<tier>weak</tier>` mark and the same `<weak-matches>` and
`<order>` lines in their header; only the first row of the first page is
exempt.

### csr_search_by_file
Find conversations that discussed or modified a file. Uses 2-component matching (parent + filename).

For code files with graph coverage, returns a per-symbol ledger with
two-channel attribution — each symbol shows *how* its origin is known,
never a guess:

```xml
<symbol kind='function' name='rerank_pool'
        attribution='transcript:bb1688ad + git:7dd95a7b'
        body_hash='a469aec4' lines='158-193'/>
<symbol kind='function' name='blend'
        attribution='git:33559079' .../>
```

`transcript:` = earliest recorded change event naming the symbol;
`git:` = the introducing commit from `git log -L` over the symbol's span.
Channels that disagree by more than 48h are shown labeled, never merged.
Symbols with no evidence in either channel render `unattributed` — they do
not inherit their file's first toucher.

In v10.1 the tool also appends a `<code_map>` section from the live code map (no new tool; there are still 16). For each matching path (an absolute path by its worktree, else an exact repo-relative path, else a suffix on a `/` boundary, at most 10) it lists the worktrees holding the file, grouped by blob (`same blob in main, a; differs in b (dirty)`), plus the definitions in the blob most worktrees share. When no conversation touched the file, it says so and the map is the answer. The section is at most 1,500 bytes and read-only. `CSR_NO_CODEMAP=1` removes it.

### csr_search_by_concept
Theme-based cross-project search. E.g., "security patterns", "error handling".

### csr_search_insights
Aggregated patterns from search results.

### csr_get_more
Pagination for additional results.

### csr_code_graph
Conversation-provenance code graph. Query which conversations touched a function or file — AST anchors link code symbols to the sessions that shaped them.

Every edge and origin claim is evidence-labeled: call/import
edges resolve only through recorded witnesses (or state why they cannot —
`external`, `method-dispatched`, `stale`, `local`), symbol origins come from
the two-channel attribution described under `csr_search_by_file`, and the
system abstains visibly (`unattributed`, `unverified:`) instead of guessing.

In v10.1 the tool also appends a `<code_map>` section with the map's definitions of the exact symbol name. When the conversation graph does not know the symbol, the answer comes from the map. The map holds definitions, not call edges, and the answer says so: callers and callees are not in it. The section is at most 1,500 bytes and read-only. `CSR_NO_CODEMAP=1` removes it.

## Activity Tools

### get_recent_work
"What did we work on?" — grouped by day and project.

### get_timeline
Day-by-day activity timeline with statistics.

### get_full_conversation
Retrieve complete JSONL conversation by ID.

### get_session_learnings
Iteration-level memory for Ralph loops.

### csr_transcript

Structured facts from one Claude Code, Codex (`codex:<id>`) or agy (`agy:<id>`) session transcript, without a hand-rolled `jq` or Python parser. Pick a `view`: `stats`, `prompts`, `tools`, `files`, `errors`, `slice` or `grep`. Every view shows its turn numbers, so a follow-up `slice` can zoom in. Large results end with a truncation marker and a `turns` hint to resume. The `prompts` view shows only turns you typed unless you pass `include_system: true`. Read-only.

```python
csr_transcript(session="a1b2c3d4", view="grep", grep="migration")
```

## Storage Tools

### csr_why

Provenance chain — why does this code or decision exist. Reinstatement recall: seed search, blended second hop through the code graph and episode chains.

```python
csr_why("why does the rerank scaffold demotion exist")
```

### csr_resolve

Record a verified verdict about chunks surfaced in search results: `resolved`, `still_open`, or `regressed`. Append-only ledger — future searches annotate these chunks and demote resolved ones within the page; a `regressed` verdict re-opens them. Use after verifying a recalled item against the repo or real world. Pass chunk ids from the `<id>` tags in search results.

```python
csr_resolve(chunk_ids=["..."], status="resolved", evidence="shipped vc75, verified in app.json")
```

### store_reflection
Store insights for future retrieval. Embedded and indexed immediately.

## Tool Selection Guide

| I want to... | Use |
|--------------|-----|
| Find past conversations | `csr_reflect_on_past` |
| Check if we discussed X | `csr_quick_check` |
| Recent activity | `get_recent_work` |
| File-specific search | `csr_search_by_file` |
| Cross-project concepts | `csr_search_by_concept` |
| Which sessions shaped this function | `csr_code_graph` |
| Save a decision | `store_reflection` |

## Bridge tools

Listed only when the Bridge is on and `CSR_NO_BRIDGE` is not set, when the MCP server starts. The caller's identity comes from the agent's process, never from a tool argument.

### csr_bridge_publish
Publish a note (decision, file_changed, blocker, task, waiting_on, context_state, ask or answer) to the other sessions in the same git repository. Secrets are redacted first.

### csr_bridge_pull
Read the room's notes. A list covers the last 24 hours unless you pass `since`, `before` or `thread`. Pass `id` to read one note and its body in pages; `next_offset` continues.

### csr_bridge_ack
Mark one or more notes as read, for the other sessions and the pane.

### csr_bridge_mute
Mute or unmute deliveries to this session. A mute clears the waiting notes, so an unmute brings no burst.

### csr_bridge_take_lead
Make this session the room's lead. It checks the room and the weekly limits, then returns the newest ask, live runs and open questions. `force` is for an explicit "take lead anyway".

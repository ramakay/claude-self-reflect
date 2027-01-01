# MCP tools

Pick the tool that answers your question, then send its fields by name.

## What every tool shares

The server has 16 core tools. The Bridge adds five when you turn it on. One more measurement tool is opt-in. Claude Code, Codex and agy get the same tools once the MCP server is registered. Every reply passes a secret scrub. Most replies stop at 20 KB and say what was cut.

"Your project" means the folder the agent works in. When the server cannot match that folder to a known project, the search covers every project. Pass `project: "all"` to cover every project yourself.

## Search for earlier work

### csr_reflect_on_past

`query: string` · optional `limit: integer`, `project: string`, `alternates: string[]`, `exact: string[]`, `when: string`, `min_score: number`, `passage_offset: integer`, `include_evidence: boolean`

Search past messages and your saved notes. **Looks in your project by default.**

Each message is split into parts of four kinds: your words or the agent's words, the agent's thinking, a tool call, and tool output. A re-ranker orders the parts by how well they answer. This is the message search. [Search](#/docs/search) explains it.

- You get 8 results. For the next ones call [`csr_get_more`](#/docs/mcp-tools#search-for-earlier-work), or repeat the search with a larger `limit` (up to 500).
- There is no score threshold.
- Each result is one part of one message. The page shows it in its exchange: the prompt before it, the agent's last words and your next prompt.
- A repeated text appears once. The page names up to two other conversations that hold it.
- The page holds 20,000 characters. A larger `limit` shortens texts and can drop the last rows.
- A weak page carries `<summary relevance="weak">`.
- While the first index build is still adding vectors, the page says how much is searched by meaning.

Put your own words in `query`. Add these hints when you have them:

| Hint | What it does |
|---|---|
| `alternates` | Up to 3 other wordings. |
| `exact` | Up to 5 names, paths or strings you remember. Case does not matter in the message search. |
| `when` | Moves a matching result up one place. It does not filter. |

`when` accepts `today`, `yesterday`, `this week`, `last week`, `this month`, `last month`, `past 3 days` (also hours, weeks, months, and `last` for `past`), `3 days ago` (also hours), a `YYYY-MM-DD` date or an RFC 3339 time. The page names a time it cannot read, and searches without it. A year or a `YYYY-MM` month is such a time. To filter by time, use `search_by_recency`.

### The earlier search

The earlier search ranks whole conversation passages. It answers `csr_reflect_on_past` when the message search is off, its index is not built, its models are not on disk, or a model fails. It also answers a call with `passage_offset` or `include_evidence`. The other search tools on this page always use it.

In a `csr_reflect_on_past` call, it differs like this:

- It returns 5 results without a `limit`, and drops matches below `min_score` (default 0.3).
- `passage_offset` pages through passages skipped when results were grouped by conversation. `include_evidence` adds older excerpts. Each needs `alternates` or `exact`, and you cannot use both.
- A row can score higher than the row above it. The `<order>` note says why. Check a `<tier>weak</tier>` row against other evidence.
- `<same-text-collapsed>` counts hidden copies. `CSR_NO_SAME_TEXT_COLLAPSE=1` shows them. `<short-page>` means more rows may exist.
- `<pagination>` counts rows you can fetch with `csr_get_more`.

### csr_quick_check

`query: string` · optional `min_score: number`, `project: string`, `alternates: string[]`, `exact: string[]`, `when: string`

Ask "have we done this before?". **Looks in your project by default.** The reply has a count and the top match. The score threshold defaults to 0.3. A match by meaning needs 0.45. Read the preview when the score is between 0.45 and 0.62. An `exact` identifier must match as a whole token. If it is absent, `nearest_related` can hold a similar result even when `found` is false.

### search_by_recency

`query: string` · optional `time_range: string`, `since: string`, `until: string`, `limit: integer`, `min_score: number`, `project: string`

Search inside a time window. **Looks in every project by default.** A `project` must be the exact stored name.

With no time fields, the window is the last seven days. `limit` defaults to 10 and `min_score` to 0.3. A range such as `last month` uses calendar bounds. `since` and `until` take dates, times or phrases like `when`. The reply prints the window in UTC.

### csr_search_by_file

`file_path: string` · optional `limit: integer`, `project: string`. Default limit 10.

Find the sessions that edited a file. **Looks in every project by default.** Where attribution exists, the symbol ledger labels the earliest recorded edit and the introducing Git commit separately. Missing origin evidence is marked `unattributed`. The optional `<code_map>` section groups matching worktrees by blob and can supply definitions even when there is no conversation history. `CSR_NO_CODEMAP=1` disables that section.

### csr_search_by_concept

`concept: string` · optional `limit: integer`, `project: string`, `include_files: boolean`. Default limit 10.

Search by an idea, such as "testing". **Looks in your project by default.** `include_files` has no effect.

### csr_search_insights

`query: string` · optional `project: string`. 

See patterns across matching work. **Looks in your project by default.**

### csr_get_more

`query: string` · optional `offset: integer`, `limit: integer`, `min_score: number`, `project: string`. By default it goes on after what a first page of the default size showed: up to eight results for the message search, and five for the earlier search. The default limit is 3 and minimum score is 0.3.

Get the next results of a `csr_reflect_on_past` page, in the same order. **Looks in your project by default.** Keep the same `query` and `project`. Set `offset` explicitly to the number of results you already have if you requested a different first-page limit or are continuing beyond the second page. One question has about 30 passages. After them the reply says `No results at offset N`. When the first call used `alternates`, `exact` or `when`, repeat that call with a larger `limit` instead.

### csr_code_graph

Optional `symbol: string`, `file: string`, `mode: string`, `depth: integer`, `limit: integer`. Supply at least one of `symbol` and `file`.

Ask what calls a function and what it calls. **Looks in every project** unless your client sets `MCP_CLIENT_CWD`. The default mode is `neighbors`, with `callers` and `callees` also available. The limit defaults to 20. Traversal is one hop. The handler reserves `depth` for future use.

Edges and origins carry evidence labels. A code-map definition can establish that a symbol exists even when no call edge or originating session is known.

## Inspect activity and read turns

### get_recent_work

Optional `limit: integer`, `project: string`, `group_by: string`, `include_reflections: boolean`. 

See your recent work. **Looks in every project by default.** The default limit is 10 and the default grouping is `conversation`. Use `day` for daily totals and a project list. Other grouping strings, including `session`, use conversation groups. The handler ignores `include_reflections`.

### get_timeline

Optional `time_range: string`, `project: string`, `granularity: string`, `include_stats: boolean`. 

See activity over time. **Looks in every project by default.** A `project` must be the exact stored name. The default window is `last week`, in `day` buckets. Granularity accepts `hour`, `day`, `week` and `month`. The handler ignores `include_stats`.

### get_full_conversation

`conversation_id: string` · optional `project: string`. 

Read the conversation behind an ID from a search result. It finds the ID in any project. The project can narrow the file lookup. If only indexed chunks survive, the response labels the reconstruction as lossy. Use `csr_transcript` for bounded reads.

### get_session_learnings

`session_id: string` · optional `limit: integer`. 

Read what one session learned. It finds the ID in any project. The limit defaults to 50. A session with no stored learnings lists its indexed entries, at most 40, newest first.

### csr_transcript

Required strings are `session` and `view`.

Read a session's turns as one of nine views, also after a compaction. It finds the session in any project. Use a session ID or a JSONL path. The reader checks the source and its scrubbed mirror. When both are gone, an exact ID or a unique prefix of at least eight characters can recover partial text from indexed chunks. A reconstruction is labeled and can omit turns.

| View | What you can read |
|---|---|
| `receipt` | The last compaction's source turns, with slice calls for recent requests, edits and errors. |
| `stats` | Session counts and transcript statistics. |
| `prompts` | User prompts. By default it hides harness messages and queued duplicates. |
| `yourasks` | Requests attributed to the person. |
| `tools`, `files` | Tool activity or files touched. An optional tool-name filter narrows either view. |
| `errors` | Recorded errors with turn references. |
| `slice` | Turn text and tool payloads in an inclusive turn range, or the last N turns. |
| `grep` | Turns matching the regular expression in `grep`. |

| Optional field | Type | Effect when supplied |
|---|---|---|
| `project` | string | Filter the project directory for ID lookup. An explicit path takes precedence. |
| `role` | string | Filter to `user`, `assistant`, `system` or `all`. Default `all`. |
| `turns`, `last` | string, integer | For example, `"40..52"` or `"40.."`. An explicit range takes precedence over `last` in a slice. |
| `grep`, `tool` | string | Match turn text by regex or filter tools/files by tool name. |
| `json` | boolean | Emit structured JSON. Default false. |
| `budget_chars` | integer | Limit the response in characters. Default 30,000. MCP caps it at 40,000. |
| `result_chars` | integer | Slice display budget for turn text and each tool input or result. Default 4,000, maximum 200,000. |
| `offset` | integer | Character offset into the first turn of a slice. Default 0. |
| `include_system` | boolean | Include non-human prompt rows or show queued transport echoes in a slice. Default false. |
| `sidechains` | boolean | Reserved. Passing true returns an error. |

For example, call `csr_transcript` with `{"session":"a1b2c3d4","view":"grep","grep":"migration"}`.

In a text `slice`, complete tool output of at least 256 bytes that appears again on the same page is shown once. Later results name the turn that holds it. Set `result_chars`, ask for `json`, or set `CSR_NO_ECHO_FOLD=1` to get every copy.

To continue a truncated slice, reuse the returned `resume_turns` and `resume_offset` as `turns` and `offset`, or follow the text reply's next call.

## Store or resolve a finding

### csr_why

`query: string` · optional `project: string`, `limit: integer`. 

Ask why a piece of code or a decision exists. **Looks in your project by default.** You get trails of evidence, not a proven answer. The default limit is 10, between 1 and 50.

An entry can carry the same mark as a search result. `[evolved]` means a later commit changed the function. `[stale anchor]` means the function is gone. Both name the commit. A mark does not change the order. `CSR_DREAM_CONSUMPTION=off` hides the marks.

### csr_resolve

`chunk_ids: string[]`, `status: string`, `evidence: string` · optional `claim: string`. 

Settle an open item by hand. Use chunk IDs from the result's `<id>` fields. Give the verification evidence and one status: `resolved`, `still_open` or `regressed`. The verdict covers the entire chunk. Use `still_open` if any claim remains unresolved. Only a user confirmation matching the submitted verdict can change ranking, annotations or the Settled recap. Other responses are recorded as agent observations. A confirmed `regressed` verdict reopens the chunk.

### store_reflection

`content: string` · optional `tags: string[]`. Tags default to an empty list. 

Save a note when you tell the agent to "remember this". Searches read your saved notes. For content over 2,000 UTF-8 bytes, clients that support confirmation can decline or cancel the write. It can return “Reflection not stored” when the vector service is unavailable. Check the reply before relying on the write.

## Which tool fits the question?

| Reader task | Tool |
|---|---|
| See recent activity or activity over time | `get_recent_work` or `get_timeline` |
| Find related concepts or aggregate patterns | `csr_search_by_concept` or `csr_search_insights` |
| Save a decision for future recall | `store_reflection` |
| Find work on a topic or check a remembered identifier | `csr_reflect_on_past` or `csr_quick_check` |
| Search inside a time window | `search_by_recency` |
| Ask why something exists | `csr_why` |
| Open the supporting turns for a hit | `csr_transcript` |
| Find the sessions behind a change | `csr_search_by_file` or `csr_code_graph` |
| Record what you verified about a result | `csr_resolve` |

### csr_hook_prompt

Opt-in measurement tool. Only `CSR_MCP_HOOK_TOOL=1` enables it. Required strings are `prompt`, `session_id` and `cwd` (absolute working directory). The optional string `prompt_id` identifies the host prompt. It runs the prompt-hook request through MCP to measure the transport.

## Work with a Bridge room

The server checks Bridge consent when listing tools and dispatching calls. A client can cache an older tool list. The Bridge binds the caller to its session and room. These five tools take no caller-identity argument.

### csr_bridge_publish

Required strings are `kind` and `summary`. Kinds are `decision`, `file_changed`, `blocker`, `task`, `waiting_on`, `context_state`, `ask` and `answer`. Summaries fit in 240 UTF-8 bytes.

| Optional field | Type | Use |
|---|---|---|
| `data` | object | Structured fields. Defaults to an empty object. |
| `to`, `wake` | string, boolean | Address a session. Asks and tasks can wake live idle peers by default, up to six automatic wakes per recipient per hour. Set `wake: true` to request a wake or `wake: false` to skip it. The reply's `wake` reports submission or the reason it was skipped. |
| `body`, `body_kind` | string | Attach up to 64 KiB of sanitized text. Body kind defaults to `transcript`. Other kinds are `diff`, `file` and `tool_output`. |
| `caused_by`, `event_key` | string | Link a parent item or supply a stable key for retrying a publish. |
| `ttl_secs` | number | Request an expiry in seconds, subject to the kind's retention policy. |

### csr_bridge_pull

All arguments are optional. `goals_after: integer` reads the room's shared goals, eight at a time, starting at 0. With `id: string`, read one item and its body. Use `offset: integer` (default 0) and the returned `next_offset` for byte paging.

For a list, use `kinds: string[]`, `limit: integer` (default 20, clamped to 1 through 50), `since_seq: integer`, `since: number` (inclusive Unix seconds), `before: number` (exclusive Unix seconds), or `thread: string`. Lists normally cover the last 24 hours. A task-only list or an explicit time or thread filter opens history. A task-only history request without time or thread filters starts at sequence 0 if `since_seq` is omitted. Resume with `next_since_seq`.

A list with no `kinds`, `since_seq`, `since`, `before` or `thread` first shows the notes that have your session ID in `to` and that you have not acknowledged. They come from the notes this list covers, newest first, and take at most half of `limit`. The rest of the list follows without repeats. `next_since_seq` follows that rest, so a note you saw first can show again on a later page. It can be 0 when large notes fill the first page.

### csr_bridge_ack

`ids: string[]`. Acknowledge one or more item IDs for the bound caller. Other sessions and the Companion can see that acknowledgment.

### csr_bridge_mute

Optional `muted: boolean`, `minutes: number`. Read recent room items with `csr_bridge_pull` before muting. The default is to mute indefinitely. A positive duration limits the mute. Muting clears waiting deliveries. Pass `muted: false` to resume new deliveries.

### csr_bridge_take_lead

Optional `force: boolean`, default false. First check the current lead with `csr-engine companion bridge team`. Taking the lead checks eligibility, transfers live worker routing to your session and returns the handoff. Use `force: true` only when the owner explicitly requests an override of the active lead.

## Where to go next

- [Read the original turns](#/docs/recovery) after a compaction.
- [Understand the search](#/docs/search) behind `csr_reflect_on_past`.

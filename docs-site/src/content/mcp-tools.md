# Choose an MCP tool and build its call

Check a tool’s fields, defaults and registration requirements. Use the transcript views to inspect a result.

**Works in** Claude Code, Codex and agy with MCP registered. Bridge tools require Bridge consent.

The server offers 16 core tools. Five more are available with the Bridge enabled. A separate opt-in tool measures prompt-hook transport. Send named JSON fields. Each signature identifies optional fields.

## Search for earlier work

### csr_reflect_on_past

`query: string` · optional `limit: integer`, `min_score: number`, `project: string`

Search past conversations and reflections. The default limit is 5. Accepted limits are 0 through 500. The vector candidate threshold defaults to 0.3. Omit `project` for automatic scope, or pass `"all"` for cross-project recall.

### csr_quick_check

`query: string` · optional `min_score: number`, `project: string`

Check whether a topic appears in the corpus. The candidate threshold defaults to 0.3. The semantic path abstains below its 0.45 evidence floor. Positive results include a preview and identifiers for the conversation, chunk and project. In the weak score band (0.45 to 0.62), read the preview before drawing a conclusion. An exact-identifier query requires a whole-token match. When an identifier is present, the reply includes `exact` and `matched_identifiers`. If it is absent, `nearest_related` can contain a similar result even when `found` is false.

### search_by_recency

`query: string` · optional `time_range: string`, `since: string`, `until: string`, `limit: integer`, `min_score: number`, `project: string`

With no time arguments, search the last seven days through now. The limit defaults to 10 and the score threshold to 0.3. A named range such as `last month` uses calendar bounds. Supply dates, timestamps or relative expressions in `since` and `until` to narrow the range. The response prints the UTC bounds. An inverted window is rejected. An empty named window can include a hint for the next wider search.

### Result pages (csr_reflect_on_past)

Rows follow rank order. A row's similarity score can therefore exceed the score above it. The `<order>` note explains that case. A `<tier>weak</tier>` row needs corroboration. The first row on the first page is exempt from this marker.

Identical text can be collapsed across conversations. Check `<same-text-collapsed>` for the count, and `<short-page>` when distinct rows may lie beyond the candidate window. `CSR_NO_SAME_TEXT_COLLAPSE=1` shows the copies. Use `csr_get_more` with the same query and scope to continue.

### csr_search_by_file

`file_path: string` · optional `limit: integer`, `project: string`. Default limit 10.

Find recorded work on a file. Where attribution exists, the symbol ledger labels the earliest recorded edit and the introducing Git commit separately. Missing origin evidence is marked `unattributed`. The optional `<code_map>` section groups matching worktrees by blob and can supply definitions even when there is no conversation history. `CSR_NO_CODEMAP=1` disables that section.

### csr_search_by_concept

`concept: string` · optional `limit: integer`, `project: string`, `include_files: boolean`. Default limit 10. Search for work related to a theme. The handler accepts `include_files` and does not use it to change the result.

### csr_search_insights

`query: string` · optional `project: string`. Return aggregated patterns from matching work.

### csr_get_more

`query: string` · optional `offset: integer`, `limit: integer`, `min_score: number`, `project: string`. Defaults are offset 3, limit 3 and minimum score 0.3. Set the offset to the number of rows you have already requested. Offset and limit each accept 0 through 500.

### csr_code_graph

Optional `symbol: string`, `file: string`, `mode: string`, `depth: integer`, `limit: integer`. Supply at least one of `symbol` and `file`. The default mode is `neighbors`, with `callers` and `callees` also available. The limit defaults to 20. Traversal is one hop. The handler reserves `depth` for future use.

Edges and origins carry evidence labels. A code-map definition can establish that a symbol exists even when no call edge or originating session is known.

## Inspect activity and read turns

### get_recent_work

Optional `limit: integer`, `project: string`, `group_by: string`, `include_reflections: boolean`. Read recent indexed activity. The default limit is 10 and the default grouping is `conversation`. Use `day` for daily totals and a project list. Other grouping strings, including `session`, use conversation groups. The handler ignores `include_reflections`.

### get_timeline

Optional `time_range: string`, `project: string`, `granularity: string`, `include_stats: boolean`. The default window is `last week`, in `day` buckets. Granularity accepts `hour`, `day`, `week` and `month`. The handler ignores `include_stats`.

### get_full_conversation

`conversation_id: string` · optional `project: string`. Use a conversation ID from a search result. The project can narrow the file lookup. If only indexed chunks survive, the response labels the reconstruction as lossy. Use `csr_transcript` for bounded reads.

### get_session_learnings

`session_id: string` · optional `limit: integer`. Read iteration learnings for that session. The limit defaults to 50.

### csr_transcript

Required strings are `session` and `view`. Use a session ID or a JSONL path. The reader checks the source and its scrubbed mirror. When both are gone, an exact ID or a unique prefix of at least eight characters can recover partial text from indexed chunks. A reconstruction is labeled and can omit turns.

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

For example, call `csr_transcript` with `{"session":"a1b2c3d4","view":"grep","grep":"migration"}`. To continue a truncated slice, reuse the returned `resume_turns` and `resume_offset` as `turns` and `offset`, or follow the text reply's next call.

## Store or resolve a finding

### csr_why

`query: string` · optional `project: string`, `limit: integer`. Trace evidence for a decision through search, code and episode links. The default limit is 10. After page validation, the handler clamps it to 1 through 50.

### csr_resolve

`chunk_ids: string[]`, `status: string`, `evidence: string` · optional `claim: string`. Use chunk IDs from the result's `<id>` fields. Give the verification evidence and one status: `resolved`, `still_open` or `regressed`. The verdict covers the entire chunk. Use `still_open` if any claim remains unresolved. Only a user confirmation matching the submitted verdict can change ranking, annotations or the Settled recap. Other responses are recorded as agent observations. A confirmed `regressed` verdict reopens the chunk.

### store_reflection

`content: string` · optional `tags: string[]`. Tags default to an empty list. The tool embeds and indexes a stored insight. For content over 2,000 UTF-8 bytes, clients that support confirmation can decline or cancel the write. It can return “Reflection not stored” when the vector service is unavailable. Check the reply before relying on the write.

## Which tool fits the question?

| Reader task | Tool |
|---|---|
| See recent activity or activity over time | `get_recent_work` or `get_timeline` |
| Find related concepts or aggregate patterns | `csr_search_by_concept` or `csr_search_insights` |
| Save a decision for future recall | `store_reflection` |
| Find work on a topic or check a remembered identifier | `csr_reflect_on_past` or `csr_quick_check` |
| Open the supporting turns for a hit | `csr_transcript` |
| Find the sessions behind a change | `csr_search_by_file` or `csr_code_graph` |
| Record what you verified about a result | `csr_resolve` |

### csr_hook_prompt

Opt-in measurement tool. Only `CSR_MCP_HOOK_TOOL=1` enables it. Required strings are `prompt`, `session_id` and `cwd` (absolute working directory). The optional string `prompt_id` identifies the host prompt. It runs the prompt-hook request through MCP.

## Work with a Bridge room

The server checks Bridge consent when listing tools and dispatching calls. A client can cache an older tool list. The Bridge binds the caller to its session and room. These five tools take no caller-identity argument.

### csr_bridge_publish

Required strings are `kind` and `summary`. Kinds are `decision`, `file_changed`, `blocker`, `task`, `waiting_on`, `context_state`, `ask` and `answer`. Summaries fit in 240 UTF-8 bytes.

| Optional field | Type | Use |
|---|---|---|
| `data` | object | Structured fields. Defaults to an empty object. |
| `to`, `wake` | string, boolean | Address a session. Request `wake: true` only on the owner's instruction. Wake requires a recipient and checks its idle pane. |
| `body`, `body_kind` | string | Attach up to 64 KiB of sanitized text. Body kind defaults to `transcript`. Other kinds are `diff`, `file` and `tool_output`. |
| `caused_by`, `event_key` | string | Link a parent item or supply a stable key for retrying a publish. |
| `ttl_secs` | number | Request an expiry in seconds, subject to the kind's retention policy. |

### csr_bridge_pull

All arguments are optional. With `id: string`, read one item and its body. Use `offset: integer` (default 0) and the returned `next_offset` for byte paging.

For a list, use `kinds: string[]`, `limit: integer` (default 20, clamped to 1 through 50), `since_seq: integer`, `since: number` (inclusive Unix seconds), `before: number` (exclusive Unix seconds), or `thread: string`. Lists normally cover the last 24 hours. A task-only list or an explicit time or thread filter opens history. A task-only history request without time or thread filters starts at sequence 0 if `since_seq` is omitted. Resume with `next_since_seq`.

### csr_bridge_ack

`ids: string[]`. Acknowledge one or more item IDs for the bound caller. Other sessions and the pane can see that acknowledgment.

### csr_bridge_mute

Optional `muted: boolean`, `minutes: number`. Read recent room items with `csr_bridge_pull` before muting. The default is to mute indefinitely. A positive duration limits the mute. Muting clears waiting deliveries. Pass `muted: false` to resume new deliveries.

### csr_bridge_take_lead

Optional `force: boolean`, default false. First check the current lead with `csr-engine companion bridge team`. Taking the lead checks eligibility, transfers live worker routing to your session and returns the handoff. Use `force: true` only when the owner explicitly requests an override of the active lead.

## Where to go next

- [Try a read-back](#/docs/recovery) to use a receipt to read the original turns.

# Search

Ask in your own words, get the passages that answer, then read the original turn.

## Which search answers

There are two searches.

- The **message search** reads each part of a message on its own. `csr_reflect_on_past` and the terminal command `csr-engine recall` use it.
- The **earlier search** reads conversation chunks. The other search tools and the hooks use it.

Claude Code and Codex search their imported sessions. agy search covers known workspaces and sessions in the Bridge. Subagent sessions, saved plans and `store_reflection` notes are searched as well.

| What you remember | Tool |
|---|---|
| A question, phrase or pasted error | `csr_reflect_on_past` |
| A filename such as `config.yaml` | `csr_search_by_file` |
| A time window | `search_by_recency` |
| Recent work on a project | `get_recent_work` |
| A theme | `csr_search_by_concept` |
| Whether something came up at all | `csr_quick_check` |

Ask from your terminal without an agent:

```sh
csr-engine recall "Why do retries wait a random time?"
```

Each hit includes an `Open it: csr-engine show <id>` command. Add `--around 2` to that command to read surrounding messages. The output names the live transcript or the saved copy. Recall defaults to the current project, or all projects if the folder matches none. Use `--all` to widen the search and `--json` for scripts. The message index and models must already be on disk.

## Follow a decision back to the original turn

In this example a refund job waits a random time before each retry. In the code that can look like a mistake. In a new session, ask your agent for the reason.

> Why is the retry wait random? Search with `csr_reflect_on_past`. Use `RefundJob` as an exact hint and show me the original exchange.

Two messages mention retries. “Retry only transient errors” says **when** to retry. The original decision says **why the wait is random**.

> Add jitter to the RefundJob backoff. With a fixed wait, every failed refund retried in the same second.

Read the turns around it. Here the payment provider came back up, and the refunds knocked it over again with HTTP 503 (“Service Unavailable”). Keep the random wait, and [send the source turn to Codex through the Bridge](#/docs/bridge#send-a-pointer-to-the-next-agent).

## Narrow the search

Leave your question in `query` as you asked it. Add hints beside it.

| Field | What it does |
|---|---|
| `alternates` | Up to 3 rewordings. |
| `exact` | Up to 5 identifiers or strings you remember. |
| `when` | Moves a result from that time up one place. It does not filter. |
| `project` | `"all"` searches every project. A name searches that project. |

**Paste an error. The passage that holds it leads the page.** For this the text needs at least four different words, one stored piece must hold all of it, and no more than eight conversations can hold it. Case and spacing do not matter. You can paste it as the query or in `exact`.

**A question stays in your project unless you ask for all.** The project includes its aliases. Pass `project="all"` to widen. If your folder matches no project, the search covers all. Notes with no project appear in every project. Recent work, timeline, time-window and file search cover all projects by default.

`when` accepts `today`, `yesterday`, `this week`, `last week`, `this month`, `last month`, `last N days` (also hours, weeks, months), `N days ago`, `N hours ago` and `YYYY-MM-DD`. The page names a time it cannot read, such as a year or `YYYY-MM`, and searches without it. To filter by time, use `search_by_recency`.

## How a question is answered

![The path of one question: it is matched against four kinds of message parts by meaning and by words, pooled, re-ranked, and returned as eight results](images/diagrams/question.svg)

The message index is a second index beside the database, in the folder `parts-v1`. It holds your words, the agent’s words, its thinking, its tool calls and their output. A long part is cut into pieces of 1,200 characters that share 150.

| Step | What happens |
|------|--------------|
| Search | Each of four kinds (text, thinking, tool call, tool output) is searched by meaning and by keyword. The two lists are joined by rank. |
| Pool | 30 pieces, shared between the kinds. Each of the `alternates` adds six. Pieces that hold an `exact` string or your whole question join too. |
| Re-rank | A model reads the question with each piece. There is no age weighting. |
| Cut | 8 results, unless you pass `limit`. |
| Page | As room allows, each result shows the prompt that opened its exchange, the assistant’s last answer and your next prompt. The page is at most 20,000 characters. |

The message search ignores `min_score`. The method follows [Funes 1.14.0](https://github.com/huggingface/funes) (Apache-2.0).

The embedding model is chosen once, when the index is first built. The engine reads your newest 500 prompts. When 20% or more are not in English, it uses `multilingual-e5-small`. Otherwise, and with fewer than 20 usable prompts, it uses `bge-small-en-v1.5`. `csr-engine status` shows the choice under `message_parts`.

The models download once from Hugging Face. See [what the first run downloads](#/docs/installation#what-the-first-run-downloads).

## Choose full or quick ranking

A supported Mac GPU uses `full` ranking by default. It reads the pool with `gte-reranker-modernbert-base`. A machine without a supported GPU uses `quick` ranking by default, including on Linux. It reads the same pool with `ettin-reranker-32m-v1`, a smaller model.

We measured both on 676 public questions, also used during development. The CPU was eight virtual cores of an AMD EPYC 7R13.

| Ranking | Source found in the first eight | Typical time per question across sets |
|---------|----------------------------------|-------------------------------------------------------|
| `full` | 604 of 676 | 5.5 to 11 seconds |
| `quick` | 585 of 676 | 1.1 to 1.5 seconds |

In a separate timing on the same CPU hosts, a typical warm query took 1.9 seconds with 10.1.5, 2.5 seconds with quick ranking and 11.7 seconds with full ranking. We timed 25 questions on each of three sets and left out the first of each. [Search benchmarks](#/docs/recall-eval) has the method.

Choose full if recall matters more than waiting time:

1. Set `CSR_PARTS_RANKING=full` in the environment of the MCP server and the daemon. If the daemon holds the models, its value decides.
2. Run `csr-engine status` to check which setting took effect.

Without a GPU, this downloads a 602 MB re-ranker instead of a 132 MB one. Unset the variable to restore the default. A misspelled value gives full ranking. `CSR_MESSAGE_PARTS=0` switches back to the earlier search.

## Get more results

- **Pass a larger `limit`.** The page stays at most 20,000 characters, so texts get shorter and the last rows can drop.
- **Page with `passage_offset`.** It needs an `alternates` or `exact` hint. Start at zero and add `limit` for each page. The earlier search answers these calls.
- **Call `csr_get_more`.** It continues the same search in the same order. Keep the query and project. By default it goes on after what a first page of the default size showed: up to eight results for the message search, and five for the earlier search. If you chose a different first-page limit or already fetched more results, set `offset` to the number of results you have. One question has about 30 passages; after them it says so. After a call with `alternates`, `exact` or `when`, repeat that call with a larger `limit` instead.

## Build the message index

The daemon builds the index and keeps it current. Without a daemon, as on Linux and WSL2, an open agent session does it. `csr-engine vindex parts` builds it by hand.

The index is built in two halves. First every session is read and its words indexed. From then on the message search answers. The vectors follow, and until they are complete the page says how many pieces have one. A first build makes no vectors on battery.

On a machine without a GPU the second half takes much longer. One build measured 81 vectors a second on the CPU and 2,187 on the GPU. At the CPU rate, 3.2 million pieces take about 11 hours.

One large history was measured once, on an Apple M5 Max: 9,415 conversations and 3.2 million pieces. The index was complete 2 hours 54 minutes after the daemon started, with vectors made on the GPU. It took 3.8 GB on disk.

## The earlier search

It answers every tool except `csr_reflect_on_past`. It also answers `csr_reflect_on_past` in these cases:

- the message index is not ready, or a model is missing;
- the daemon does not answer for the models, or the message search fails;
- `CSR_MESSAGE_PARTS=0`;
- the call sets `passage_offset` or `include_evidence`, or `limit` is 0.

A `conv_` handle is looked up as a session first. A server that relies on a daemon that does not answer gives a keyword-only answer.

It joins three rankings: meaning (MiniLM vectors, or Gemma if you turn it on with `CSR_GEMMA_DIMS=768` or `256`), keywords, and code identifiers.

| Step | What happens |
|------|--------------|
| Scope | The current project and its aliases. Outside results are weighted down when you widen. |
| Cutoff | Vector matches below `min_score` (default 0.3) are dropped. |
| Fusion | The rankings are joined by rank. Results are grouped by session. |
| Re-rank | A small model built into the binary reads the top 24, plus 2 for each extra phrase. |
| Exact phrase | A query of 4 to 128 words is also looked up as one phrase. A rare match leads the page. |
| Dedupe | A plan folds into its conversation, a subagent into its parent. |
| Cut | 5 results, unless you pass `limit`. |

`CSR_RETRIEVAL_LEGACY=1` turns this re-ranker off and brings back the 9.x policy. It weights by age with `0.7 + 0.3 * 2^(-age_days / 90)`, and by whether a result you used before led to a successful session. It also lowers proposals and plans and ranks superseded work lower.

The prompt hook has its own age weighting: a 14-day half-life, and a 7-day one to pick which past episode leads.

## Read the score labels

These labels come from the earlier search and `csr_quick_check`.

| Score | Label |
|-------|---------|
| 0.85 and above | High |
| 0.75 to below 0.85 | Good |
| 0.62 to below 0.75 | Partial |
| Below 0.62 | Weak. Read the passage before you rely on it. |

`csr_quick_check` can answer “not found” below 0.45.

## Check the source turn

1. Take the session ID from a result.
2. Call `csr_transcript` with `view="yourasks"` to find your request.
3. Call it with `view="slice"` to read those turns.

If a search is empty, try a literal filename and check the import counts with `csr-engine status`. A result marked `[keyword]` can mean the vector search is unavailable. Check `status://system-health`, and restart a stale session if it reports an upgrade.

## Where to go next

- [Read the source turn](#/docs/recovery) with the turns on either side.
- [See every tool and field](#/docs/mcp-tools).
- [Read the search benchmarks](#/docs/recall-eval).

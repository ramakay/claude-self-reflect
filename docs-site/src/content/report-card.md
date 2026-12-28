# What we're working on

Measured results, known limits and next targets for Self-Reflect.

## Read the current benchmark

For 10.1.6, see [search benchmarks on 676 public questions, also used during development](#/docs/recall-eval). Those questions differ from the tests below. Do not compare the scores directly.

A Mac with a supported GPU uses full ranking. Other machines, Linux included, use quick ranking. Quick ranking put the source first 421 times and found 585 within eight results, fewer than Funes (601).

## Older measurements and next targets

The paraphrase test used a sealed set on 10.1.5 (December 8, 2026). No 10.1.6 score on that set is published yet. The system readings came from one 10.1.0 installation with 1,083,965 chunks, 6,322 conversations and 345 projects (November 18, 2026).

| Item | Measured | Next target |
|---|---|---|
| Reworded questions, top 5 | 11 of 100 (10.1.5, Dec 8, 2026) | Better, while exact wording holds |
| Exact wording, top 5 | 29 of 30 (10.1.5, Dec 8, 2026) | Hold |
| Known-item recall, top 5 | 14 of 18, 78% (10.1.0, Nov 18, 2026) | 16 of 18 (89%) or better on a fresh sample |
| Daemon memory | 1.72 GiB at 9 h, 1.09 GiB at 10 h 52 min (10.1.0, 2 readings) | Within 10% of the 1-hour value after a 24 h replay |
| Index lookup p95 | 18.47 ms (10.1.0, 50 lookups) | Under 1 ms |
| Correct first results labelled `weak` | Not measured | Under 25% |
| `csr_quick_check` false positives | Not measured | Under 10% on 30 labelled queries |
| Status views that disagree | 4 cases (10.1.0) | 0 |
| `csr_code_graph`, `csr_search_insights`, `get_session_learnings` | Not measured | A non-empty answer with sources on each of 10 test queries |

## Paraphrased and exact-wording recall

Exact identifiers and verbatim wording matched well on 10.1.5. Reworded questions were the largest gap. 10.1.6 searches individual message passages once its index is ready. See [search strategies](#/docs/search-strategies) for ways to add identifiers and other wordings.

The memory and lookup readings are from before the message index and its models. `csr-engine eval --full` runs the known-item probes and times the lookup only, not a full search.

## Known limits

- Quick ranking finds fewer than Funes within eight results on the public questions (585 against 601).
- A first search after idle can take longer than six seconds. It did in 5 of 16 tries on one large laptop store.
- On x86 processors without VNNI, the earlier search ranks less well. The new search is not affected.
- On Linux and WSL2, setup starts no daemon. New Codex and agy sessions, nightly backups and the six-hour git check need `csr-engine daemon`.
- Claude Code alone gets session-end capture, `resume` lineage, the pointer after a compaction and opt-in nightly episode threads. In a Codex terminal, either local or Bridge SessionStart can restore a short note after compaction.
- The Companion's picture panel needs a GPU. We tested it on Macs with Apple silicon, and not yet on Linux. Without it you get the classic cards.
- Ask needs the full Bridge Stop hook. Both Ask and manual compaction through Self-Reflect need Codex’s shared server. Neither works in a terminal started with `--no-daemon` or `-c`, or in the desktop app.
- Codex Auto requires 0.156.0 or later and new threads load the setting. The earlier stalled-answer test is described in [Ask, Auto or Off](#/docs/compaction#ask-auto-or-off).
- We do not know yet whether the dreamer's changes to its own questions make them better.
- Codex and agy get recall, recap and edit tracking by default. Review Codex hooks in `/hooks` and start a new agy session.
- The pane reader for Codex and agy has its own limits. See [how the Companion thinks](#/docs/how-the-companion-thinks).

## Contribute an outside measurement

The older measurements come from one maintainer's history. Run the T3, T4 or E3 kits in `csr-engine/eval-kit/` on your own history. Publish only sanitized queries, labels and results in [GitHub Issues](https://github.com/ramakay/claude-self-reflect/issues). Do not score retrieval on a dataset named in [the reranker's NOTICE](https://github.com/ramakay/claude-self-reflect/blob/main/csr-engine/assets/models/ettin-tuned-run2/NOTICE): the reranker was trained on those.

Two papers describe the retrieval design and how it was tested on this project's own history: [Similarity Drowns Intent](https://github.com/ramakay/claude-self-reflect/blob/main/docs/plans/annaswamy-2026-similarity-drowns-intent.pdf) and [Evaluating a System That Records Its Own Sessions](https://github.com/ramakay/claude-self-reflect/blob/main/docs/plans/annaswamy-2026-evaluating-self-recording-agents.pdf). Two results from July 2026:

- In the clean rerun, hybrid vector and full-text search found the expected receipt in the top five on 81.3% of 396 queries. The walk reached 58.1%.
- In a test with scripted re-asks, the echo defense cut results that repeat the query word for word from 4.9 to 1.4 of the first ten (mean of 8 queries).

## Where to go next

- [What's new](#/docs/whats-new) for release notes.
- [Search strategies](#/docs/search-strategies) to get better results today.

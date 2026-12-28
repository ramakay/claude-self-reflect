# Search benchmarks

How often did the first result point to the expected message? We measured 10.1.6 on 676 public questions, also used during development. We then ran a sealed test on private history.

With full ranking on Linux, Self-Reflect returned the expected source first on **442 of 676** questions. Funes 1.14.0 did so on **295**. By the eighth result the gap narrowed to three questions.

Each column counts questions with a matching source. Self-Reflect returned up to eight results within a 20,000-character page. These development results cover six datasets. Performance on a new project may differ.

| Search | First | Top eight |
|---|---|---|
| Linux CPU, full | **442** | **604** |
| Mac GPU, full | **442** | **602** |
| Linux CPU, quick | 421 | 585 |
| Funes 1.14.0 | 295 | 601 |

Within eight results, quick ranking found fewer than Funes (585 against 601).

**Which row applies to me?** On a CPU the default is quick ranking. A supported Mac GPU uses full ranking by default. You can [choose full ranking on a CPU](#/docs/search). It takes longer.

## How often did search put the source first?

Full ranking on Linux put the source first on **147 more questions** than Funes. On 155 questions only Self-Reflect returned it first. On eight others only Funes did. Quick ranking on Linux put it first on 421 questions.

## Why is the gap smaller by rank eight?

On 596 questions, both the full Linux run and Funes returned the source. Full ranking found it on eight more questions and Funes on five others. The difference of three is inconclusive (two-sided paired sign test, p = 0.58). With quick ranking, the CPU default, the expected source appeared within eight results on 585 questions, 16 fewer than with Funes.

## Did it hold up on private history?

Against our own earlier search, yes for the first result. We wrote 101 questions about one maintainer's private sessions, sealed the questions, the rules and the build, and ran the test once in each scope. Each question came with three rewordings, as an agent would send them. Both searches ran in the same build on the same history.

| Scope | First result, new | First result, earlier | Only new first | Only earlier first |
|---|---|---|---|---|
| One project | **47 of 101** | 26 | 25 | 4 |
| All projects | **31 of 101** | 20 | 15 | 4 |

Finding the answer anywhere on the page was the main measure, and it was inconclusive. Inside one project the new search found 60 and the earlier one 62 (p = 0.84). Across all projects it found 49 and the earlier one 42 (p = 0.17).

The new pages were longer: a typical page had about 19,000 characters against 13,600. Funes was not in this test, so it says nothing about the gap to Funes. The questions and pages stay private because they come from real sessions.

## What counts as a hit?

The scorer checks for the recorded source reference. A hit can still leave part of a long message off the page. This test measures retrieval. It does not grade an agent’s answer or whether a code change worked.

## Full ranking on Linux across six sets

We asked each [recall-eval question](https://huggingface.co/datasets/huggingface/recall-eval/tree/d2ae06c0) through `csr_reflect_on_past`. Self-Reflect implements the [Funes 1.14.0 method](https://github.com/huggingface/funes) in its own engine. Funes is licensed under Apache-2.0. The comparison uses the [published Funes results](https://huggingface.co/datasets/dacorvo/funes-recall-eval).

| Set | Questions | Top eight | First | Median page, characters | Funes median page |
|---|---|---|---|---|---|
| funes-memory | 240 | 199 | 133 | 17,722 | 19,414 |
| pi sessions | 100 | 86 | 59 | 14,096 | 15,656 |
| swe-chat, Portuguese | 36 | 34 | 25 | 13,610 | 15,988 |
| swe-chat, Chinese | 100 | 88 | 67 | 10,406 | 10,866 |
| sharegpt, English | 100 | 99 | 81 | 9,236 | 12,450 |
| sharegpt, Chinese | 100 | 98 | 77 | 7,145 | 7,815 |
| All | 676 | **604** | **442** | Varies by set | Varies by set |

We measured a frozen Linux build of 10.1.6, made before the final storage-scrubbing and reader-lock fixes. Its SHA-256 is `deff3a668d65f62df906329d24a3f4ceebc6881cab77a63f949e3978bbe34f51`. We used full ranking, a 20,000-character page limit and no settings file. For 599 questions, the first five results included a reference to the expected message. Each question had one wording.

Before the first run we set a page-length rule. For each set, the median page could be no longer than the Funes median.

## How development affected these scores

- **Page layout.** The limit of 20,000 characters and showing the hits of one exchange together were chosen from scores on these questions. About 25 layouts were scored.
- **A longer page.** One layout with longer pages found 615. We dropped it because its pages exceeded the agreed length.
- **Earlier setups.** Before the layouts, other setups of the search were scored on these questions, such as pool sizes and models. The log of scored setups has 232 rows with the layouts among them. Not every row covers all six sets.
- **Ranking without a GPU.** Two faster rankings were scored once each on all 676 questions. The small re-ranker alone found 585, and the small one followed by the large one found 601. The small one alone became the default without a GPU because it was much faster.
- **Filler words.** A question is looked up without common words. The word lists are those of the method followed. That the difference mattered was found on the funes-memory questions.
- **Keyword score.** SQLite's `bm25()` weighs words and row length unlike the method followed. This was found by comparing keyword lists, stage by stage, with a Python rebuild of the method on these sets. The engine now computes the score itself.
- **Tool calls.** A call is written with its arguments in the agent's order, as the method followed does.

## How the engine chose an embedding model

The embedding model is chosen by the share of prompts that are not in English. The threshold of 20% was set by judgment before any score with the English model on the Chinese and Portuguese sets. In the Python rebuild, the English model on all six sets found 599, and the rule found 603.

## The older search

The engine's earlier re-ranker was developed with public SWE-chat transcripts. In `csr_reflect_on_past` it answers only when the message search cannot. The other search tools still use it. It takes no part in the numbers above.

## How it was run

We built each set's index from scratch in an empty home on one Linux CPU host per set. We used `setup` and `vindex regen`, then divided the questions across workers that read the same completed index. Each question counted once. No indexes were joined for this result.

An earlier build also ran with the indexing work divided across machines. We compared those pages with that build's single-index run. All 676 matched after excluding timing and age text. The frozen build preserved all 676 ranks and changed one rendered page.

We rebuilt all six indexes with the two fixes in place. That Linux build (`bf79c727`) reproduced the full-ranking counts of 442 first, 599 in the first five and 604 in the first eight.

After we changed the CPU default, we ran both modes on saved indexes with Linux build `3c5783ba4711`. The default gave 421 first and 585 in the first eight. Setting `CSR_PARTS_RANKING=full` restored 442 and 604. Each mode matched its earlier results on all 676 questions. We did not rebuild the indexes for that comparison.

## Where to go next

- [How search works](#/docs/search)
- [Configuration](#/docs/configuration)
- [Engineering report card and historical measurements](#/docs/report-card)

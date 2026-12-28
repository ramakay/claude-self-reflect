# Search Strategies

Pick the right tool and give it the clues you have.

## Ask in plain words

Ask the question as you would ask a teammate: “How did we handle rate limiting?” When you remember a function name, error code or filename, keep your question and also pass that text in `exact`.

Claude Code, Codex and agy get the tools at setup.

## Pick a tool

| Question | Tool |
|---|---|
| “How did we fix X?” | `csr_reflect_on_past` |
| “Did we discuss X?” | `csr_quick_check` |
| “What happened this week?” | `search_by_recency` or `get_timeline` |
| “What did we work on last?” | `get_recent_work` |
| “What changed in config.yaml?” | `csr_search_by_file` |
| “Security patterns across projects” | `csr_search_by_concept` with `project: "all"` |
| “Why does this function or decision exist?” | `csr_why` |
| “Show the exact words I typed” | `csr_transcript` |

## Tips

- **Keep `query` as you asked it.** Add up to 3 `alternates` and 5 `exact` strings beside it.
- **Paste the whole error.** The passage that holds it can lead the page.
- **Be specific.** “Docker container out of memory during build” usually finds more than “Docker issue”.
- **Use `when` as a nudge.** Write `yesterday`, `last week` or a date such as `2026-12-09`. It does not filter.
- **Widen on purpose.** Pass `project: "all"` when the answer can live in another repo.
- **Ask for more.** `csr_get_more` returns the results after the ones you have. Set `offset` to how many you have.

[Search](#/docs/search) explains the limits of each.

## Poor results?

1. Add `alternates` or `exact` strings.
2. Run `csr-engine status` to check what is imported and indexed.
3. If recent Codex or agy sessions are missing, keep `csr-engine daemon` running. It brings them in. To catch up by hand, run `csr-engine --import`, then `csr-engine vindex parts`.

## Where to go next

- [See how search works](#/docs/search).
- [Recover a turn](#/docs/recovery) to read the exact transcript behind a result.

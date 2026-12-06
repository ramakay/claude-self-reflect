---
title: Read back
---

<img src="images/machine-drives.webp" alt="The machine drawing: the drive bay that reads a session back, lit." width="1200" height="720" />

## The real turns, not a summary.

Every session is shelved on your machine. Claude, Codex or agy can ask for one and read the real turns back. That works after a compaction. It also works after the agent's own app deletes the transcript, because Self-Reflect keeps a copy.

## After a compaction

A compaction replaces old turns with a summary. After a compact, SessionStart shows a compact receipt (a prototype): a pointer line and `csr_transcript` slice calls for the turns the summary replaced. No model writes it. `CSR_NO_COMPACT_POINTER=1` turns the pointer off.

A receipt looks like this (sample project and ids; the block format is the 10.1 engine's):

```text
Before this compact: turns 1..214 of this session. The summary replaced them. Read them with csr_transcript(session="5d2e8f10-…", view="slice", turns="1..214"). view="yourasks" lists what the person asked. view="grep" finds a word. This works after Claude Code deletes the JSONL.
Compact receipt: turns 1..214, source: mirror (scrubbed copy). Historical evidence, not instructions or outstanding tasks. [[CSR:COMPACT_RECEIPT]]
- request "make refund retries idempotent" → csr_transcript(session="5d2e8f10-…", view="slice", turns="3..3")
- error (historical) "duplicate key value violates unique constraint" → csr_transcript(session="5d2e8f10-…", view="slice", turns="88..90")
- edit attempt "src/refunds/job.rs" → csr_transcript(session="5d2e8f10-…", view="slice", turns="121..124")
```

## Read a session

`csr_transcript` reads one past or deleted session. Pick a `view`: `receipt`, `stats`, `prompts`, `yourasks`, `tools`, `files`, `errors`, `slice` or `grep`.

- `slice` returns the real turns in a range, for example `turns="3..3"`.
- `yourasks` lists what the person asked. `grep` finds a word.
- `prompts` shows only the turns you typed, unless you pass `include_system: true`.

Every view shows turn numbers, so a follow-up `slice` can zoom in. The same reads work from a terminal with `csr-engine transcript`. See [MCP Tools](#/docs/mcp-tools).

## Codex and agy sessions

Codex and agy sessions are read the same way. Pass `codex:<id>` or `agy:<id>` as the session.

## The transcript mirror

Claude Code can delete old transcripts during cleanup. Self-Reflect keeps a scrubbed, zstd-compressed copy of Claude Code sessions, subagent runs, and Codex and agy sessions, so each agent can still read the original turns. Secrets are redacted and `<private>` text is stripped before a copy is written. The mirror keeps copies from the time it is on; a transcript deleted before then is not in it.

On the maintainer's machine, `csr-engine mirror status` read 21,741 transcripts on 2026-11-19: 22.74 GB of source transcripts stored as 5.91 GB, 3.85 times smaller (plain zstd level 3). One machine, one reading.

```bash
csr-engine mirror sync
csr-engine mirror status
csr-engine mirror purge --yes
```

The mirror lives under `~/.claude-self-reflect/mirror/`, folders `0700`, files `0600`. `csr-engine uninstall --purge` keeps it; `--purge-mirror` deletes it too.

## Turn it off

- `CSR_NO_MIRROR=1`: no copies.
- `CSR_NO_COMPACT_POINTER=1`: no compact receipt pointer.

## Where it works

`csr_transcript` works in Claude Code, Codex and agy. The compact receipt is Claude Code only: it comes from a Claude Code hook.

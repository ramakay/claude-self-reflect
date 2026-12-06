---
title: Recap
---

<img src="images/machine-recap.webp" alt="The machine drawing: the recap printer, lit." width="1200" height="720" />

## Pick up where you left off.

When the last session left evidence, the next one opens with one paragraph: what got done, what was settled, what is open. It comes from commits, tasks and your own turns. No model writes it.

## What it looks like

A sample (project and ids are made up; the block format is the 10.1 engine's):

```text
recap [yesterday]: Make refund retries idempotent: added an idempotency key to RefundJob and a unique index on refund_attempts. [[CSR:RECAP]]
Settled: fix(refunds): cap retries at 5 (4e1c9a2).
Now: the refund_attempts backfill has not run on staging.
Next: run the backfill on staging, then merge.
ANCHORS (last session's files): 6 intact, 1 modified (enqueue_refund)
Full state: csr_reflect_on_past("conv_5d2e8f10-…")
```

Each settled item points to the turn, commit or task that backs it up.

## The grammar

```text
recap [<age>]: <intent>: <completed>. Settled: <claim> (<receipt>). Now: <blockers|still-open|proposals|todos>. Learnt-then-retired while away: <label> (superseded <date>, <oid>). Next: <evidenced next step>.
```

- Each clause drops when there is no evidence for it.
- `Next:` is never invented.
- On `startup`, "last session" is the project's newest session that was not headless. On `resume` it is the session you resumed, and after a `compact` the session itself.

## The learnt line

A separate line lists what Self-Reflect stored for the previous session: notes, verdicts you confirmed with `csr_resolve`, and anchors a commit retired. When it stored none of these, there is no line.

```text
learnt [<age>]: <clauses>. [[CSR:LEARNT]]
```

## When it does not appear

With no evidence to state (no commit, finished or open task, next step, verdict, correction or dream finding), the paragraph would only repeat your prompt. SessionStart prints the older `CSR CONTINUUM` and `LAST` lines in its place. The same lines appear if the recap feeds fail.

## The briefing is a different thing

The recap makes no model call. The separate SessionStart briefing does: it runs `claude -p` at most once per 30 minutes per project, and only when that project's episodes changed. `CSR_NO_AI_NARRATIVES=1` turns the briefing off. See [Privacy & Security](#/docs/privacy).

## Turn it off

- `CSR_NO_RECAP=1`: no recap paragraph.
- `CSR_NO_LEARNT=1`: no learnt line.

## Where it works

Claude Code only today. Codex and agy sessions get a room brief from the Bridge at their first prompt, not the recap. Making them see the same is part of [Continuity](#/docs/report-card). For every hook, see [Session hooks](#/docs/hooks).

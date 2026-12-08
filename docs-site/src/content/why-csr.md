---
title: Why Self-Reflect?
---

<span id="claude-looking-back-at-its-own-work"></span>

## Your coding agents can revisit earlier work

Your coding agents may need earlier decisions, rejected fixes or unfinished work that the current session does not contain.

Your coding agents can search the record of earlier sessions and inspect the source turns. You can ask:

- What did we settle, and what is still open?
- Why does this code exist, and which session shaped it?
- Did a commit make an earlier conclusion obsolete?

Claude Code, Codex and agy can use the local index to look up a file or trace a decision. See [Features](#/docs/features) for the available tools.

## Single binary

Your coding agents can query a local SQLite database and vector index through MCP. Setup installs integrations and can take unattended defaults. See [Installation](#/docs/installation).

## Context arrives without being asked

This list describes the Claude Code hooks. The opening recap, automatic prompt recall and episode capture are Claude Code only. An eligible Bridge note can also arrive mid-turn or at Stop.

- **SessionStart (Claude Code only for the recap):** shows supported recap or fallback lines. After compaction it can provide turn pointers.
- **UserPromptSubmit**: predicts the context your prompt needs from several signals: semantic similarity, recency, file overlap and error patterns.
- **SessionEnd:** imports the final transcript and can store a local story or request a model narrative for an eligible session.
- **Stop (episode capture is Claude Code only):** by default the hook spools the turn and starts a detached worker. The worker can import the transcript and record a structured episode.
- **PreCompact**: refreshes the recap anchor and starts one dream cycle.
- **PostCompact**: stores Claude Code's own compaction summary once, as derived context.
- **PostToolUse**: tracks file edits, with session-scoped deduplication.

## Progressive enrichment

Your coding agents can search records produced at these stages:

1. **Heuristic extraction.** The importer extracts structured fields locally.
2. **Layer 2: V3 extraction** (inline, free). Structured extraction at session end.
3. **Model narrative.** A host CLI call uses its configured credentials. The optional Batch route uses an API key.
<span id="every-project-one-index"></span>
## Searching across imported projects

Your coding agents search eligible, readable sources that have been imported. Select a project or request cross-project results.

## Privacy

Your coding agents use local storage, embeddings and search. Local telemetry records operations. Initial model downloads and selected model calls use the network. See [Privacy & Security](#/docs/privacy).

## Consent first

The installer can run setup interactively or through an automation preset. Setup registers tools and can import history. See [Installation](#/docs/installation) for `CSR_AUTO_SETUP` and `CSR_SKIP_SETUP`.

## Known gaps

The report card lists measured results and questions that still need a measurement. See [What we're working on](#/docs/report-card).

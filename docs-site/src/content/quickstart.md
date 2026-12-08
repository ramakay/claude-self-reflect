---
title: Quick Start
---

> Run setup, then restart or refresh your coding agent’s MCP connection. Use `claude-self-reflect setup` for npm or `csr-engine setup` for the shell installer. See [Installation](#/docs/installation). The optional Claude Code panel is described in [Choose your view](#/docs/companion-views).

## Your First Search

Open Claude Code, Codex or agy after registering the MCP server. Ask:

> "What did we work on recently?"

Ask your coding agent to call `get_recent_work`. Results group by conversation by default. Choose a returned session ID, then ask for `csr_transcript` with that `session` and `view="yourasks"`. Check an original request before continuing.

## Search Past Conversations

> "Have we dealt with Docker memory issues before?"

Ask your coding agent to call `csr_reflect_on_past`. Use `project="all"` to include other projects.

## Search by File

> "What conversations involved docker-compose.yaml?"

## Explore Concepts

> "What do we know about authentication patterns across projects?"

## Store an Insight

> "Remember: we use JWT tokens with 15-minute expiry for the API gateway."

## What Happens Automatically

Automatic behaviors below depend on the host, the event and available history.

- **Opening recap (Claude Code only):** startup and resume can show a paragraph from prior evidence or shorter fallback lines.
- **File mentions (Claude Code only)**: automatic prompt recall can attach matching history when a block is available and delivered.
- **Worktrees and subfolders:** your coding agents can look up imported history for the project.
- **Subagent runs:** eligible captured runs can be imported or read from the mirror.
- **After compaction:** Claude Code can receive a receipt. Your coding agents can explicitly request captured turns with `csr_transcript`.
- **Resume**: after `claude -c` or a resume, CSR names the session you continued

CSR also maps the repo you work in, so it can answer where a function lives even if no conversation touched it.

## Run Evaluation

```bash
csr-engine eval        # Quick (6 checks)
csr-engine eval --full # Full (25 results plus a census line)
```

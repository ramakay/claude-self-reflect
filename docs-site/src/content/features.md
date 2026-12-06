---
title: Features
---

Self-Reflect lets Claude look back at its own work: what it did, what it settled, what is still open, and where code came from. Underneath sits a local index of your sessions. That index is infrastructure. The features below are what Claude does with it.

## One binary

`csr-engine` is a single Rust binary. There is no Python, no Docker and no vector database to run. Storage (SQLite), search, embeddings, the MCP server, the hooks and the companion pane all run inside it. See [Architecture](#/docs/architecture).

## What it reads

| Source | How it gets in | Notes |
|--------|----------------|-------|
| Conversations: `~/.claude/projects/<project>/*.jsonl` | Watcher import | The primary corpus |
| Subagent sidechains: `<session>/subagents/agent-*.jsonl` | Watcher import | Filed under the real project; the parent session wins over the child in search |
| Tasks: `~/.claude/tasks/<session>/` | Stop hook | Task state sets the episode outcome. Open tasks mean "partial", never "success". A completed task that matches a still-open verdict becomes a proposal you confirm with `csr_resolve` |
| Plans: `~/.claude/plans/*.md` | Daemon, every 30 minutes | Linked to the conversation that produced them. The origin conversation outranks its plan in search. A plan's age is its file time |
| Codex sessions: `~/.codex/sessions/**/rollout-*.jsonl` | Daemon and setup | Optional. Detected automatically. Nothing to set up. Compressed rollouts (`.jsonl.zst`) are read too. |
| Antigravity (agy) sessions: `~/.gemini/antigravity-cli/conversations/*.db` | Daemon | Optional. Detected automatically. A scrubbed copy goes into the transcript mirror. A session whose workspace is a project Self-Reflect already indexes is indexed too. `CSR_NO_MIRROR=1` stops the copy |
| Session history: `~/.claude/history.jsonl` | Daemon, every 10 minutes | A registry of sessions. It is never embedded or injected. `status` reports its coverage |

Memory files and the paste cache are not indexed. That is deliberate: indexing them would feed Self-Reflect its own output.

If Claude Code renames an internal format, the `aux.schema_misses` field of the `csr-engine status` JSON shows the parse failures.

## Recap at session start

When the last session left evidence, the next one opens with one paragraph: what got done, what was settled, what is open. No model writes it. See [Recap](#/docs/recap).

## Dreams

While you are away, the daemon checks old conclusions against git and marks the ones the code moved past, with the commit. See [Dreams](#/docs/dreams).

## Receipts and compaction

After a compaction, a receipt points Claude to the turns the summary replaced, and `csr_transcript` reads them, even after the original is deleted. See [Read back](#/docs/transcripts).

## Code map

`csr-engine codemap` builds a per-worktree map of the definitions in supported source files in the repos your sessions work in. Map one by hand with `csr-engine codemap scan --repo <path>`. `csr_search_by_file` and `csr_code_graph` then answer for code no conversation touched. `CSR_NO_CODEMAP=1` turns it off.

## Companion pane

A pane beside the session in herdr, or a panel inside Claude Code with `/csr`: context, active agents, weekly limits, and what Self-Reflect told Claude. See [The Companion pane](#/docs/companion) and [Choose your view](#/docs/companion-views).

## The Bridge

Claude Code, Codex and Antigravity sessions in one repo share a room with a lead, and pass short notes through one local store. It is on by default since 10.1.3; `csr-engine companion bridge off` turns it off. See [The Bridge](#/docs/bridge).

## Codex and agy read the same history

Setup registers the same MCP server with Codex when Codex is installed, and with agy when the Bridge is on, so Claude Code, Codex and agy can ask why code exists, record a verified verdict, read original turns, or see what a session learned.

## MCP tools and hooks

Sixteen MCP tools: search, activity, and storage. When the Bridge is on, five more: `csr_bridge_publish`, `csr_bridge_pull`, `csr_bridge_ack`, `csr_bridge_mute` and `csr_bridge_take_lead`. See [MCP Tools](#/docs/mcp-tools). Eight hooks fire on seven Claude Code events and never block a session. The one exception is opt-in: an urgent Bridge note can hold a turn open once, so the agent reads it before it stops. See [Hooks](#/docs/hooks).

## Kill switches

| Variable | Effect |
|----------|--------|
| `CSR_NO_DREAMING=1` | No daemon dream cycle and no companion looks (the `/config` Dreams row stops the looks only) |
| `CSR_NO_RECAP=1` | No recap paragraph |
| `CSR_NO_AI_NARRATIVES=1` | No `claude -p` narratives or briefings, and no model calls for dreams (dream threads, strategy dreams, backfill). The local dream cycle and the companion's looks keep running |
| `CSR_NO_CODEMAP=1` | No code map |
| `CSR_NO_DAEMON=1` | Setup does not install or start the daemon |
| `CSR_NO_BRIDGE=1` | No Bridge capture or delivery in the agent that has it set. The daemon sees it only after setup runs again with it set |
| `CSR_NO_CLAUDE_QUOTA=1` | The pane does not read Claude's per-model weekly limits |
| `CSR_NO_AGY=1` | The pane does not read agy's usage and credits |
| `CSR_NO_NEON=1` | The Neon reader stays off even when it is selected |
| `CSR_NO_PANE=1` | No pane opens for a Codex or agy session inside herdr |

## Privacy

Search, storage and embeddings run on your machine. There are no accounts and no telemetry. See [Privacy & Security](#/docs/privacy).

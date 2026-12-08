---
title: Features
---

Your coding agents can search past sessions and read the turns behind a decision. Claude Code, Codex and agy use the same local search and transcript tools.

## One binary

`csr-engine` is a single Rust binary. There is no Python, no Docker and no vector database to run. Storage (SQLite), search, embeddings, the MCP server, the hooks and the companion pane all run inside it. See [Architecture](#/docs/architecture).

## What it reads

| Source | How it gets in | Notes |
|--------|----------------|-------|
| Conversations: `~/.claude/projects/<project>/*.jsonl` | Watcher import | The primary corpus |
| Subagent sidechains: `<session>/subagents/agent-*.jsonl` | Watcher import | Filed under the real project; the parent session wins over the child in search |
| Tasks: `~/.claude/tasks/<session>/` | Stop hook (Claude Code only) | Task state sets the episode outcome. Open tasks mean "partial", never "success". A completed task that matches a still-open verdict becomes a proposal you confirm with `csr_resolve` |
| Plans: `~/.claude/plans/*.md` | Daemon, every 30 minutes | Linked to the conversation that produced them. Search can boost the originating conversation. A plan's age is its file time |
| Codex sessions: `~/.codex/sessions/**/rollout-*.jsonl` | Daemon and setup | Optional. Detected automatically. Nothing to set up. Compressed rollouts (`.jsonl.zst`) are read too. |
| Antigravity (agy) sessions: `~/.gemini/antigravity-cli/conversations/*.db` | Daemon | Optional. Detected automatically. A scrubbed copy goes into the transcript mirror. A session whose workspace is a project Self-Reflect already indexes is indexed too. `CSR_NO_MIRROR=1` stops the copy |
| Session history: `~/.claude/history.jsonl` | Daemon, every 10 minutes | A registry of sessions. It is never embedded or injected. `status` reports its coverage |

Memory files and the paste cache are not indexed. That is deliberate: indexing them would feed Self-Reflect its own output.

`aux.schema_misses` counts parse failures detected by supported auxiliary readers.

## Recap at session start

The opening recap is Claude Code only. On startup or resume it assembles stored evidence locally. If that evidence is insufficient, the host can show fallback lines.

A separate learnt line lists what Self-Reflect stored for the previous session: notes, verdicts you confirmed and anchors a commit retired.

`CSR_NO_RECAP=1` turns the recap off.

## Dreams

Your coding agents share deterministic checks against git. Nightly episode-based threads and live what-if dreams are Claude Code only. Model threads require opt-in.

- `CSR_NO_DREAMING=1` disables daemon dream cycles and companion looks when visible to the corresponding process. Run setup with supported daemon settings to update its launch agent.
- `CSR_DREAM_INTERVAL_SECS` changes the six-hour default.
- `csr-engine dreams` can print a strategy for an eligible project. `csr-engine dream` runs one cycle.

Nightly model threads use the credentials available to the Claude CLI. See [Installation](#/docs/installation) for setup and [Network and model use](#/docs/privacy) for the payer and off switch.

## Receipts and compaction

Your coding agents can request captured turns from the original or a scrubbed mirror. Indexed fallback can omit text.

- PreCompact refreshes the recap anchor. PostCompact stores Claude Code's own compaction summary once, as derived context.
- After compaction, the Claude Code SessionStart hook can show a receipt pointing to the replaced turns.
- `csr_transcript` can return available prompts, tool calls, files, errors, slices and matches. An exact compaction receipt needs the original turns or a sufficiently complete mirror.
- Your coding agents can read a captured, scrubbed transcript from the mirror if the original is gone.

Settled recap items can cite supporting turns, commits or tasks. When present, a git witness can flag a changed span.

## Code map

`csr-engine codemap` builds a per-worktree map of the definitions in supported source files in the repos your sessions work in. Map one by hand with `csr-engine codemap scan --repo <path>`. `csr_search_by_file` and `csr_code_graph` then answer for code no conversation touched. `CSR_NO_CODEMAP=1` turns it off.

## Companion pane

Your coding agents can display a pane in [herdr](https://herdr.dev). The in-session `/csr` panel is a Claude Code integration. See [Choose your view](#/docs/companion-views) and [How the companion thinks](#/docs/how-the-companion-thinks).

## The Bridge

Claude Code, Codex and agy share notes through a local store. New setup defaults the Bridge on and preserves a prior refusal. Ordinary notes wait for delivery. Explicit wake can reach an addressed, verified idle pane. See [The Bridge](#/docs/bridge).

## MCP tools and hooks

Your coding agents share the base MCP tools. Bridge and measurement tools have separate registration gates. See [MCP Tools](#/docs/mcp-tools). Hook errors normally allow the session to continue. An urgent Bridge note can hold Stop once. See [Hooks](#/docs/hooks).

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

Your coding agents search locally. Local telemetry and optional outbound callers have different controls. See [Privacy & Security](#/docs/privacy).

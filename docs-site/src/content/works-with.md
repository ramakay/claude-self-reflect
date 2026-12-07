---
title: Works with
---

## No app to download.

Self-Reflect has no window of its own. It is one local binary: hooks, an MCP server and an optional pane. It runs beside the agents you already use: Claude Code, Codex and agy, in any terminal.

- **Claude Code:** setup registers the MCP server (`claude mcp add`) and installs the hooks.
- **Codex:** setup registers the same MCP server (`codex mcp add`) when Codex is installed. With the Bridge on, Codex gets Bridge hooks too.
- **agy:** with the Bridge on, setup adds `claude-self-reflect` to `~/.gemini/config/mcp_config.json` and a `csr-bridge` hooks block.
- **Any MCP client:** the server speaks stdio and opens no port, so a client that can start a stdio MCP server can start `csr-engine`.

See [Installation](#/docs/installation) and [Configuration](#/docs/configuration).

## Works with herdr and T3 Code

Self-Reflect complements herdr and T3 Code. Use them together.

| | Self-Reflect | herdr | T3 Code |
|---|---|---|---|
| What it is | A local record of your agent sessions, and a room for them | A terminal workspace your agents run in | An app that hosts and controls your agents |
| Runs your sessions | It works beside them. [Bridge lanes](#/docs/bridge) can also start headless workers | Yes. It owns their terminals | Yes. It hosts the agent runtime |
| Native sessions talk to each other | Yes. Asks and linked answers between Claude Code, Codex and agy, each in its own app ([the Bridge](#/docs/bridge)) | Not documented | Outside agents can message T3 threads |
| Recall of past sessions, by meaning | Yes. Search and read back every session on your machine | Not documented | Text search over threads. Imports the last 30 days |
| A room with a lead | Yes. [The Bridge](#/docs/bridge) | Not documented | Not documented |
| Needs an app | No. One binary, no window | One binary that runs in your terminal | Desktop, web or mobile app |

- **With herdr:** the Self-Reflect pane opens beside your session in herdr. See [Choose your view](#/docs/companion-views).
- **With T3 Code:** T3 Code hosts the session; Self-Reflect keeps the record of the sessions you run in a terminal.

"Not documented" means we did not find it in that project's README or docs. It does not mean the project lacks it.

Sources, read 6 December 2026: for herdr, its [README](https://github.com/herdrdev/herdr) only; for T3 Code, its docs.

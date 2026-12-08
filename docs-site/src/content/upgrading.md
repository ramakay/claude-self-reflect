---
title: Upgrading
---

## Upgrade from 9.5.8

9.5.8 is the last 9.x release on npm.

- **npm:** run `npm install -g claude-self-reflect`, then `claude-self-reflect setup`.
- **curl installer:** run the install script and answer yes at "Run setup now?". Where it cannot prompt, it prints the `csr-engine setup` command to run.

Restart open coding agents after setup updates their registrations. In Claude Code, the companion can open beside the session in herdr or inside it with `/csr`. See [Choose your view](#/docs/companion-views). Source transcripts survive setup. The import writes corpus records, index data and metadata. Check `csr-engine status` after setup.

## What changed in v8


v8.0 replaced the Python/Docker/Qdrant stack with a single Rust binary.

| | v7.x (retired) | v8.0 |
|--|------|------|
| Runtime | Python | Rust binary |
| Vector DB | Qdrant (Docker) | HNSW (in-process) |
| Embeddings | Voyage AI (cloud) | FastEmbed (local) |
| Dependencies | Docker, Python, npm | None |
| Install | 5+ steps | One command |

## Upgrade from v7.x

```bash
# Legacy v7.x only: stop its services and remove the old MCP entry.
docker compose down 2>/dev/null
claude mcp remove claude-self-reflect 2>/dev/null

# Install the release selected by the current installer.
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh

# If you declined (or installed non-interactively), activate explicitly:
csr-engine setup

# Restart your open coding agent sessions
```

The current importer can read the original conversation files.

## Upgrading within 10.x

Open coding agent sessions and the running daemon can still be using the previous binary. After you install it (the install script, `npm install -g claude-self-reflect`, or a copy of the binary), do these steps:

1. Run setup again: `claude-self-reflect setup` if you installed with npm, `csr-engine setup` otherwise. It is safe to repeat. It registers hooks a newer build added (for example `PostCompact`) and rewrites the launch agent when its settings changed (for example `ProcessType Interactive`). It tells you what it changed.
2. Run `csr-engine status`. Two fields tell you whether the upgrade is complete:
   - `hooks_missing` lists hook events the build installs that `~/.claude/settings.json` lacks. `degraded` repeats the cause in words. `csr-engine hook install --apply` fixes just the hooks.
   - `stale_processes` lists detected older processes. `mcp_binary_stale` specifically identifies a stale stdio MCP server.
3. Restart your coding agent sessions that were open during the upgrade. An open session keeps its old MCP server until it restarts. A dormant pane shows up in `stale_processes` until you restart it.

For npm, use `claude-self-reflect setup`. If postinstall was skipped, the wrapper checks the installed engine against the package version and attempts an update. Inspect its report and `csr-engine --version` before continuing.

After replacement, check the managed daemon and restart stale sessions. Copying a binary alone does not restart a running process.

### From 10.1.3 to 10.1.4

There is no data migration. Upgrade as above: run `npm install -g claude-self-reflect` then `claude-self-reflect setup` (or run `scripts/install.sh` again). Restart Claude Code, and restart open Codex and `agy` sessions so they pick up the new engine.

If your `bridge.toml` from 10.1.3 defines a lane with `job = "lead"`, it still loads and runs as an ordinary worker in 10.1.4 because headless lead seats ship disabled at every entry point. `csr-engine companion bridge config check` prints one warning for it.

### From 10.1.2 to 10.1.3

The 10.1.3 Bridge defaults on for disclosed vendors at first setup. Setup preserves a previous refusal. Use `csr-engine companion bridge off` or `CSR_NO_BRIDGE=1` to disable it. With the Bridge enabled, check the following host steps:

1. Start `codex` once in a terminal and accept the CSR hook when Codex asks.
2. Restart agy sessions that were open.
3. Restart Claude Code sessions, so the MCP server lists the bridge tools.

When agy records are available, the daemon can mirror their scrubbed text. `CSR_NO_MIRROR=1` stops these copies.

## Coming from another tool

Install CSR alongside your current tool. Test both. CSR indexes the same `~/.claude/projects/**/*.jsonl` files with no migration needed.

## Rollback to v7.x

Preview removal before changing versions. Keep a verified backup of the database and transcript mirror. The mirror may hold the last copy of a session.

```bash
csr-engine uninstall --dry-run
```

Follow the [uninstall guide](#/docs/installation) to remove the current integrations while retaining history. A v7.x installation also needs its own services and MCP registration.

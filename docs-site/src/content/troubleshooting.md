---
title: Troubleshooting
---

## Installation

### "spawn ENOENT"
Check `PATH` and the executable path recorded in the host’s MCP configuration. Verify the file exists.
```bash
which csr-engine || curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
```

### Intel Mac
No ONNX binaries. Use Linux VM, WSL2, or Apple Silicon.

### Windows paths
```bash
ln -s /mnt/c/Users/<windows-user>/.claude ~/.claude
```

## MCP

### Tools not available
```bash
claude mcp remove claude-self-reflect 2>/dev/null
csr-engine setup
# Restart Claude Code
```

## Bridge

### Codex never shows notes
Codex skips a hook it does not trust, with no message. Start `codex` in a terminal once and accept the CSR hook. Check with `csr-engine companion bridge status`.

### An agy session does not enroll
agy reads its hooks when it starts. Restart the session, or run `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>`.

### The bridge tools are missing in Claude Code
The server lists Bridge tools according to the current setting. Refresh or restart a client that cached an earlier tool list.

### CSR_NO_BRIDGE is set but the daemon still checks leads
The daemon keeps the environment that setup gave it. Run `csr-engine setup` again with the variable set, or use `csr-engine companion bridge off`.

## Search

### No results
```bash
csr-engine status    # Check counts
csr-engine --import  # Re-import
csr-engine eval      # Diagnostics
```

## Performance

### Slow first startup
Check model acquisition, index generation loading or rebuilding, and whether the request went through the daemon.

### Inspecting the DB with system sqlite3 (macOS)
Run `csr-engine status --deep` to request a fresh integrity check using the engine’s SQLite connection.

## AI Narratives

### Unexpected charges
Check host credentials, Batch, API workers, probes and the selected companion reader. See [Privacy & Security](#/docs/privacy) for payloads, payers and switches.

Unsetting a variable in one shell does not reach a process that is already running. A running MCP server and a running daemon keep the key they started with, and a launchd daemon takes its environment from its plist, not from your shell. To stop the charges:

1. Remove `ANTHROPIC_API_KEY` from every place that supplies it: your shell profile, the `EnvironmentVariables` block of the daemon's plist if you run `scripts/launchd/com.ramakay.csr-engine.daemon.plist`, an `env` block for the MCP server in Claude Code's config, and an `env` block or `apiKeyHelper` in your Claude Code `settings.json`. If you passed `--anthropic-key` to `csr-engine setup`, also delete the line from `~/.claude-self-reflect/.env`.
2. Reload the managed launch agent with setup after changing its environment:
```bash
csr-engine setup
```
For a daemon you started by hand, stop it and start `csr-engine daemon` again from a shell that no longer has the key. To run a daemon with the Batch API narrator off whatever the environment holds, start it with `csr-engine daemon --no-ai`.
3. Restart your coding agent sessions so their MCP servers start without the old key.

`CSR_NO_AI_NARRATIVES=1` stops the briefing, the story calls, ratification and the model calls of the dream commands. Their local stages still run. It does not stop the Batch API narrator. Companion Dreams is a separate switch: turn off Dreams in `/config`, or set `CSR_NO_DREAMING=1` in the environment Claude Code runs in.

## Companion

### No CSR panel in a plain terminal
Type `/csr` in Claude Code to request the panel. In herdr, check the pane binding and the session’s terminal. See [Choose your view](#/docs/companion-views).

## Help

- `csr-engine eval --full` prints 25 results plus a census line at this release tip.
- [GitHub Issues](https://github.com/ramakay/claude-self-reflect/issues)

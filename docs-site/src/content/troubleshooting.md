# Troubleshooting

Find your symptom, then its cause and fix.

## Why did setup fail?

### "no MCP host verified"

- Setup could not verify an MCP registration for Claude Code, Codex or agy.
- Install Claude Code, Codex or agy and run `csr-engine setup`. For agy hooks alone, run `csr-engine setup --host-memory agy`.

### "spawn ENOENT"

- **Cause:** the program path in the agent's MCP configuration does not exist.
- **Fix:** check the path, install again if needed, and run setup.

```bash
which csr-engine || curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
```

### Setup fails with no network

- **Cause:** the first run downloads a search model.
- **Fix:** connect once, or fill the model cache first.

### Intel Mac

- **Cause:** there is no build for Intel Macs.
- **Fix:** use an Apple silicon Mac, Linux or WSL2.

### Windows paths in WSL2

- **Cause:** your transcripts are on the Windows side.
- **Fix:** link them into your Linux home.

```bash
ln -s /mnt/c/Users/<windows-user>/.claude ~/.claude
```

## Why are my tools missing?

- **Cause:** the registration is missing or stale, or the session started before it.
- **Fix:** run `claude mcp list`, then `csr-engine setup`, then restart Claude Code.

## Why are Bridge or local memory notes missing?

### Codex shows nothing

- **Cause:** Codex skips hooks it does not trust, without a message.
- **Fix:** start `codex` in a terminal and approve the hooks with `/hooks`. Check `csr-engine companion bridge status`.

### agy does not join or recall

- **Cause:** agy reads its hooks only when it starts.
- For recall, unset `CSR_NO_HOST_MEMORY` and run `csr-engine setup --host-memory agy`. To join a room, turn the Bridge on. Start a new agy session to load the hooks. To join a running one, use `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>`.

### Bridge tools are missing

- **Cause:** the client cached an old tool list, or the Bridge is off.
- **Fix:** check `csr-engine companion bridge status`, then restart the client.

### The daemon ignores `CSR_NO_BRIDGE`

- **Cause:** a running daemon keeps the environment it started with.
- **Fix:** on macOS, run `csr-engine setup` with the variable set. If you run the daemon yourself, restart it with the variable. Or use `csr-engine companion bridge off`.

## Why is search empty or weak?

### No results

```bash
csr-engine status    # check the counts
csr-engine --import  # import again
csr-engine eval      # diagnostics
```

### Results look like the old search

- **Cause:** the message index is not ready. The earlier search answers until then.
- **Fix:** check `csr-engine status`, or run `csr-engine vindex parts`. The first build waits while on battery. `CSR_MESSAGE_PARTS=0` keeps the index off.

### Answers say they used words only

- **Cause:** the daemon is set up but not answering.
- **Fix:** on macOS, run `csr-engine setup`. If you run it yourself, start `csr-engine daemon`.

### Codex or agy sessions are missing on Linux

- **Cause:** setup starts no daemon there. Search builds its index without one, but the daemon brings in new Codex and agy sessions, runs the overnight checks and makes nightly backups.
- **Fix:** keep `csr-engine daemon` running.

## Why is the first request slow?

- **Cause:** a first download of the small embedding model, an index rebuild, a daemon that has just started, or a first search after idle. On one large store, 5 of 16 first searches after idle took longer than six seconds.
- **Fix:** wait, then ask again. See [what the first run downloads](#/docs/installation#what-the-first-run-downloads).

For a database check on macOS, use `csr-engine status --deep`, not the system `sqlite3`.

## Which caller charged my account?

- **Cause:** a model call used a key or login in that process's environment.
- **Fix:** find the caller in [Privacy](#/docs/privacy), with its payer and off switch.

A running MCP server or daemon keeps the key it started with. To stop API charges:

1. Remove `ANTHROPIC_API_KEY` everywhere: your shell profile, the daemon's plist `EnvironmentVariables`, the `env` block of the MCP server, and `env` or `apiKeyHelper` in Claude Code's `settings.json`. If you used `--anthropic-key`, also delete the line in `~/.claude-self-reflect/.env`.
2. On macOS, run `csr-engine setup` to reload the daemon. If you run it yourself, restart it from a shell without the key. `csr-engine daemon --no-ai` turns off the Batch narrator.
3. Restart your agent sessions.

`CSR_NO_AI_NARRATIVES=1` stops briefings, stories, ratification and dream command calls. It does not stop the Batch narrator. Companion dreams have their own switch: **Dreams** in `/config`, or `CSR_NO_DREAMING=1`.

## Why is the panel missing?

- **Cause:** a plain terminal has no side pane.
- **Fix:** type `/csr` in Claude Code. In herdr, check the pane and its session. See [Choose your view](#/docs/companion-views).

### The pane shows the old cards

- **Cause:** the picture panel needs a terminal that shows pictures, and a GPU. If it cannot start, or three pictures in a row fail, the classic cards take over.
- **Fix:** read the last line of `~/.claude-self-reflect/csr-companion/pane-errors.log`. It names the reason. The pane tries again by itself after 1, 5 and 30 minutes, then every hour. To try now, press `q` and open the pane again. Check that `CSR_COMPANION_RENDERER` is not `classic` and `CSR_COMPANION_PIXELS` is not `0`.

### You want the old cards back

- **Fix:** set `CSR_COMPANION_RENDERER=classic` where herdr's panes start, for example in `~/.zshrc`. Then start a new herdr session.

## Why can Self-Reflect not compact a Codex session?

- **Cause:** Ask and manual requests need the Codex terminal's shared server. A terminal started with `--no-daemon` or `-c` runs its own, and so does the desktop app.
- **Fix:** type `/compact` there instead.

For offers, choose Ask and check `/hooks` in Codex. Approve the full Stop hook that comes with the [Bridge](#/docs/bridge). It still works after you turn the Bridge off. `stop-what-if` alone cannot make an offer. [Compaction](#/docs/compaction) explains when to expect one.

## Why did a dream go to my agent?

- **Cause:** it is on by default since 10.1.6. A dream goes five seconds after it appears, or with your next message.
- **Fix:** press **Cancel** during the countdown. To turn it off, run `csr-engine setup --dreams-to-agent off`. See [Dreams that go to your agent](#/docs/companion#dreams-that-go-to-your-agent).

## Why is a context or quota reading missing?

- **Cause:** not every agent reports it. Claude Code does. Codex CLI can show a warning at 75% or higher. agy reports no context percentage. An unknown reading shows as `ctx --`.
- **Fix:** for account limits, check your login and the [quota setting](#/docs/privacy).

### Gemini says "signed out" or "agy is too old"

- **Cause:** agy has no valid login, or it is older than 1.5.22. Self-Reflect asks agy only in a way that cannot open a browser page.
- **Fix:** run `agy` and sign in, or run `agy update`. The meter can take a few minutes to notice, and up to 6 hours if agy leaves no trace of the sign-in.

### Google sign-in pages open by themselves

- **Cause:** a fault in versions before 10.1.6, when agy was installed but signed out.
- **Fix:** upgrade, run setup and restart your agents.

## Why did removal stop partway?

- **Cause:** the daemon is still running, so the uninstaller keeps the package, program and data.
- **Fix:** read the last `not finished:` line, stop the daemon, and run `csr-engine uninstall --dry-run` again. See [preview removal](#/docs/installation#preview-removal).

## Where can I report a problem?

- Run `csr-engine eval --full` for a longer report. Read it before you share it.
- Open a [GitHub issue](https://github.com/ramakay/claude-self-reflect/issues).

## Where to go next

- [Verify a first result](#/docs/quickstart) after the repair.

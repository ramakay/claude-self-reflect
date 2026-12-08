# Install, verify or remove Self-Reflect

Register the engine with your coding agents, check what setup enabled and preview what removal would keep.

**Works in** Claude Code for full setup. Codex can register through its CLI. agy registration requires Bridge consent.

## Check your host

| Platform | Status |
|----------|--------|
| macOS (Apple Silicon) | **Fully supported** |
| Linux x86_64 | **Fully supported** (built on Ubuntu 24.04, glibc 2.39; older glibc is not supported) |
| Linux ARM64 | **Fully supported** (built on Ubuntu 24.04, glibc 2.39; older glibc is not supported) |
| macOS (Intel) | Not supported (no prebuilt binary; the ONNX runtime has no x86_64-apple-darwin build) |
| Windows | WSL2 required |

Plain setup can configure Codex or agy before reporting “Setup Incomplete” when Claude Code is absent. Allow space for the binary, model, index and mirror.

### Use the Linux binary in WSL2

Start your coding agent in WSL2 Ubuntu and install the Linux binary in the same environment:

```bash
# Inside WSL2 Ubuntu
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
# Run csr-engine setup only if activation was skipped.
```

If the source history lives on Windows, link it only when the WSL destination does not already exist.

```bash
ln -s /mnt/c/Users/<windows-user>/.claude ~/.claude
```

> Run your coding agent and the native Linux binary in the same WSL2 environment.


## Install and choose what to enable

With the shell installer:

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

The installer verifies the SHA256 checksum. Answer yes to run setup and accept its dream settings. After a download-only install, run `csr-engine setup` when ready.

With npm:

```bash
npm install -g claude-self-reflect
claude-self-reflect setup
```

If postinstall was skipped, the wrapper checks the installed engine before activation. A macOS upgrade can restart an already-loaded daemon.

| Variable | Effect |
|----------|--------|
| `CSR_AUTO_SETUP=1` | Run setup without prompting |
| `CSR_SKIP_SETUP=1` | Download only, never run setup |
| `CSR_NO_DAEMON=1` | Setup does not install or start the daemon (dreams and background enrichment then need `csr-engine daemon` run by hand) |

### Pin a version or install offline

Pin the shell installer with `--version v10.1.0` or `CSR_VERSION=10.1.0`. For an offline install, set `CSR_TARBALL` to the release tarball and put `checksums.txt` beside it, or set `CSR_CHECKSUMS` to the checksums file. Alternatively, point `CSR_RELEASE_BASE_URL` at the directory containing both files. The installer stops if it cannot verify the checksum.

### Review the consent prompts

The interactive installer can ask about model limits, Bridge vendors and lead handoff. Adding vendors or changing handoff settings can prompt again.

- **Show model limits?** (macOS) No unless you type yes. Lets the pane read Claude Code's login token from the Keychain to show each model's weekly limit.
- **Keep the live bridge on?** Yes unless you type `n`. The first screen lists the integration destinations for the disclosed agents (hooks, MCP entry, instruction block) and how to turn it off. See [The Bridge](#/docs/bridge).
- **Move the lead to another agent when the lead's weekly allowance runs low?** No unless you type yes. Asked when the Bridge is on or being turned on.

With `CSR_AUTO_SETUP=1`, setup uses presets or retained choices. Fresh defaults leave model limits and automatic handoff off and enable the Bridge for disclosed vendors. `CSR_NO_BRIDGE=1` disables it.

Setup can install the Claude Code companion plugin after the engine steps succeed. Use `--no-companion` to skip it or `csr-engine companion plugin install` to retry it. Read the [caller and billing table](#/docs/privacy) before enabling model calls.

## Verify registration and consent

```bash
csr-engine status
csr-engine companion bridge status
```

Check the room, consent and active peers. Start Codex in a terminal and accept the CSR hook if you want hook delivery. Restart open agy sessions to load their registrations. Refresh the MCP tool list or restart clients that cache it. Use `csr-engine setup --codex-only` to repair just the Codex MCP registration.

## Upgrade within 10.x

Open coding agent sessions and the running daemon can still be using the previous binary. After you install it (the install script, `npm install -g claude-self-reflect`, or a copy of the binary), do these steps:

1. Run setup again: `claude-self-reflect setup` if you installed with npm, `csr-engine setup` otherwise. It is safe to repeat. It registers hooks a newer build added (for example `PostCompact`) and rewrites the launch agent when its settings changed (for example `ProcessType Interactive`). It tells you what it changed.
2. Run `csr-engine status`. Two fields tell you whether the upgrade is complete:
   - `hooks_missing` lists hook events the build installs that `~/.claude/settings.json` lacks. `degraded` repeats the cause in words. `csr-engine hook install --apply` fixes just the hooks.
   - `stale_processes` lists detected older processes. `mcp_binary_stale` specifically identifies a stale stdio MCP server.
3. Restart your coding agent sessions that were open during the upgrade. An open session keeps its old MCP server until it restarts. A dormant pane shows up in `stale_processes` until you restart it.

For npm, use `claude-self-reflect setup`. If postinstall was skipped, the wrapper checks the installed engine against the package version and attempts an update. Inspect its report and `csr-engine --version` before continuing.

After replacement, check the managed daemon and restart stale sessions. Copying a binary alone does not restart a running process.

### From 10.1.4 to 10.1.5

No manual corpus migration is required. Refresh the registrations and restart stale processes as above. The Bridge creates the Codex pane binding table on upgrade.

### From 10.1.3 to 10.1.4

There is no data migration. Upgrade as above: run `npm install -g claude-self-reflect` then `claude-self-reflect setup` (or run `scripts/install.sh` again). Restart Claude Code, and restart open Codex and `agy` sessions so they pick up the new engine.

If your `bridge.toml` from 10.1.3 defines a lane with `job = "lead"`, it still loads and runs as an ordinary worker in 10.1.4 because headless lead seats ship disabled at every entry point. `csr-engine companion bridge config check` prints one warning for it.

### From 10.1.2 to 10.1.3

The 10.1.3 Bridge defaults on for disclosed vendors at first setup. Setup preserves a previous refusal. Use `csr-engine companion bridge off` or `CSR_NO_BRIDGE=1` to disable it. With the Bridge enabled, check the following host steps:

1. Start `codex` once in a terminal and accept the CSR hook when Codex asks.
2. Restart agy sessions that were open.
3. Restart Claude Code sessions, so the MCP server lists the bridge tools.

When agy records are available, the daemon can mirror their scrubbed text. `CSR_NO_MIRROR=1` stops these copies.

## Upgrade from 9.5.8

9.5.8 is the last 9.x release on npm.

- **npm:** run `npm install -g claude-self-reflect`, then `claude-self-reflect setup`.
- **curl installer:** run the install script and answer yes at "Run setup now?". Where it cannot prompt, it prints the `csr-engine setup` command to run.

Restart open coding agents after setup updates their registrations. In Claude Code, the companion can open beside the session in herdr or inside it with `/csr`. See [Choose your view](#/docs/companion#choose-a-view). Source transcripts survive setup. The import writes corpus records, index data and metadata. Check `csr-engine status` after setup.

### Moving from another tool

Install CSR alongside your current tool. Test both. CSR indexes the same `~/.claude/projects/**/*.jsonl` files with no migration needed.

## Migrate a retired v7 installation

v8 replaced the Python, Docker and Qdrant stack with a Rust binary and local embeddings. Check that your original conversation files and a verified backup are available before stopping the old services. Inspect the v7 Compose project and its MCP registration first.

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

### Roll back to the retired v7 stack

Preview removal before changing versions. Keep a [verified backup](#/docs/configuration#back-up-a-live-database) of the database and transcript mirror. The mirror may hold the last copy of a session.

```bash
csr-engine uninstall --dry-run
```

Follow the [uninstall guide](#/docs/installation#preview-removal) to remove the current integrations while retaining history. A v7.x installation also needs its own services and MCP registration.

## Preview removal

Keep a verified backup if the mirror holds the last copy of a turn. Ordinary removal retains the database, reflections, settings and mirror. With `--purge`, the database, reflections and settings go, but the mirror stays. With `--purge-mirror`, captured transcripts go too. [Check the retained sources](#/docs/recovery) before removing either fallback.

```bash
csr-engine uninstall --dry-run
csr-engine uninstall --dry-run --purge
csr-engine uninstall --dry-run --purge-mirror
```

Read the paths in the matching preview. To apply that plan, keep the same options and replace `--dry-run` with `--yes`.

The uninstaller reports which integrations, caches and binaries it removes. It backs up host configuration before editing it and preserves unrelated entries. A binary outside the managed install location can need a separate removal step. The model cache is removed even when you keep the database. The original Claude project transcripts stay in place. Restart the listed sessions. An old session can keep using its old hooks and recreate the data folder after a purge.

The uninstaller signals only the managed daemon after checking its identity. Other running sessions are listed for you to restart. If the daemon has not stopped, the command retains the binary, npm package and data. Read the final `not finished:` line, then repeat the preview before applying any remaining step.

## Where to go next

- [First result](#/docs/quickstart) to check that your agent can read a request you recognize.

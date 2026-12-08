---
title: Installation
---

## Requirements

- **macOS** (Apple Silicon) or **Linux** (x86_64 / ARM64). The Linux binaries are built on Ubuntu 24.04 (glibc 2.39); older glibc is not supported
- Plain setup needs Claude Code today for a clean exit. It can configure Codex or agy before reporting “Setup Incomplete”.
- Allow space for the binary, the local embedding model, the index and the transcript mirror. Storage grows with the history you capture.
- The optional [herdr](https://herdr.dev) terminal multiplexer can show a companion pane. Claude Code also supports an in-session panel. See [Choose your view](#/docs/companion-views).

Local search and the Rust companion pane run without Docker, Node, Python or a model API key. Remote features have their own requirements.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

The shell installer verifies the binary’s SHA256 checksum. Interactive installs offer to run setup. Setup imports eligible history, registers host integrations and can install the Claude Code companion plugin and the macOS daemon. Bridge consent controls the Codex and agy hooks.

Without an interactive prompt, the shell installer leaves setup to you unless you set `CSR_AUTO_SETUP=1`.

| Variable | Effect |
|----------|--------|
| `CSR_AUTO_SETUP=1` | Run setup without prompting |
| `CSR_SKIP_SETUP=1` | Download only, never run setup |
| `CSR_NO_DAEMON=1` | Setup does not install or start the daemon (dreams and background enrichment then need `csr-engine daemon` run by hand) |

To pin a release, pass `--version` (`curl -fsSL .../install.sh | sh -s -- --version v10.1.0`) or set `CSR_VERSION=10.1.0`; both `10.1.0` and `v10.1.0` work. To install from files you already have, set `CSR_TARBALL=/path/to/csr-engine-<target>.tar.gz` with `checksums.txt` beside it (or `CSR_CHECKSUMS=/path`), or set `CSR_RELEASE_BASE_URL` to a directory, `file://` URL or https URL that holds both files (used as given, no version directory added). A local tarball, directory or file:// source makes no network call, and the checksum is always verified: without a checksums file the install stops. Answering yes at "Run setup now?" also gives setup its consent for dreams, so it does not ask a second time.

The interactive installer can ask about model limits, Bridge vendors and lead handoff. Adding vendors or changing handoff settings can prompt again.

- **Show model limits?** (macOS) No unless you type yes. Lets the pane read Claude Code's login token from the Keychain to show each model's weekly limit.
- **Keep the live bridge on?** Yes unless you type `n`. The first screen lists the integration destinations for the disclosed agents (hooks, MCP entry, instruction block) and how to turn it off. See [The Bridge](#/docs/bridge).
- **Move the lead to another agent when the lead's weekly allowance runs low?** No unless you type yes. Asked when the Bridge is on or being turned on.

With `CSR_AUTO_SETUP=1`, setup uses presets or retained choices. Fresh defaults leave model limits and automatic handoff off and enable the Bridge for disclosed vendors. `CSR_NO_BRIDGE=1` disables it.

### What calls `claude -p`

Briefings and session stories can use host CLI credentials. Batch, companion looks and API workers have separate billing paths. Before enabling a caller, check its credential, default and control in [Network and model use](#/docs/privacy).

| Caller | When it can run | What determines the call | Control |
|---|---|---|---|
| Session briefing | Claude Code startup or resume | A matching cached briefing can be reused | `CSR_NO_AI_NARRATIVES=1` |
| Ratification | Daemon finds an eligible conversation | Recency and the remaining hourly budget gate each call | `CSR_RATIFICATION_PER_HOUR`, `CSR_RATIFICATION_DAYS`, `CSR_NO_RATIFICATION=1` |
| Narratives and stories | Eligible session end or story refresh | Selected evidence is sent for a model summary | `CSR_NO_AI_NARRATIVES=1` |
| Nightly model threads (Claude Code only) | Scheduled dream cycle | Requires eligible episodes and `CSR_DREAM_THREADS=1` | Leave threads off or set `CSR_NO_DREAMING=1` in the daemon |

By default the daemon allows up to four ratification calls in a rolling hour and considers conversations active in the last seven days. Run setup with the desired daemon variables set. Setup copies supported settings to the macOS launch agent and filters reserved names.

The default model differs by caller, and each has its own variable. Each chain tries your variable first (if set), then the caller's default, then the Claude Code CLI's own default (no `--model`).

| Caller | Default model | Variable that changes it |
|--------|---------------|--------------------------|
| Briefing, session narratives and stories, `csr-engine dream backfill`, `csr-engine dream --report` headlines | `haiku` | `CSR_NARRATIVE_MODEL` |
| Ratification (daemon) | `haiku` | `CSR_RATIFICATION_MODEL` |
| Dreams: dream threads and the plan pass (`CSR_DREAM_THREADS=1`), `csr-engine dreams` | `sonnet-5` (the `balanced` tier) | `CSR_DREAM_THREAD_MODEL` names a model; `CSR_DREAM_EFFORT` (`less`, `balanced` or `max`) picks `haiku-4`, `sonnet-5` or `opus-5`, and the model variable wins |

`csr-engine status` shows the first model dreams try in `dream.effort.model`. Set the variable where Claude Code starts (hooks read it there) and run setup with it set so the daemon's agent keeps it. Defaults are unchanged.

On macOS, run setup with the daemon settings you want launchd to inherit. Setup filters reserved and setup-only variables before writing the agent file.

### npm

```bash
npm install -g claude-self-reflect
claude-self-reflect setup
```

When npm postinstall runs, it can download the engine. `CSR_AUTO_SETUP=1` requests setup during installation. If postinstall was skipped, use `claude-self-reflect setup` to check and update the engine before activation. A macOS upgrade can restart an already-loaded daemon.

### The companion plugin

After the engine steps succeed, setup can install the Claude Code companion plugin. Use `/csr` to request the panel. A compatible [herdr](https://herdr.dev) session can open a separate pane. See [Choose your view](#/docs/companion-views).

- `csr-engine setup --no-companion` skips the plugin.
- If the install fails or is skipped, setup prints the reason and the command that retries it: `csr-engine companion plugin install`.
- A failed plugin install never fails setup.

## Verify

```bash
csr-engine status
```

Restart your coding agent sessions, then ask "What did we work on recently?"

## Platform Support

| Platform | Status |
|----------|--------|
| macOS (Apple Silicon) | **Fully supported** |
| Linux x86_64 | **Fully supported** (built on Ubuntu 24.04, glibc 2.39; older glibc is not supported) |
| Linux ARM64 | **Fully supported** (built on Ubuntu 24.04, glibc 2.39; older glibc is not supported) |
| macOS (Intel) | Not supported (no prebuilt binary; the ONNX runtime has no x86_64-apple-darwin build) |
| Windows | WSL2 required |

### Windows (WSL2)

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

## Uninstall

Preview removal first. `--purge` deletes the database, saved reflections and settings but retains the mirror. `--purge-mirror` also deletes captured transcripts, which can be their last copies.

```bash
csr-engine uninstall --dry-run               # keep history and settings
csr-engine uninstall --dry-run --purge       # delete the database and settings, keep the mirror
csr-engine uninstall --dry-run --purge-mirror # also delete mirrored transcripts
# After reviewing the preview, keep the same options and replace --dry-run with --yes.
```

It removes CSR's hooks from `~/.claude/settings.json` (your other hooks stay; a `settings.json.csr-uninstall-<time>` backup is written first), the `claude-self-reflect` MCP entry (and any project-scoped entry of that name, through `claude mcp remove -s local` run from the project folder), the companion plugin and its cache under `~/.claude/plugins/cache/claude-self-reflect`, the launch agent `setup` wrote (a plist you wrote yourself is left alone), and the npm global package `claude-self-reflect` when `npm ls -g` lists it. Your data is kept by default: `~/.claude-self-reflect/` (database, settings, the transcript mirror) stays, and its path and size are printed with "kept; --purge deletes it". `--purge` deletes that folder except the transcript mirror, which can hold the last copy of captured Claude Code, Codex or agy turns; `--purge-mirror` deletes the mirror too. (`--keep-data` from older versions is still accepted and does nothing.) `~/.claude/projects` is never touched. The Codex MCP entry is removed through `codex mcp remove`, with Codex's `config.toml` copied aside first. The launch agent is booted out and its plist deleted first, so nothing starts the daemon again at login. Uninstall then waits up to 35 s (launchd's `ExitTimeOut` plus 5 s) for the daemon to exit. A daemon still running then gets one SIGTERM, sent only when launchd and `daemon.lock` name the same pid, and 5 s more. If the daemon has not stopped, the npm package, the binary and, with `--purge`, the data folder stay, the command exits 1, and its last line starts with "not finished:" and gives the exact command that finishes once `launchctl print` no longer finds the job. It also deletes the model cache `~/Library/Caches/csr-engine` (the downloaded embedding model; it is not your data, so it goes without `--purge` too), and last every csr-engine binary the hooks, the MCP entries and the launch agent named, plus the one running: a copy in `~/.local/bin` is deleted, any other (a build folder, `/usr/local/bin`) is not touched and its exact `rm` line is printed. Every step prints a line for what it removed or kept. Running csr-engine sessions are listed at the end with their PIDs, and never signalled (only the launchd daemon can get that one SIGTERM): restart them, or they keep using the old hooks and, after `--purge`, recreate the data folder. The plan (without `--yes`) runs only read-only probes (`npm ls`, `ps`). It also removes CSR's entries from `~/.codex/hooks.json`, `~/.gemini/config/hooks.json` and `~/.gemini/config/mcp_config.json`, and keeps every other entry.

If removal is incomplete, review the reported paths and run the preview again:

```bash
csr-engine uninstall --dry-run
```

Use the reported paths and remaining steps if removal is incomplete. The supported uninstaller handles host registrations, hooks and the companion integration.

# Installation

Install one binary, run one setup command, and check what it registered.

## Check your host

| Platform | Status |
|----------|--------|
| macOS (Apple Silicon) | **Fully supported** |
| Linux x86_64 | **Fully supported** (built on Ubuntu 24.04 with glibc 2.39; an older glibc may not work) |
| Linux ARM64 | **Fully supported** (built on Ubuntu 24.04 with glibc 2.39; an older glibc may not work) |
| macOS (Intel) | Not supported (no prebuilt binary, ONNX runtime has no x86_64-apple-darwin build) |
| Windows | WSL2 required |

The Companion's picture panel needs a GPU, a terminal that shows pictures and [herdr](https://herdr.dev). Without them you get simpler cards. See [Which view to use](#/docs/companion-views).

The agy usage meter needs agy 1.5.22 or later.

Plain `csr-engine setup` imports history and registers local search, prompt recall, an opening recap and confirmed file-edit tracking in each detected Claude Code, Codex and agy installation. Claude Code also gets the Companion plugin. Setup checks each MCP registration independently and reports any failure. Review new or changed Codex hooks in `/hooks` and start a new agy session. Allow space for the program, models, indexes and transcript copies.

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

## Without a daemon

On macOS, setup starts a background service, the daemon. On Linux and WSL2 it does not, and you do not need one to search.

- **Search works.** The first open agent session builds the message index by itself. Only one session builds at a time. When it closes, the build stops, and the next session goes on. Until the index is ready, the earlier search answers.
- **Copies of your transcripts.** Claude Code’s hooks copy the session you are in. They leave a backlog of more than 8 MB to the daemon, so an older long session may have no copy yet. `csr-engine mirror sync` makes them now.
- **Some work needs the daemon.** It brings in new Codex and agy sessions and your saved plans, checks past edits against git, and makes the nightly backup if you turned that on. It also builds the index between sessions.

To have that too, run the daemon yourself and leave it running:

```bash
csr-engine daemon
```

Linux uses quick ranking. On the 676 public questions, also used during development, it put the answer first 421 times and found 585 within eight results, fewer than Funes (601). [Read the numbers](#/docs/recall-eval).


## Install and choose what to enable

With the shell installer:

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

The installer verifies the SHA-256 checksum. Answer yes to run setup. Yes also accepts Dreams and the background `claude -p` calls on your plan. Live what-if questions are on by default for all three agents. Each needs its own signed-in plan and available quota. After a download-only install, run `csr-engine setup` when ready.

With npm (Node 18 or later):

```bash
npm install -g claude-self-reflect
claude-self-reflect setup
```

The package downloads the binary from GitHub Releases and checks its SHA-256. If postinstall was skipped, the wrapper checks the installed engine before activation. A macOS upgrade can restart an already-loaded daemon.

| Variable | Effect |
|----------|--------|
| `CSR_AUTO_SETUP=1` | Run setup without prompting |
| `CSR_SKIP_SETUP=1` | Download only, never run setup |
| `CSR_NO_DAEMON=1` | (macOS) Setup does not install or start the daemon. See [Without a daemon](#/docs/installation#without-a-daemon). |

### Pin a version or install from a file

Pin the shell installer with `--version v10.1.7` or `CSR_VERSION=10.1.7`. To install from a local file, set `CSR_TARBALL` to the release tarball. Put `checksums.txt` beside it, or set `CSR_CHECKSUMS`. Or point `CSR_RELEASE_BASE_URL` at a directory that holds both files. The installer stops if it cannot verify the checksum.

The program installs from a local file; a fresh machine still fetches the search models once. Setup loads the small model in its first step. With no network and no cached copy, setup stops there.

### Review the consent prompts

The interactive installer can ask about model limits, Bridge vendors and lead handoff. Adding vendors or changing handoff settings can prompt again.

- **Show model limits?** (macOS) No unless you type yes. Lets the Companion read Claude Code's login token from the Keychain to show each model's weekly limit and keep your weekly total current while your windows are idle.
- **Keep the live bridge on?** Yes unless you type `n`. The first screen lists the integration destinations for the disclosed agents (hooks, MCP entry, instruction block) and how to turn it off. See [The Bridge](#/docs/bridge).
- **Dreams go to your agent by themselves. Keep this on?** Yes unless you type `n`. Setup asks when Dreams are on. See [what it does](#/docs/companion#dreams-that-go-to-your-agent).
- **Move the lead to another agent automatically?** When the Bridge is enabled, press Enter to keep the displayed setting. The default is yes. Type `n` to disable automatic handoff.

With `CSR_AUTO_SETUP=1`, setup uses presets or retained choices. On a fresh install, the Bridge is on for the disclosed vendors and automatic handoff is on. Model limits stay off. `CSR_NO_BRIDGE=1` disables the Bridge.

Setup can install the Claude Code companion plugin after the engine steps succeed. Use `--no-companion` to skip it or `csr-engine companion plugin install` to retry it. Read the [caller and billing table](#/docs/privacy) before enabling model calls.

### Choose local memory hooks for Codex and agy

Claude Code receives automatic memory hooks during plain `csr-engine setup`. Codex and agy get local prompt recall, opening recaps and confirmed file-tool edits by default, including on upgrades. Turn off their local memory and save the choice with `csr-engine setup --host-memory off`. Restore either host, or both:

```bash
csr-engine setup --host-memory codex agy
```

Pass `codex` or `agy` alone to configure one host. Each gets `session-start-memory`, `prompt-submit-memory` or `pre-invocation-memory`, and `post-tool-use-local`. Setup adds `stop-what-if` if what-if questions are on and the full Bridge Stop hook is absent. This flag leaves Bridge consent, MCP registrations, agy permissions and the corpus database unchanged.

- **Codex:** writes `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`) without creating `.hook-trust` or bypassing native trust. Review new or changed hooks in Codex using `/hooks`.
- **agy:** updates the `csr-bridge` block in `~/.gemini/config/hooks.json`. Start a new `agy` session to load the updated hooks.
- **Edit boundary and opt-out:** `post-tool-use-local` records confirmed `apply_patch` edits in Codex and confirmed `edit_file` and `write_file` edits in `agy`. Set `CSR_NO_HOST_MEMORY=1` to stop prompt recall, recaps and local edit tracking in both hosts. `CSR_NO_CODEX_MCP=1` skips Codex setup and `CSR_NO_AGY=1` skips agy setup. agy search keeps its native tool approvals when the Bridge is off.

## What the first run downloads

The models come from Hugging Face. Sizes are in decimal MB.

| Machine | Your prompts are mostly English | One in five or more is in another language |
|---|---|---|
| Mac with a supported GPU | 960 MB | 1,650 MB |
| Machine without a supported GPU | 357 MB | 710 MB |

| Model | MB | Who fetches it | When |
|---|---|---|---|
| all-MiniLM-L6-v2 (the earlier search, hooks, notes) | about 91 | every machine | the first step of setup |
| bge-small-en-v1.5 | 134 | English prompts | first build of the message index |
| its GPU weights | 133 | English prompts, Mac GPU | first build of the message index |
| multilingual-e5-small | 487 | other languages | first build of the message index |
| its GPU weights | 471 | other languages, Mac GPU | first build of the message index |
| gte-reranker-modernbert-base | 602 | Mac GPU | first build of the message index |
| ettin-reranker-32m-v1 | 132 | no supported GPU | first build of the message index |

- "Other language" means that 20% or more of your newest prompts, and at least 20 of them, are not in English.
- Whatever builds the index downloads the message search models: the daemon, an open agent session without one, or `csr-engine vindex parts`. A question never starts a download.
- On battery the first build adds words only. The vectors wait for power.
- The message search models are checked by SHA-256.
- `CSR_MESSAGE_PARTS=0` downloads only the small model. The earlier search then answers.
- `CSR_PARTS_RANKING=full` without a GPU downloads a 602 MB re-ranker in place of the 132 MB one.
- The opt-in Gemma model is extra.

With the models on disk, import, index and search need no network. Your coding agent still talks to its own model. See [what leaves your machine](#/docs/privacy).

## Verify registration and consent

```bash
csr-engine status
csr-engine companion bridge status
```

Check the room, consent and active peers. Plain setup checks detected Claude Code, Codex and agy MCP registrations and reports `MCP hosts confirmed`. Native host tool discovery and hook review remain separate host steps: start Codex in a terminal and review hooks with `/hooks` after setup, and restart open agy sessions to load their registrations. Refresh the MCP tool list or restart clients that cache it. Use `csr-engine setup --codex-only` to repair the Codex MCP registration. It also applies the Codex compaction choice after successful registration.

## Upgrade

Install the new version, run setup again and restart your agents. [Upgrading](#/docs/upgrading) has the steps for each version.

## Preview removal

Keep a verified backup if the mirror holds the last copy of a turn. Ordinary removal retains the database, reflections, settings and mirror. With `--purge`, the database, reflections and settings go, but the mirror stays. With `--purge-mirror`, captured transcripts go too. [Check the retained sources](#/docs/recovery) before removing either fallback. Models in the `csr-engine` cache folder are removed in every case. Models under `~/.claude-self-reflect/models` go only with `--purge`. A folder you named with `CSR_PARTS_MODEL_DIR` stays: delete it by hand.

```bash
csr-engine uninstall --dry-run
csr-engine uninstall --dry-run --purge
csr-engine uninstall --dry-run --purge-mirror
```

Read the paths in the matching preview. To apply that plan, keep the same options and replace `--dry-run` with `--yes`.

The uninstaller reports which integrations, caches and binaries it removes. It backs up host configuration before editing it and preserves unrelated entries. A binary outside the managed install location can need a separate removal step. The preview is the plan: nothing is removed until you add `--yes`. The original Claude project transcripts stay in place. Restart the listed sessions. An old session can keep using its old hooks and recreate the data folder after a purge.

The uninstaller signals only the managed daemon after checking its identity. Other running sessions are listed for you to restart. If the daemon has not stopped, the command retains the binary, npm package and data. Read the final `not finished:` line, then repeat the preview before applying any remaining step.

## Where to go next

- [First result](#/docs/quickstart) to check that your agent can read a request you recognize.

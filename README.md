# Self-Reflect

<div align="center">

<img src="docs-site/public/favicon.svg" alt="Self-Reflect" width="80" height="80" />

[![npm](https://badge.fury.io/js/claude-self-reflect.svg)](https://www.npmjs.com/package/claude-self-reflect) [![downloads](https://img.shields.io/npm/dm/claude-self-reflect.svg)](https://www.npmjs.com/package/claude-self-reflect) [![MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT) [![Release](https://img.shields.io/github/v/release/ramakay/claude-self-reflect?label=release)](https://github.com/ramakay/claude-self-reflect/releases/latest) [![Claude Code](https://img.shields.io/badge/Claude%20Code-6B4FBB)](https://github.com/anthropics/claude-code) [![MCP](https://img.shields.io/badge/MCP-FF6B6B)](https://modelcontextprotocol.io/) [![Rust](https://img.shields.io/badge/Rust-000000?logo=rust)](https://github.com/ramakay/claude-self-reflect/tree/main/csr-engine) [![Local First](https://img.shields.io/badge/Local-4A90E2)](https://github.com/ramakay/claude-self-reflect) [![stars](https://img.shields.io/github/stars/ramakay/claude-self-reflect.svg?style=social)](https://github.com/ramakay/claude-self-reflect/stargazers)

**Claude reflects on its own work, and shows the receipts.**

Self-Reflect is Claude reflecting on its own past work, not a generic memory product. It runs from one Rust binary (about 138 MB) with embedded SQLite. No database server, no containers, no Python, and no API keys are required.

[Install](#install) | [What you get](#what-you-get) | [New in 10.1.5](#new-in-1015) | [The paper](#the-paper) | [Help wanted](#help-wanted) | [Docs](https://ramakay.github.io/claude-self-reflect/) | [Changelog](CHANGELOG.md) | [Archive](docs/README-archive.md)

> **v10.1.5:** Read the Bridge room feed, wake verified idle panes and omit images from new transcript mirror writes. See [CHANGELOG](CHANGELOG.md), [Docs changelog](https://ramakay.github.io/claude-self-reflect/docs/#/docs/changelog), and [Upgrading](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading).

</div>

---

## What you get

Without a record, Claude starts each session not knowing what it finished, what it left open, or what you corrected. Self-Reflect keeps that record locally and requires evidence.

| Capability | What it does |
|---|---|
| **Search** | Searches past Claude Code, Codex, and Antigravity (`agy`) sessions using SQLite full-text search and a local vector index. Exposes 16 MCP tools (21 with the Bridge on). |
| **Recap and receipts** | Opens sessions with one recap paragraph of intent, completed work, open items, and next steps. Every clause cites a commit, task, verdict, or correction, or drops out. After compaction, `csr_transcript` reads replaced turns back. |
| **Companion pane** | Shows session context, active workers, usage meters, dreamer notes, and compaction coaching beside Claude in [herdr](https://herdr.dev) or inside the terminal. |
| **Bridge** | Shares typed notes and managed worker runs between Claude Code, Codex, and `agy` sessions in one repo via local `bridge.db`. On by default; turn off anytime. |
| **Dreams** | Checks past conclusions against your git history and marks stale items with the commit that changed them. No LLM runs in that check. |

The pane's cards: Where the work stands, This session, Context, Agents, Bridge overview, Bridge, Monologue, Changes, What confused the agent (Same page? takes its place when the dreamer has a reading), Should be a skill / memory / tool, and CSR performance. The [Companion pane guide](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion) shows how to read them; the [archive](docs/README-archive.md#the-companion-pane-cards) describes each one.

> **[Explore the full documentation](https://ramakay.github.io/claude-self-reflect/docs/)**

---

## New in 10.1.5

- **Read the room.** Run `csr-engine companion bridge feed` for recent decisions, questions, replies and run changes. Add `--since`, `--limit` or `--json` to narrow or export the feed.
- **Wake a verified pane.** An addressed note can send a pull-by-ID prompt to an idle, unfocused Codex or agy pane in herdr when you request a wake.
- **Keep images out of new mirror writes.** Recognized images become markers before secret scrubbing. Use `CSR_MIRROR_KEEP_IMAGES=1` to keep them. Older copies retain their images.
- **Keep recall responsive.** The daemon can warm the serving index during recent activity, and recall can use more selective keyword queries on large corpora. The recall ranker stays the same, with no claimed change in recall quality.

## New in 10.1.4

- **Held masthead session names and "Where the work stands" sheet:** Sessions without a manual rename get a 2 to 4 word display name from the existing dreamer look with no extra model call. After the first name, a new name replaces it only when more than half of the words change, two consecutive looks agree on it, and those looks and the shown name are at least 30 minutes apart. Tap the name or press `N` to open **Where the work stands** (Done, Now, Next, Blocked, session CSR cost and value in input-price tokens with unknown costs marked `unknown`, and share of Claude's week; `T` opens Team, `c` copies rows with their source).
- **API lanes and `companion api setup`:** Run headless Claude workers on Anthropic API credit (`billing = "api"`, `cap_usd`, `kind = "credit"` gate) with free first-prompt sizing (`csr-engine companion bridge run <api-lane> --brief FILE --dry`), Keychain and prepaid wallet setup (`csr-engine companion api setup`, plus `--console`), a unified `Claude models` capacity line, an API lanes block on the Usage card, and an API row on Home meters.
- **Per-vendor worker counts:** The larger masthead and both Bridge headers count live workers by vendor (`Claude 0 · Codex 1 · API 1 · agy 0`, or `API off` when unset). Active subagents count under their vendor, and interactive sessions count as peers.
- **Bridge lead leases, 5-rung model gate, and elections:** Headless leads keep the lead between turns only for one prompt-cache lease (Claude Code 1 hour or 5 minutes; Codex and `agy` 15 minutes by default). Only rung 4 or 5 models may hold the lead, each transfer increments the room `term` (`CSR_LEAD_TERM`), and `csr-engine companion bridge lead elect [--stats]` inspects rankings without changing state (`defaults.auto_handoff` stays `false`). **Headless lead seats (`job = "lead"`) ship disabled at every entry point in 10.1.4**; `csr-engine companion bridge config check` warns once and runs the lane as an ordinary worker.
- **Silent faults in Needs you:** Once a minute, local checks scan daemon logs and usage feeds with no model or network calls. They surface up to 3 faults at the top of the Usage card's **Needs you** strip: 5 or more daemon `WARN`/`ERROR` lines in 30 minutes (`csr-engine status --deep`), or stale feeds (Claude 7-day over 30 minutes, Codex or `agy` over 2 hours).
- **Bridge database integrity and read-only sandboxes:** Bridge opens keep SQLite process locks, 3 or more I/O or integrity errors block writes, and the daemon keeps 24 verified snapshots while quarantining damaged files. Read-only Bridge commands (`status`, `ps`, `team`, `lead elect`, `brief`) open `bridge.db` read-only or from a snapshot inside write-denied sandboxes.

Read the guides: [The Companion pane](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion) | [The Bridge](https://ramakay.github.io/claude-self-reflect/docs/#/docs/bridge) | [Changelog](https://ramakay.github.io/claude-self-reflect/docs/#/docs/changelog) | [Upgrading](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading)

---

## Install

Install with curl or npm:

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

```bash
npm install -g claude-self-reflect
claude-self-reflect setup
```

**Consent and setup:** The installer verifies the binary checksum (SHA256) and asks before activating. Setup registers the MCP server, installs 8 hooks on 7 events, imports past conversations, installs the `csr-companion` plugin, and turns on the Bridge after one prompt (`csr-engine companion bridge off` or `CSR_NO_BRIDGE=1` turns it off). On macOS, setup installs and starts a launchd daemon (`CSR_NO_DAEMON=1` skips it). Non-interactive runs wait for `csr-engine setup` unless `CSR_AUTO_SETUP=1` is set. Restart Claude Code after setup, and restart open Codex and `agy` sessions on upgrade.

**Pinning, upgrades, and offline files:** Pin a version with `curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh -s -- --version v10.1.5` or `CSR_VERSION=10.1.5`. Install offline from downloaded files with `CSR_TARBALL` and `CSR_CHECKSUMS`, or `CSR_RELEASE_BASE_URL` (the checksum is always verified). Upgrading within 10.x needs no data migration: install the new binary and rerun `claude-self-reflect setup` (npm) or answer yes to setup (curl). See [Upgrading](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading) and [archive](docs/README-archive.md#upgrading-within-10x).

<details>
<summary>npm install details and what calls claude -p</summary>

- `npm install -g claude-self-reflect` downloads only the checksummed binary and does not touch `~/.claude`. npm 11.20 and later block package install scripts until allowed; run `claude-self-reflect setup` (not `csr-engine setup`) after install or upgrade so the package downloads or updates the binary. On macOS, an npm upgrade that replaces the binary restarts a loaded daemon (`launchctl kickstart -k`) without touching `~/.claude`.
- **What calls `claude -p`:** The `session-briefing` hook (30-minute project cooldown), session narratives and stories, daemon ratification, and dreams invoke `claude -p` under your own Claude account. `CSR_NO_AI_NARRATIVES=1` disables all of them; `CSR_NO_DREAMING=1` stops dreams only; `CSR_NO_RATIFICATION=1` stops ratification only. See [what calls `claude -p`](docs/README-archive.md#what-calls-claude--p-in-numbers).

</details>

| Platform | Support |
|---|---|
| macOS (Apple Silicon) | Prebuilt binary |
| Linux x86_64 / WSL | Prebuilt binary |
| Linux ARM64 | Prebuilt binary |
| macOS (Intel) | Not supported (no prebuilt binary; ONNX runtime has no x86_64-apple-darwin build) |

### The companion pane (optional)

Requires Claude Code 2.1.296 or later. Setup installs `csr-companion`, which picks the view automatically at session start and on `/csr`:

| Where you run `claude` | What you get | How it opens |
|---|---|---|
| Inside [herdr](https://herdr.dev) (`brew install herdr`) | Side pane with full cards (pictures in Ghostty, kitty, WezTerm, or Warp; text in Terminal.app) | Automatically at session start in a project folder; `/csr` reopens it |
| Plain terminal (no herdr) | In-window panel with a smaller card set | Automatically in a 144+ column window; type `/csr` in narrower windows |

Disable the plugin with `claude plugin disable csr-companion@claude-self-reflect`. See [Choose your view](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion-views), [companion cards](docs/README-archive.md#the-companion-pane-cards), and [install details](docs/README-archive.md#install-details).

### Uninstall

```bash
csr-engine uninstall --dry-run            # print the plan, change nothing (default without --yes)
csr-engine uninstall --yes                # remove CSR integrations; keep ~/.claude-self-reflect
csr-engine uninstall --yes --purge        # also delete data folder, except transcript mirror
csr-engine uninstall --yes --purge-mirror # delete data folder and transcript mirror too
```

Manual removal steps are in the [archive](docs/README-archive.md#uninstall).

---

## The paper

<a href="docs/plans/annaswamy-2026-similarity-drowns-intent.pdf">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/card-04-paper-dark.svg" />
  <img align="right" src="docs-site/public/images/card-04-paper-light.svg" alt="Three-Trace Sagas: intent, deliberation, artifact" width="420" />
</picture>
</a>

Two papers document CSR's retrieval design on its own development history:

- **Similarity Drowns Intent: Three-Trace Sagas and Reinstatement Recall for Provenance in Agentic Software Construction** (2026, v2): [PDF](docs/plans/annaswamy-2026-similarity-drowns-intent.pdf)
- **Evaluating a System That Records Its Own Sessions** (2026, 14 pages): [PDF](docs/plans/annaswamy-2026-evaluating-self-recording-agents.pdf)

One-shot similarity search returns echoes of a question above the decision that answers it. A seed-conditioned walk improved ground-truth session coverage by +53% over cosine kNN, and echo defenses removed 72% of scripted re-ask contamination. In a later pre-registered benchmark on 396 queries, hybrid dense and full-text search beat the walk on exact receipt lookup (recall@5 0.813 vs 0.581), while ratification weighting stayed near zero. Public receipts live in [`csr-engine/eval-kit/`](csr-engine/eval-kit/) and `docs/plans/`.

<br clear="both" />

---

## Help wanted

Engineering work items with targets live in the [archive](docs/README-archive.md#what-were-working-on). Open an [issue](https://github.com/ramakay/claude-self-reflect/issues), start a [discussion](https://github.com/ramakay/claude-self-reflect/discussions), or open a pull request for the research gaps below:

| Open question | Where it stands | What would settle it |
|---|---|---|
| Does it hold on someone else's history? | All results come from one corpus. | Rerun T3 and T4 kits in [`csr-engine/eval-kit/`](csr-engine/eval-kit/) on another corpus and publish queries, labels, and scores. |
| A public contamination fixture | E3 used one private-corpus dose; only `eval-kit/e3/spec.md` is public. | Build a rerunnable fixture with multiple doses, paraphrased re-asks, and controls. |
| Recovery after compaction, in real use | Deleted transcripts stay readable, but agents rarely call `csr_transcript`. | Run a controlled resume study with and without the recovery tool. |
| Paraphrased questions | Verbatim recall is high; paraphrase recall is weak. | Create natural paraphrase queries and a ranking change that passes a stated bar. |
| Staleness benchmark | T4 lacks a held-out tag where a change was later restored. | Add that case to T4 and rerun. |
| Lost and found, Same page | Both features are built without a labelled accuracy set. | Build a small hand-labelled set and score against it. |

<details>
<summary>Prompt to hand your coding agent (run in a throwaway environment)</summary>

```text
You are contributing an outside measurement to Self-Reflect
(https://github.com/ramakay/claude-self-reflect). Work only in a throwaway
environment: a Linux container, a VM, or a CI runner. Do not install it into
my everyday account; on macOS, setup also installs a launch agent.

1. Clone the repo. Read docs/plans/annaswamy-2026-evaluating-self-recording-agents.pdf,
   csr-engine/eval-kit/README.md and the "Help wanted" table in README.md.
   The item I want to work on: <ITEM FROM THE TABLE>.
2. Corpus. Either my own Claude Code history (copy ~/.claude/projects into the
   sandbox; never paste transcript text into any issue or PR), or public MIT-licensed
   Claude Code transcripts from Hugging Face:
     hf download armand0e/claude-fable-5-claude-code --repo-type dataset --local-dir "$SCRATCH/hf/fable"
     hf download crispwisp/wisp-claude-code-sessions --repo-type dataset --local-dir "$SCRATCH/hf/wisp"
   Put each session's .jsonl under "$SCRATCH/home/.claude/projects/<project-folder>/".
   Both public sets were used to fine-tune the shipped reranker (see
   csr-engine/assets/models/ettin-tuned-run2/NOTICE). Use them to try the harness
   and for measurements that do not score retrieval. Do not use them, or any set
   listed in that NOTICE, for a scored retrieval comparison: the reranker has seen them.
3. Use the scratch home for every command from here on, including step 5. The
   installer puts the binary in $HOME/.local/bin, so add it to PATH too:
     export HOME="$SCRATCH/home" PATH="$SCRATCH/home/.local/bin:$PATH"
     curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
     csr-engine setup --no-companion
     csr-engine status        # check the session and chunk counts match your corpus
4. Before you measure, write down the question, the metric, the control and the bar
   that would count as a pass. Commit that note first.
5. Run the measurement in the same shell (the eval-kit scripts, `csr-engine eval --full`,
   or `csr-engine bench`). Keep every command and its raw output.
6. Report: the corpus (name and counts), the pre-registered bar, the result, what
   failed, and the exact commands. A null or a loss is a useful result; say so plainly.
   Never invent a number. Open it as an issue, or as a pull request from a fork if you
   changed code or the kit.
```

</details>

Public datasets: [armand0e/claude-fable-5-claude-code](https://huggingface.co/datasets/armand0e/claude-fable-5-claude-code) and [crispwisp/wisp-claude-code-sessions](https://huggingface.co/datasets/crispwisp/wisp-claude-code-sessions) (both MIT, under 1,000 sessions each; wisp includes headless runs, so report human and headless counts separately). Because both trained the reranker, use your own history or a dataset outside [the reranker's NOTICE](csr-engine/assets/models/ettin-tuned-run2/NOTICE) for scored retrieval benchmarks.

---

[Documentation](https://ramakay.github.io/claude-self-reflect/) | [Changelog](CHANGELOG.md) | [README archive](docs/README-archive.md) | [npm](https://www.npmjs.com/package/claude-self-reflect) | [Issues](https://github.com/ramakay/claude-self-reflect/issues) | [MIT License](LICENSE)

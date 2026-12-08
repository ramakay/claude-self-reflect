# Self-Reflect

<div align="center">

<img src="docs-site/public/favicon.svg" alt="Self-Reflect" width="80" height="80" />

[![npm](https://badge.fury.io/js/claude-self-reflect.svg)](https://www.npmjs.com/package/claude-self-reflect) [![downloads](https://img.shields.io/npm/dm/claude-self-reflect.svg)](https://www.npmjs.com/package/claude-self-reflect) [![MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT) [![Release](https://img.shields.io/github/v/release/ramakay/claude-self-reflect?label=release)](https://github.com/ramakay/claude-self-reflect/releases/latest) [![Claude Code](https://img.shields.io/badge/Claude%20Code-6B4FBB)](https://github.com/anthropics/claude-code) [![MCP](https://img.shields.io/badge/MCP-FF6B6B)](https://modelcontextprotocol.io/) [![Rust](https://img.shields.io/badge/Rust-000000?logo=rust)](https://github.com/ramakay/claude-self-reflect/tree/main/csr-engine) [![Local First](https://img.shields.io/badge/Local-4A90E2)](https://github.com/ramakay/claude-self-reflect) [![stars](https://img.shields.io/github/stars/ramakay/claude-self-reflect.svg?style=social)](https://github.com/ramakay/claude-self-reflect/stargazers)

**Your coding agents can look up the work behind a decision.**

Claude Code, Codex and agy can search imported sessions with a local Rust engine and SQLite. Local search does not require an API key.

[Install](#install) | [What you get](#what-you-get) | [New in 10.1.5](#new-in-1015) | [The paper](#the-paper) | [Help wanted](#help-wanted) | [Docs](https://ramakay.github.io/claude-self-reflect/) | [Changelog](CHANGELOG.md) | [Archive](docs/README-archive.md)

> **v10.1.5:** Read the Bridge room feed, wake verified idle panes and omit images from new transcript mirror writes. See [CHANGELOG](CHANGELOG.md), [Docs changelog](https://ramakay.github.io/claude-self-reflect/docs/#/docs/changelog), and [Upgrading](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading).

</div>

---

## What you get

Your coding agents can inspect captured instructions, edits and errors when a summary leaves out a detail. Read the underlying turn to check what happened.

| Capability | What it does |
|---|---|
| **Search** | Your coding agents can search imported sessions through local full-text and vector indexes. The server lists 16 base MCP tools. Bridge adds five. The optional `csr_hook_prompt` tool is separate. |
| **Recap and receipts** | The opening recap is Claude Code only. It can include a stored next step without an inline citation. Your coding agents can request captured turns with `csr_transcript`. |
| **Companion pane** | Your coding agents can show their session and usage in [herdr](https://herdr.dev). Context percentage depends on the host. Live what-if dreams and the in-session companion panel are Claude Code only. |
| **Bridge** | Shares typed notes and managed worker runs between Claude Code, Codex, and `agy` sessions in one repo via local `bridge.db`. On by default; turn off anytime. |
| **Dreams** | Checks past conclusions against your git history and marks stale items with the commit that changed them. The git check runs locally. Episode-based nightly threads and live what-if dreams are Claude Code only. |

The pane's cards: Where the work stands, This session, Context, Agents, Bridge overview, Bridge, Monologue, Changes, What confused the agent (Same page? takes its place when the dreamer has a reading), Should be a skill / memory / tool, and CSR performance. The [Companion pane guide](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion) shows how to read them; the [archive](docs/README-archive.md#the-companion-pane-cards) describes each one.

> **[Explore the full documentation](https://ramakay.github.io/claude-self-reflect/docs/)**

---

## New in 10.1.5

- **Read the room.** Run `csr-engine companion bridge feed` for recent decisions, questions, replies and run changes. Add `--since`, `--limit` or `--json` to narrow or export the feed.
- **Wake a verified pane.** Your coding agents can request a wake for an addressed note. Claude Code, Codex CLI and agy can receive its pointer in a verified idle, unfocused herdr pane.
- **Keep images out of new mirror writes.** Recognized images become markers before secret scrubbing. Use `CSR_MIRROR_KEEP_IMAGES=1` to keep them. Older copies retain their images.
- **Keep recall responsive.** The daemon can warm the serving index during recent activity, and recall can use more selective keyword queries on large corpora. The recall ranker stays the same, with no claimed change in recall quality.

## New in 10.1.4

- **Held masthead session names and "Where the work stands" sheet:** Sessions without a manual rename get a 2 to 4 word display name from the existing dreamer look with no extra model call. After the first name, a new name replaces it only when more than half of the words change, two consecutive looks agree on it, and those looks and the shown name are at least 30 minutes apart. Tap the name or press `N` to open **Where the work stands** (Done, Now, Next, Blocked, session CSR cost and value in input-price tokens with unknown costs marked `unknown`, and share of Claude's week; `T` opens Team, `c` copies rows with their source).
- **API lanes and `companion api setup`:** Run headless Claude workers on Anthropic API credit (`billing = "api"`, `cap_usd`, `kind = "credit"` gate) with free first-prompt sizing (`csr-engine companion bridge run <api-lane> --brief FILE --dry`), Keychain and prepaid wallet setup (`csr-engine companion api setup`, plus `--console`), a unified `Claude models` capacity line, an API lanes block on the Usage card, and an API row on Home meters.
- **Per-vendor worker counts:** The larger masthead and both Bridge headers count live workers by vendor (`Claude 0 · Codex 1 · API 1 · agy 0`, or `API off` when unset). Active subagents count under their vendor, and interactive sessions count as peers.
- **Bridge lead elections.** A room can have an eligible lead or a vacancy. `csr-engine companion bridge lead elect --stats` inspects the rankings. Automatic handoff defaults off and can be enabled during setup. Headless lead seats are disabled in this release.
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

**Consent and setup.** Interactive installs can ask about activation. Automated setup can take defaults and repeat setup preserves earlier choices. Setup registers host tools and imports eligible history. The Bridge defaults on for disclosed vendors. Plain setup needs Claude Code today for a clean exit. Restart open coding agents to refresh their integrations.

**Pinning, upgrades, and offline files:** Pin a version with `curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh -s -- --version v10.1.5` or `CSR_VERSION=10.1.5`. Install offline from downloaded files with `CSR_TARBALL` and `CSR_CHECKSUMS`, or `CSR_RELEASE_BASE_URL` (the checksum is always verified). For the 10.1.4 to 10.1.5 upgrade, no manual corpus migration is required: install the new binary and rerun `claude-self-reflect setup` (npm) or answer yes to setup (curl). See [Upgrading](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading) and [archive](docs/README-archive.md#upgrading-within-10x).

<details>
<summary>npm install details and what calls claude -p</summary>

- If npm postinstall runs, it can download the engine. `CSR_AUTO_SETUP=1` requests setup. A macOS upgrade can restart an already-loaded daemon. Run `claude-self-reflect setup` if the install script was skipped or an older engine remains.
- **Model calls.** Your coding agents can use host credentials or separately configured API workers. Briefings, Batch and companion looks have separate controls. See the [caller and billing table](https://ramakay.github.io/claude-self-reflect/docs/#/docs/privacy) and the [archived caller notes](docs/README-archive.md#what-calls-claude--p-in-numbers).

</details>

| Platform | Support |
|---|---|
| macOS (Apple Silicon) | Prebuilt binary |
| Linux x86_64 / WSL | Prebuilt binary |
| Linux ARM64 | Prebuilt binary |
| macOS (Intel) | Not supported (no prebuilt binary; ONNX runtime has no x86_64-apple-darwin build) |

### The companion pane (optional)

The optional companion plugin provides the following views in Claude Code. Use `/csr` to request the panel.

| Where you run `claude` | What you get | How it opens |
|---|---|---|
| Inside [herdr](https://herdr.dev) (`brew install herdr`) | Side pane with picture or text cards, depending on terminal and settings | Project sessions can open the pane automatically. `/csr` requests it. |
| Plain terminal (no herdr) | In-session panel where supported | Use `/csr` to request the view. Automatic display depends on the host. |

Disable the plugin with `claude plugin disable csr-companion@claude-self-reflect`. See [Choose your view](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion-views), [companion cards](docs/README-archive.md#the-companion-pane-cards), and [install details](docs/README-archive.md#install-details).

### Uninstall

Preview the plan first. Purging data deletes saved reflections and the index. Purging the mirror can delete the last readable copy of a session.

```bash
csr-engine uninstall --dry-run               # keep history and settings
csr-engine uninstall --dry-run --purge       # delete the database and settings, keep the mirror
csr-engine uninstall --dry-run --purge-mirror # also delete mirrored transcripts
# After reviewing the preview, keep the same options and replace --dry-run with --yes.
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

In the July 2026 T3 clean rerun, hybrid dense and full-text search found the expected receipt in the top five on 81.3% of 396 queries. The walk reached 58.1%. On July 17, E3 measured a drop from 4.9 to 1.4 echoes among the first ten results, averaged over eight scripted queries. The July 18–20 ratification study measured rank correlations with labelled grades. See the [evaluation kits](csr-engine/eval-kit/) and the results in `docs/plans/`.

<br clear="both" />

---

## Help wanted

Engineering work items with targets live in the [archive](docs/README-archive.md#what-were-working-on). Open an [issue](https://github.com/ramakay/claude-self-reflect/issues), start a [discussion](https://github.com/ramakay/claude-self-reflect/discussions), or open a pull request for the research gaps below:

| Open question | Where it stands | What would settle it |
|---|---|---|
| Does it hold on someone else's history? | The paper studies one operator’s project history. Other fixtures use different corpora. | Rerun T3 and T4 kits in [`csr-engine/eval-kit/`](csr-engine/eval-kit/) on another corpus and publish queries, labels, and scores. |
| A public contamination fixture | The E3 generator, scorer, queries and specification are public. The original corpus is private. | Publish a rerunnable fixture with multiple doses and controls. |
| Recovery after compaction, in real use | Your coding agents can read captured, scrubbed text if the original is gone. | Compare accepted next actions with and without source read-back. |
| Paraphrased questions | On the December 2026 release evaluation, 9 of 100 reworded queries found the target in the top five on the sealed set. Exact wording found 48 of 50 on the development bank. | Test new rankings against held-out queries. |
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
   failed, and the exact commands. Report a tie or regression with the same metric and denominator as a gain.
   Never invent a number. Open it as an issue, or as a pull request from a fork if you
   changed code or the kit.
```

</details>

Public datasets: [armand0e/claude-fable-5-claude-code](https://huggingface.co/datasets/armand0e/claude-fable-5-claude-code) and [crispwisp/wisp-claude-code-sessions](https://huggingface.co/datasets/crispwisp/wisp-claude-code-sessions) (record the dataset revision and report the session counts you used). Because both trained the reranker, use your own history or a dataset outside [the reranker's NOTICE](csr-engine/assets/models/ettin-tuned-run2/NOTICE) for scored retrieval benchmarks.

---

[Documentation](https://ramakay.github.io/claude-self-reflect/) | [Changelog](CHANGELOG.md) | [README archive](docs/README-archive.md) | [npm](https://www.npmjs.com/package/claude-self-reflect) | [Issues](https://github.com/ramakay/claude-self-reflect/issues) | [MIT License](LICENSE)

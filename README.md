# Self-Reflect

<p><a href="https://ramakay.github.io/claude-self-reflect/"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/hero-dark.webp">
  <img src="docs-site/public/images/readme/hero-light.webp" alt="Agents, Prepared not Prompted. A network cable is out of its socket. An invented question about refunds still gets its answer, with the network off.">
</picture></a></p>

Claude Code, Codex and agy find what you decided, and why, in their own past sessions and in each other's.

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

[![npm version](https://img.shields.io/npm/v/claude-self-reflect?label=npm&color=fe6e3e&labelColor=262421)](https://www.npmjs.com/package/claude-self-reflect) [![npm downloads a month](https://img.shields.io/npm/dm/claude-self-reflect?label=downloads&color=fe6e3e&labelColor=262421)](https://www.npmjs.com/package/claude-self-reflect) [![Release](https://img.shields.io/github/v/release/ramakay/claude-self-reflect?label=release&color=fe6e3e&labelColor=262421)](https://github.com/ramakay/claude-self-reflect/releases/latest) [![Written in Rust](https://img.shields.io/badge/written_in-Rust-fe6e3e?logo=rust&logoColor=white&labelColor=262421)](https://github.com/ramakay/claude-self-reflect/tree/main/csr-engine) [![MCP server](https://img.shields.io/badge/MCP-server-fe6e3e?labelColor=262421)](https://modelcontextprotocol.io/) [![Local search](https://img.shields.io/badge/search-local-fe6e3e?labelColor=262421)](#local-recall) [![MIT](https://img.shields.io/badge/license-MIT-fe6e3e?labelColor=262421)](LICENSE) [![GitHub stars](https://img.shields.io/github/stars/ramakay/claude-self-reflect?style=flat&label=stars&color=fe6e3e&labelColor=262421)](https://github.com/ramakay/claude-self-reflect)

**[Watch the film](https://ramakay.github.io/claude-self-reflect/)** · [Three agents](#three-agents-one-memory) · [See it work](#see-it-work) · [Local recall](#local-recall) · [Install](#install) · [Benchmark](#benchmark) · [Companion](#companion) · [New in 10.1.7](#new-in-1017) · [Docs](https://ramakay.github.io/claude-self-reflect/docs/)

## Three agents, one memory

<p><a href="https://ramakay.github.io/claude-self-reflect/#agents"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/agents-dark.webp">
  <img src="docs-site/public/images/readme/agents-light.webp" alt="Claude Code, Codex and agy are each plugged into the same database, which carries the Rust logo. A rubber duck sits on top. Three agents, one memory: what one of them learned, the others can find. The memory stays on your machine.">
</picture></a></p>

A decision you made in Claude Code turns up when you ask Codex, and the other way round.

| | Claude Code | Codex | agy |
|---|:---:|:---:|:---:|
| Finds past sessions | on | on | on |
| Past work in your prompt | on | on | on |
| Recap at the start | on | on | on |
| Checks decisions with git | on | on | on |
| Notes between agents | with the Bridge | with the Bridge | with the Bridge |
| Help with a compaction | on | with the Bridge | not yet |

## Local recall

Import, index and search run on your machine, in one Rust binary with SQLite inside. No account, no Docker, no database server. The search models download once, 360 MB to 1.65 GB. After that, search works with the network off: [we tested it that way](https://ramakay.github.io/claude-self-reflect/docs/#/docs/privacy#how-we-tested-search-offline).

**What is not local:** your agent's own model reads what the search hands it. A few helpers, such as briefings and what-if questions, also ask a model, and some are on by default. [Every remote call, and how to turn it off](https://ramakay.github.io/claude-self-reflect/docs/#/docs/privacy).

## See it work

<p><picture>
  <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/loop-still-dark.webp">
  <source media="(prefers-reduced-motion: reduce)" srcset="docs-site/public/images/readme/loop-still-light.webp">
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/loop-dark.webp">
  <img src="docs-site/public/images/readme/loop-light.webp" alt="A 15-second loop with an invented example. In Claude Code someone asks why retries wait a random time. Self-Reflect finds the reason in a past Codex session: so the refunds never all come back at once. In the panel beside it, a click opens a dream, Ask sends its question to the agent, and the Bridge page shows three agents at work.">
</picture></p>

You ask in plain words. The answer can come from another agent's session. In the panel, a dream's question goes to your agent after five seconds or with one press, and the answer comes back.

## The tour

| On the site | In one line |
|---|---|
| [Pull the cable](https://ramakay.github.io/claude-self-reflect/#offline) | It still finds the answer. |
| [The right answer first](https://ramakay.github.io/claude-self-reflect/#research) | On 442 of 676 public questions. |
| [It keeps the conversation](https://ramakay.github.io/claude-self-reflect/#keep) | A stored copy still answers after Claude Code deletes its file. |
| [Auto compact](https://ramakay.github.io/claude-self-reflect/#compaction) | In Claude Code and Codex, it waits for a pause and asks first by default. |
| [Every message, searched](https://ramakay.github.io/claude-self-reflect/#search) | Your words, the agent's, its thinking, tool calls and output. |
| [Checked against your code](https://ramakay.github.io/claude-self-reflect/#check) | A result names the commit that changed the code since. |
| [One team](https://ramakay.github.io/claude-self-reflect/#team) | Sessions in one repository share a room, the Bridge. A load balancer picks the model for each job from the ones you list. |
| [What each agent gets](https://ramakay.github.io/claude-self-reflect/#agents) | A table for each. |
| [What can cost you](https://ramakay.github.io/claude-self-reflect/#cost) | Search calls no paid model. A few helpers do. |
| [What it needs](https://ramakay.github.io/claude-self-reflect/#footprint) | Memory and disk, measured. |

## Benchmark

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/score-dark.webp">
  <img src="docs-site/public/images/readme/score-light.webp" alt="Two boards of 676 pegs. Self-Reflect had the right answer first on 442 questions, Funes 1.14.0 on 295.">
</picture>

> **v10.1.7** · The benchmark was run on 10.1.6: 676 public questions, also used during development, with full ranking on Linux. Within eight results it is too close to call: 604 against 601. Without a supported GPU, and on Linux, quick ranking puts 421 first and finds 585, fewer than Funes. [Method and limits](https://ramakay.github.io/claude-self-reflect/docs/#/docs/recall-eval)

## Install

Use the command above, or `npm install -g claude-self-reflect` and `claude-self-reflect setup`. Then:

1. Choose in setup what to enable. If the installer skipped it, run the setup command it prints.
2. Restart your agent. In Codex, approve the hooks in `/hooks`.
3. Ask: "What did we decide last week, and why? Show me the original turn."

On Linux and WSL2, setup does not start the background service. Search works without it. To bring in new Codex and agy sessions and to check decisions with git, leave `csr-engine daemon` running.

| Platform | |
|---|---|
| macOS, Apple silicon | ready-made binary |
| Linux x86_64 and WSL2 | ready-made binary |
| Linux ARM64 | ready-made binary |
| macOS, Intel | not supported |

To remove it, look first with `csr-engine uninstall --dry-run`. Your history stays unless you ask to purge it.

[Downloads and platforms](https://ramakay.github.io/claude-self-reflect/docs/#/docs/installation) · [Upgrade](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading) · [Commands](https://ramakay.github.io/claude-self-reflect/docs/#/docs/cli) · [Off switches](https://ramakay.github.io/claude-self-reflect/docs/#/docs/configuration#switch-off-an-automatic-feature) · [What leaves your machine](https://ramakay.github.io/claude-self-reflect/docs/#/docs/privacy) · [Uninstall](https://ramakay.github.io/claude-self-reflect/docs/#/docs/installation#preview-removal)

## Companion

<p><a href="https://ramakay.github.io/claude-self-reflect/#companion"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/companion-dark.webp">
  <img src="docs-site/public/images/readme/companion-light.webp" alt="The Companion's Home page with invented data: the Bridge, the week of each plan, a waiting what-if question and the Duck.">
</picture></a></p>

A panel beside your agent, in [herdr](https://herdr.dev).

<p align="center"><img src="docs-site/public/images/readme/duck.webp" width="520" alt="An illustration: the Duck, a white clay duck with an orange bill, carries a blank note from a cloud to a small machine with a slot."></p>

| In the panel | What it does for you |
|---|---|
| **Threads** | Your session as a story. Quiet requests come back in Lost and found. |
| **Dreams** | While your agent works, a model asks one "What if" question about it. |
| **The Duck** | Takes the dream to Claude Code or Codex and brings back the answer. It counts how many were accepted. |
| **Same page?** | Names what your agent missed. |
| **Skills** | Finds what you keep asking for, with a draft to copy. |
| **Derived goals** | Say what the work is for. Your agents get it. |
| **Auto compact** | Waits for a pause, then asks. The old turns stay readable. |
| **Usage** | Which plan runs out first, this week and in the next 5 hours. |
| **API credit** | What is left and how long it lasts, once you set it up. |
| **Bridge** | The team, its lead and the load balancer. |

<details><summary>Every card, by name</summary>

Where the work stands, This session, Context, Agents, Dreams, Bridge overview, Bridge, Derived goals, Monologue, Changes, What confused the agent (or Same page?), Should be a skill / memory / tool, Lost and found, and CSR performance.

</details>

[Every page](https://ramakay.github.io/claude-self-reflect/#companion) · [The pane guide](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion)

## New in 10.1.7

- **Search from your shell.** `csr-engine recall "why do retries wait a random time?"` finds the message, and `csr-engine show <id>` opens the original. No agent needed.
- **A question can wake an idle agent.** With the Bridge on, a question or a task sent to an idle Claude Code or Codex session can start its turn, in any terminal. agy needs herdr. An agent you stopped yourself may stay idle until you type. At most six times an hour for each session, and it uses that agent's plan. `csr-engine companion bridge wake off` stops it.
- **A stopped import picks up where it left off,** and repairs what an earlier version cut short.
- **More kinds of secrets are removed,** also from text stored earlier in the main database.

[What's new](https://ramakay.github.io/claude-self-reflect/docs/#/docs/whats-new) · [Changelog](CHANGELOG.md)

## Papers and help wanted

- **Similarity Drowns Intent** (2026): [PDF](docs/plans/annaswamy-2026-similarity-drowns-intent.pdf). How to find why a change was made.
- **Evaluating a System That Records Its Own Sessions** (2026): [PDF](docs/plans/annaswamy-2026-evaluating-self-recording-agents.pdf)

The papers study one person's history. [Try it on yours](https://ramakay.github.io/claude-self-reflect/docs/#/docs/report-card#contribute-an-outside-measurement), or open an [issue](https://github.com/ramakay/claude-self-reflect/issues) or a [discussion](https://github.com/ramakay/claude-self-reflect/discussions).

---

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Issues](https://github.com/ramakay/claude-self-reflect/issues) · [README archive](docs/README-archive.md) · [MIT License](LICENSE)

<sub>Self-Reflect is written in Rust. The Rust logo belongs to the [Rust Foundation](https://rustfoundation.org/policy/rust-trademark-policy/), CC BY, and implies no endorsement. Agent names and logos belong to their owners.</sub>

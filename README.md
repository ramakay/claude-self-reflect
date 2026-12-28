# Self-Reflect

<p><a href="https://ramakay.github.io/claude-self-reflect/"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/hero-dark.webp">
  <img src="docs-site/public/images/readme/hero-light.webp" alt="Agents, Prepared not Prompted. A network cable is out of its socket. An invented question about refunds still gets its answer, with the network off.">
</picture></a></p>

Claude Code, Codex and agy find what you decided, and why, in their own past sessions.

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

[![npm](https://img.shields.io/npm/v/claude-self-reflect?label=npm&color=fe6e3e&labelColor=262421)](https://www.npmjs.com/package/claude-self-reflect) [![Release](https://img.shields.io/github/v/release/ramakay/claude-self-reflect?label=release&color=fe6e3e&labelColor=262421)](https://github.com/ramakay/claude-self-reflect/releases/latest) [![MIT](https://img.shields.io/badge/License-MIT-fe6e3e?labelColor=262421)](LICENSE)

**[Watch the film](https://ramakay.github.io/claude-self-reflect/)** · [Install](#install) · [Benchmark](#benchmark) · [Companion](#companion) · [New in 10.1.6](#new-in-1016) · [Docs](https://ramakay.github.io/claude-self-reflect/docs/)

## The tour

| On the site | In one line |
|---|---|
| [Pull the cable](https://ramakay.github.io/claude-self-reflect/#offline) | Import, index and search run on your machine, in one Rust binary. Models download once. |
| [The right answer first](https://ramakay.github.io/claude-self-reflect/#research) | On 442 of 676 public questions. |
| [It keeps the conversation](https://ramakay.github.io/claude-self-reflect/#keep) | A stored copy still answers after Claude Code deletes its file. |
| [Compact at a pause](https://ramakay.github.io/claude-self-reflect/#compaction) | In Claude Code and Codex, it waits for a pause and asks first by default. |
| [Every message, searched](https://ramakay.github.io/claude-self-reflect/#search) | Your words, the agent's, its thinking, tool calls and output. |
| [Checked against your code](https://ramakay.github.io/claude-self-reflect/#check) | A result names the commit that changed the code since. |
| [One team](https://ramakay.github.io/claude-self-reflect/#team) | Sessions in one repository share a room, the Bridge. |
| [What each agent gets](https://ramakay.github.io/claude-self-reflect/#agents) | A table for each. |
| [What can cost you](https://ramakay.github.io/claude-self-reflect/#cost) | Search calls no paid model. A few helpers do. |
| [What it needs](https://ramakay.github.io/claude-self-reflect/#footprint) | Memory and disk, measured. |

## Benchmark

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/score-dark.webp">
  <img src="docs-site/public/images/readme/score-light.webp" alt="Two boards of 676 pegs. Self-Reflect had the right answer first on 442 questions, Funes 1.14.0 on 295.">
</picture>

> **v10.1.6** · 676 public questions, also used during development, with full ranking on Linux. Within eight results it is too close to call: 604 against 601. Without a supported GPU, and on Linux, quick ranking puts 421 first and finds 585, fewer than Funes. [Method and limits](https://ramakay.github.io/claude-self-reflect/docs/#/docs/recall-eval)

## Install

Use the command above, or `npm install -g claude-self-reflect` and `claude-self-reflect setup`. Then:

1. Choose in setup what to enable. If the installer skipped it, run the setup command it prints.
2. Restart your agent. In Codex, approve the hooks in `/hooks`.
3. Ask: "What did we decide last week, and why? Show me the original turn."

Apple silicon Macs, Linux and WSL2. [Downloads and platforms](https://ramakay.github.io/claude-self-reflect/docs/#/docs/installation) · [Upgrade](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading) · [Commands](https://ramakay.github.io/claude-self-reflect/docs/#/docs/cli) · [Off switches](https://ramakay.github.io/claude-self-reflect/docs/#/docs/configuration#switch-off-an-automatic-feature) · [What leaves your machine](https://ramakay.github.io/claude-self-reflect/docs/#/docs/privacy) · [Uninstall](https://ramakay.github.io/claude-self-reflect/docs/#/docs/installation#preview-removal)

## Companion

<p><a href="https://ramakay.github.io/claude-self-reflect/#companion"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs-site/public/images/readme/companion-dark.webp">
  <img src="docs-site/public/images/readme/companion-light.webp" alt="The Companion's Home page with invented data: the Bridge, the week of each plan, a waiting what-if question and the Duck.">
</picture></a></p>

<details><summary>Every card</summary>

Where the work stands, This session, Context, Agents, Dreams, Bridge overview, Bridge, Derived goals, Monologue, Changes, What confused the agent (or Same page?), Should be a skill / memory / tool, Lost and found, and CSR performance. [The pane guide](https://ramakay.github.io/claude-self-reflect/docs/#/docs/companion)

</details>

## New in 10.1.6

Search that finds the message, a picture panel, and recap, recall and edit tracking for Codex and agy. [What's new](https://ramakay.github.io/claude-self-reflect/docs/#/docs/whats-new) · [Changelog](CHANGELOG.md)

---

[Papers and open measurements](https://ramakay.github.io/claude-self-reflect/docs/#/docs/report-card#contribute-an-outside-measurement) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Issues](https://github.com/ramakay/claude-self-reflect/issues) · [README archive](docs/README-archive.md) · [MIT License](LICENSE)

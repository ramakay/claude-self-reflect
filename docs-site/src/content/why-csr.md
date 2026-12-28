# Why Self-Reflect

Your coding agents can find what you decided, and why, in their own past sessions.

## How it fits together

![How Self-Reflect fits together: Claude Code, Codex and agy write transcripts, one binary imports and indexes them on your machine and answers the agents from one local store, with each agent's own model and a one-time model download across the network](images/diagrams/system.svg)

## Agents looking back at their own work

A new coding session starts cold. It does not know what you decided last week, why a function looks as it does, or which fix you dropped.

Self-Reflect lets your agent look back. It can answer:

- What did we decide, and what is still open?
- Why does this code exist?
- Did a later commit change the code behind that decision?

For example, [trace a refund limit to the original conversation](#/docs/search#follow-a-decision-back-to-the-original-turn).

## The right passage, then the original turn

A search looks at your words, the agent's words and thinking, its tool calls and their output, each on its own. A re-ranker picks 8 results. Each result shows the exchange around it. See [how search works](#/docs/search).

Claude Code deletes old transcript files, and a compaction replaces turns with a summary. Self-Reflect keeps a compressed copy with known kinds of secrets removed. Your agent can [read the turns back](#/docs/recovery).

## A check against your code

An old answer can be true and out of date. Self-Reflect compares recorded edits with git, without a model. When a commit changed the code, the result says so and names the commit. See [how an edit is checked](#/docs/architecture#check-a-recorded-edit-against-git).

## Offline, in one binary

Import, index and search run on your machine. After the search models are on disk, they need no network. Your coding agent still talks to its own model.

The models download once from Hugging Face. That is about 960 MB on a Mac with a supported GPU and about 360 MB on any other machine. It is up to 1.65 GB and 710 MB when many of your prompts are not in English. See [what the first run downloads](#/docs/installation#what-the-first-run-downloads).

`csr-engine` is one Rust binary. SQLite, the model runtime, the search server, the daemon and the hooks are inside it. You install no Python, no Docker and no database server.

Some features ask a model, and session briefings do so by default. Each has a switch. See [what leaves your machine](#/docs/privacy).

## One team

With the Bridge on, Claude Code, Codex and agy in one repository share a room. One agent leads. The lead is chosen mainly by quota and ability, and hands over when its quota runs low. See [the Bridge](#/docs/bridge).

Search, prompt recall, recaps and edit checks are on by default in Claude Code, Codex and agy. See [what works in each agent](#/docs/features#what-works-in-each-agent).

## Nothing changes until you run setup

A download changes no agent settings and indexes no sessions. `csr-engine setup` registers the agents and installs local hooks by default. A run without questions applies the defaults, which turn the Bridge on. An earlier "no" is kept. See [installation](#/docs/installation).

## Where to go next

- [Quick start](#/docs/quickstart) to get your first answer.
- [What we are working on](#/docs/report-card) for measured gaps.

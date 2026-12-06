---
title: Dreams
---

<img src="images/machine-dream.webp" alt="The machine drawing: the imager on the store wall, lit, with the door cut away." width="1200" height="720" />

## Check what still holds.

While you are away, the daemon checks old conclusions against git. When the code moves on, the old conclusion gets the commit that changed it. No model makes that check.

Two things share the word "dream". This page keeps them apart.

## 1. The daemon's git check (no model)

Dreaming runs in the background and is on by default. A dream checks old conclusions against your git history. When a conclusion no longer holds, search marks it with one of two labels and cites the commit:

- `[stale anchor]`
- `[evolved]`

The daemon dreams every 6 hours. `CSR_DREAM_INTERVAL_SECS` changes that. A compaction also starts one dream cycle (`CSR_NO_DREAM_ON_COMPACT=1` stops that one).

```bash
csr-engine dreams   # this week's dream for each project
csr-engine dream    # run one cycle now
```

Nothing starts these two commands in the background. `csr-engine dreams` (strategy dreams) calls `claude -p` when you run it.

Review the week's dreams in your browser at `http://127.0.0.1:7373/`, the dream journal. It listens on loopback only. `csr-engine dream --report` writes the journal's headline sentences with `claude -p`.

## 2. The companion's looks (a model)

Once the companion plugin is installed, Dreams in the companion is on by default. A look forks the session's model for one "what if...?" question, budgeted to about 1 token for every 10 Claude spends. For what starts a look, what the model sees and what it costs, see [How the companion thinks](#/docs/how-the-companion-thinks).

Turn the looks off with Dreams in `/config`.

## Dream threads (off by default)

With `CSR_DREAM_THREADS=1`, the daemon's dream cycle also runs a `claude -p` extraction, and the dreamer can ask what you might do differently and show the turns behind its question. These calls run on your Claude plan. The maintainer recorded 51 calls in total, estimated at $4.93 at API rates.

## Turn it off

| Variable | Effect |
|---|---|
| `CSR_NO_DREAMING=1` | No daemon dream cycle and no companion looks |
| Dreams row in `/config` | No companion looks; the daemon's git check keeps running |
| `CSR_NO_AI_NARRATIVES=1` | No model calls for dreams (dream threads, strategy dreams, backfill). The local git check and the companion's looks keep running |

`CSR_NO_DREAMING=1` stops the daemon's dream cycle and the companion's looks, even when Dreams is on in `/config`; the panes, `/csr dreams` and the status text then say dreams are stopped. The companion reads the variable from the environment Claude Code runs in, so it takes effect when Claude Code starts again. The daemon reads it from its launchd agent, and setup copies the `CSR_*` variables of the shell it runs in into that agent, so run setup again after you set it. See [How the companion thinks](#/docs/how-the-companion-thinks).

## Where it works

The git check runs in the background daemon, for every project Self-Reflect indexes. The companion's looks need Claude Code: the dreamer forks the Claude Code session.

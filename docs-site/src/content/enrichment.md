# Enrichment Pipeline

Three layers add summaries to imported sessions; search works without any of them.

## Overview

Transcripts mix your decisions with large tool output and system blocks. Enrichment pulls structure out into SQLite. It does not change the transcripts. The message search reads transcripts itself, so it does not need these layers.

## Layer 1: at import (free)

Records your requests, errors, tool use and file paths. It runs on your machine and calls no model.

## Layer 2: extraction (free)

Adds a search summary, edit patterns and error recovery. It runs on your machine at session end and during daemon catch-up. The daemon checks every 30 seconds.

## Layer 3: AI narrative (optional)

The Batch API narrator writes summaries. It runs only when `ANTHROPIC_API_KEY` is set for the daemon, or for an MCP server that runs without one. That key is billed. It uses `claude-haiku-4-5-20251001` unless `CSR_NARRATIVE_MODEL` is set.

Separate `claude -p` calls (session briefings, stories, ratification, dream threads) use your Claude Code login. They have their own switches, listed in [Privacy](#/docs/privacy).

### Run it

```bash
csr-engine daemon
```

Run `csr-engine daemon --no-ai` to keep the Batch narrator off even when the key is set.

### Which model the `claude -p` calls use

Briefings and session stories try these in order:

1. `CSR_NARRATIVE_MODEL`, if set
2. `haiku`
3. The CLI default

Ratification uses `CSR_RATIFICATION_MODEL` in step 1. Dream threads use `CSR_DREAM_THREAD_MODEL`, then the model of the `CSR_DREAM_EFFORT` tier (`sonnet-5` by default), then the CLI default.

### Watch and limit cost

```bash
csr-engine status            # "narratives" block: calls and tokens, today and total
csr-engine status --compact  # "AI 3c/12.4k tok today" or "AI off"
export CSR_NO_AI_NARRATIVES=1  # stop the claude -p calls
```

The session briefing is cached and is written again only when its content changes.

## Check status

```bash
csr-engine status
# enrichment.heuristic_completed, extracted_v3_completed, ai_narrative_completed
# narratives.calls_today, narratives.tokens_today, narratives.disabled
```

## Where to go next

- [See how search works](#/docs/search).
- [Check Privacy](#/docs/privacy) for every model caller, who pays and how to stop it.

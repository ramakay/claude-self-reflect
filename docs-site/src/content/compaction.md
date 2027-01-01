# Compaction, directed or not

After a compaction, your agent works from a summary. Self-Reflect keeps the turns that the summary replaced, and your agent can read them by number, also when it compacted by itself. Self-Reflect can also pick a quiet moment for the compaction. Ask is the default.

## What stays readable

A compaction swaps the turns in your agent's context for a summary. That is the same with and without Self-Reflect. The difference is what your agent can look up afterwards: `csr_transcript` reads the old turns by number. [Recover a turn](#/docs/recovery) shows the calls.

- **Claude Code:** the copy has known kinds of secrets removed. It stays after Claude Code deletes its own file.
- **Codex:** the copy is trimmed to text, tool calls and results.

## In Claude Code

| | The agent alone | With Self-Reflect |
|---|---|---|
| **Old turns** | In Claude Code's own file, which it [deletes after 30 days](https://code.claude.com/docs/en/claude-directory) by default | Readable by number, also after that file is deleted |
| **When** | Near its limit: [about 400,000 tokens](https://code.claude.com/docs/en/model-config#context-window-and-auto-compaction) on current models with a 1M window, or the size you set. Also [after about an hour idle](https://code.claude.com/docs/en/settings-reference#idlecompaction) | At the end of a turn, from about 181,000 tokens |
| **Who decides** | Claude Code | You. On Auto, Self-Reflect decides |
| **Work in progress** | It can come in the middle of a turn | It waits for background agents and commands. Past a forced line it stops waiting and names them for the summary. The line is 247,000 tokens while Claude Code's auto-compact is on. `autoCompactWindow` moves it, to 269,000 at most. The line is 305,000 while Claude Code's auto-compact is off |
| **A question to you** | Not documented | It waits for your answer. When you are away, only up to that limit |
| **Your draft** | Not documented | Typing cancels the offer or the countdown. It comes back after about 20,000 more tokens |
| **What the agent gets after** | [A summary, and most of its start content again](https://code.claude.com/docs/en/context-window#what-survives-compaction). The summary also names its transcript file | The same, plus the numbers of the replaced turns and the call that reads them, when the transcript is available |
| **Turn it off** | **Auto-compact** in `/config`, or `DISABLE_AUTO_COMPACT=1` | **Compact at the right moment** in `/config`: `off`. For the pointer, `CSR_NO_COMPACT_POINTER=1` |

The offer comes from the Companion plugin, which setup installs. When Self-Reflect starts the compaction, it also names your latest rules, running work and unpushed commits for the summary to keep. The main session can also get the pointer when you or Claude Code start compaction.

## In Codex

| | The agent alone | With Self-Reflect |
|---|---|---|
| **Old turns** | In Codex's own session file. How long it stays is not documented | Readable by number, from Self-Reflect's copy |
| **When** | At [a limit that depends on the model](https://learn.chatgpt.com/docs/config-file/config-reference), or the one you set in `model_auto_compact_token_limit` | Ask offers at the end of a turn. Auto uses Codex’s native post-turn threshold, 70% of the effective window by default |
| **Who decides** | Codex | You in Ask. Codex in Auto |
| **Work in progress** | [It can come in the middle of a turn](https://learn.chatgpt.com/docs/hooks) | Ask checks for agents, commands and queued messages. Auto follows Codex’s own turn boundary |
| **A question to you** | Not documented | In Ask, an open approval holds the offer. Auto follows Codex’s own setting |
| **Your draft** | Not documented | Ask waits for your press. Auto has no Self-Reflect countdown |
| **What the agent gets after** | [A summary](https://learn.chatgpt.com/docs/developer-commands) | A summary and, when available, a short note about your requests, rules, paused work and open steps |
| **Turn it off** | No off switch is documented. `model_auto_compact_token_limit` moves the limit | Run `csr-engine companion bridge codex-compact set off` before exporting `CSR_NO_CODEX_COMPACT=1`. See [what stays active](#/docs/compaction#ask-auto-or-off) |

- Ask needs the full Stop hook that comes with the [Bridge](#/docs/bridge). The separate `stop-what-if` hook cannot offer a compact. Approve changed hooks in Codex with `/hooks`.
- Either the local SessionStart hook or the Bridge SessionStart hook can restore a note after manual or automatic compaction. The note can arrive before the next model request, even in Off.
- Both features run in the main interactive Codex terminal thread. Installed hooks keep working after you turn the Bridge off. Open the Companion to see offers. Native Auto needs neither the pane nor the hooks.
- Ask and manual requests need Codex’s shared server. A manual request also needs an idle thread and saved session data. See [Troubleshooting](#/docs/troubleshooting#why-can-self-reflect-not-compact-a-codex-session).

## In agy

agy [compacts by itself near the context limit](https://antigravity.google/docs/commands/compact) and has its own `/compact`. Compaction help in agy: Not yet. Self-Reflect has no offer and no note for agy. With the Bridge on, your agent can still [read back the old turns](#/docs/recovery).

## Ask, Auto or Off

| Choice | What it does | Pick it when |
|---|---|---|
| **Ask** (default) | Self-Reflect waits for you to press **Compact now** | You want to say yes each time |
| **Auto** | Claude Code compacts at a quiet moment, with a 20-second countdown at the keyboard. Codex uses its own post-turn compaction | You leave long runs alone |
| **Off** | Never offers | You want the agent's own compaction only. The old turns stay available. The pointer and note still work |

- Choose on the Companion's **Context** page, under More. Claude Code and Codex each have their own choice.
- For Claude Code, `/config` has the same choice. Ask is called `suggest` there.
- For Codex, `csr-engine companion bridge codex-compact set auto|ask|off` does the same. `same` follows Claude Code's choice.
- `1` means Compact now. `0` means no.
- For Claude Code, "at the keyboard" means that you typed a prompt in the last 10 minutes. After that, or past 305,000 tokens, Auto compacts without a countdown.
- In Claude Code, Self-Reflect cannot compact inside a running turn. When Auto is on and a running turn passes the forced line, one line tells you the size and that Self-Reflect will compact when the turn ends. If that turn ends on a question to you while you are at the keyboard, Self-Reflect waits for your answer, up to 305,000 tokens. A turn that you interrupt does not compact.
- A queued prompt can start the next turn before a forced compaction runs. The compaction then stays owed. It runs at the next turn end with no countdown. At the keyboard, a question to you still waits for your answer. Choosing `off`, or typing a draft while no turn runs, drops it.

Codex follows Claude Code’s choice until you choose separately. Ask is the default when neither has a choice. On Codex 0.156.0 or later, Auto keeps your existing percentage. If you have none, Self-Reflect sets 70% of the effective window (180,880 tokens for a 258,400-token window). It does this when you choose Auto or run setup with Auto selected or inherited.

To stop offers, run `csr-engine companion bridge codex-compact set off`. Ask and Off remove only the unchanged Auto line Self-Reflect added. A custom threshold stays active. New threads load the change. Existing threads may keep their earlier setting.

To stop Self-Reflect’s compaction hooks and notes too, export `CSR_NO_CODEX_COMPACT=1` after running the command. The variable blocks setting changes and leaves Codex’s configuration alone. If you already set it, unset it before running the command. You can still request a manual compact for a thread with saved session data.

In one earlier test run a first answer stalled, before any compaction. The cause is unknown. It did not happen again in 314 later trials.

## Limits

- **It changes the moment, not the quality.** We looked at one person's 303 compactions in Claude Code, from October 5 to November 5, 2026. Claude Code's own came in the middle of a turn in 103 of 124 cases, and Self-Reflect's in 0 of 178. We found no gain in the work that followed. A separate test compacted 16 pairs at the same point. The difference was 0.39 points, with a range from 2.92 lower to 3.95 higher, so it shows no gain.
- **The agent's own compaction can still come first.** Self-Reflect acts only between turns, so one long turn can reach the agent's limit. The same can happen on a model with a 200,000-token window. Leave the agent's own auto-compact on for these cases.
- **Not every session gets an offer.** Self-Reflect stays quiet when a compaction would take more than about 15 turns to pay back.
- **Reading back after a deletion** is tested for Claude Code, and not yet for Codex.

## Where to go next

- [Recover a turn](#/docs/recovery) after a compaction.
- [See the keys and pages of the Companion](#/docs/companion).
- [Every off switch](#/docs/configuration).

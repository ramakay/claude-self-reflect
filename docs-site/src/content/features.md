# Features

Each feature in one line, with the page that explains it. Agents and researchers: read [FEATURES.md](https://github.com/ramakay/claude-self-reflect/blob/main/FEATURES.md) for how each one works and its limits.

## The six main features

- **It works offline, in one Rust binary.** [Search needs no network](#/docs/privacy) after the models are on disk.
- **The right answer comes first.** See [the benchmark and its limits](#/docs/recall-eval).
- **It keeps the original conversation.** A compressed zstd copy lets your agent [read a turn back](#/docs/recovery) after a compaction or a deleted file.
- **It searches every message on its own.** Your words, the agent's words and thinking, tool calls and tool output each get [their own search](#/docs/search).
- **It checks the decision against your code.** CodeWitness [compares a recorded edit with git](#/docs/architecture#check-a-recorded-edit-against-git).
- **Claude Code, Codex and agy work as one team.** [One room, one lead](#/docs/bridge).

## Search

- [Ask from your shell](#/docs/search) with `csr-engine recall`. No agent needed.
- [Paste an error](#/docs/search). The passage that holds it leads the page.
- [A question stays in your project](#/docs/search) unless you ask for all.
- [Send three rewordings and five exact names](#/docs/mcp-tools) with one question.
- [Find the sessions that edited a file](#/docs/mcp-tools).
- [Search inside a time window](#/docs/mcp-tools).
- [Ask why a piece of code exists](#/docs/mcp-tools).
- [Ask "have we done this before?"](#/docs/mcp-tools) in one call.
- [See a timeline, or your recent work](#/docs/mcp-tools).

## Keep

- [Read a session in nine views](#/docs/mcp-tools): requests, files, errors, tools and more.
- [Known kinds of secrets are removed](#/docs/privacy) before anything is stored.
- [Text you mark `<private>`](#/docs/privacy) stays out.
- [Pictures become a short marker](#/docs/configuration), so copies stay small.
- [A subagent's work is filed](#/docs/architecture) under its parent session.
- [Your saved plans are searchable](#/docs/architecture).
- [So are prompts you typed while the agent was busy](#/docs/architecture).
- [Loaded skill text and old search pages](#/docs/architecture) stay out of the index.

## Check

- [The result names the commit](#/docs/btw-these-too) that removed a function.
- [The git check runs every six hours](#/docs/configuration) in the daemon. Claude Code also starts a check at compaction.
- [A map of the definitions in your repositories](#/docs/architecture), in five languages.
- [Ask what calls a function](#/docs/mcp-tools), and what it calls.
- [Settle an open item by hand](#/docs/mcp-tools).
- [Finished tasks suggest which open items are closed](#/docs/configuration).
- [Results that are Self-Reflect's own text](#/docs/btw-these-too) carry a label.
- [A local journal](#/docs/privacy) shows code before and after.

## Every session

- [A recap opens the session](#/docs/hooks), put together from stored evidence.
- [Past work arrives with your prompt](#/docs/hooks) when it fits. Weak matches are left out.
- [After compaction, Claude Code can get a pointer](#/docs/compaction) to the replaced turns.
- ["Remember this" saves a note](#/docs/mcp-tools).
- [The Companion sits beside your agent](#/docs/companion): a picture panel with six tabs.
- [The Companion can offer to compact](#/docs/compaction) in Claude Code and the Codex terminal.
- [Codex can get a short note after compaction](#/docs/compaction) with your requests, rules and open steps.
- ["Same page?"](#/docs/companion-views) shows what your agent may have missed. It is a model's reading, so check the turn it points to.
- [Lessons](#/docs/cli) collects corrections you made in more than one session: `csr-engine lessons --project my-app`.
- ["What if" questions about your work](#/docs/how-the-companion-thinks) run while you work. Decline Dreams at setup or set `CSR_NO_DREAMING=1` to turn them off in all three agents. Dream cards show how many new and cached tokens the look used when counts are available.
- [Your agent checks each new question](#/docs/companion#dreams-that-go-to-your-agent) and answers with a verdict. A countdown lets you stop it.
- [One key adds your shorthand to CLAUDE.md](#/docs/companion).
- [Threads that went quiet come back](#/docs/companion) in Lost and found.
- [Commits that touched files from your past work](#/docs/companion) show in Changes.

## Team

- [One room per repository](#/docs/bridge), worktrees included.
- [The lead is chosen mainly by quota and ability](#/docs/bridge).
- [When its quota runs low, the lead hands over](#/docs/bridge).
- [Send a note to one agent](#/docs/bridge).
- [A question or a task can wake an idle agent](#/docs/bridge), at most six times an hour. `csr-engine companion bridge wake off` turns it off.
- [Copy an invitation](#/docs/bridge#invite-a-teammate) for another agent from the Bridge page.
- [A side window can join and never take the lead](#/docs/bridge).
- [Worker runs stop at the limit you set](#/docs/bridge).
- [Give the repository shared goals](#/docs/companion).

## Run it

- [One command sets it up](#/docs/installation).
- [Setup works with Codex alone](#/docs/installation).
- [Codex and agy get recall without the Bridge](#/docs/installation).
- [See the week's meters](#/docs/companion) for Claude, Codex and agy.
- [A forecast says which plan runs out first](#/docs/companion#the-pages), this week and in the next 5 hours.
- [Turn on nightly backups](#/docs/configuration). The daemon checks each one before it replaces the last.
- [Uninstall shows its plan](#/docs/installation) before it removes anything.
- [Status fits on one line, or in your menu bar](#/docs/cli).

## What works in each agent

| Feature | Claude Code | Codex | agy |
|---|---|---|---|
| Search past sessions | Yes | Yes | Yes |
| Read back a turn | Yes | Yes | Yes |
| Recall on each prompt, opening recap, git check on edits | Default | Default | Default |
| After compaction | A pointer to the replaced turns | A short note | No |
| Offer to compact at a quiet moment | Yes | With the Bridge hooks | No |
| Bridge room | Yes | Yes | Yes |
| Companion pane | Yes | Yes | Yes |
| Dreams that go to the agent | With the Bridge on | With the Bridge on | No |
| Setup with only this agent | Yes | Yes | Yes |
| What-if questions | Default | Default | Default |

- Local memory works without the Bridge. Turn Codex and agy memory off with `csr-engine setup --host-memory off`. Review Codex hooks in `/hooks` and start a new agy session after setup.
- agy search covers a project that already has history, or a session that joined the Bridge.

## In Claude Code

Run `csr-engine setup` once. You need no other agent. The automatic parts are then on by default. Setup asks about the Bridge, and the default is yes.

- **Finds past sessions.** Ask in your own words, in this project or in all of them. The agent can read back the original words of a turn.
- **Past work in your prompt,** when it fits. `CSR_NO_PROMPT_RECALL=1` turns it off, in Codex and agy too.
- **Recap at session start.** It says where the last session stopped.
- **Checks decisions with git.** A past decision gets a mark when a commit changed its code.
- **Help with a compaction.** In Ask, the Companion waits for your approval. After compaction, Claude Code can get a pointer to the replaced turns. [Compare it with Claude Code's own compaction](#/docs/compaction#in-claude-code), or choose Auto or Off.
- **The weekly limit of each model** is an extra meter on macOS. It is off until you type yes when setup asks.

What uses your Claude account:

| What | When | Off switch |
|---|---|---|
| Session briefings and stories | On by default | `CSR_NO_AI_NARRATIVES=1` |
| Checks on what you accepted | On by default, at most four calls an hour | `CSR_NO_RATIFICATION=1` |
| What-if questions and the "Same page?" card | On by default, with your session's model | Decline Dreams at setup, set `CSR_NO_DREAMING=1`, or use Dreams in `/config` |
| A what-if question that goes to the agent | On with the Bridge (including terminal sessions without a pane) | `csr-engine setup --dreams-to-agent off`, or `CSR_DUCK_AUTO_REVIEW=0` |
| Facts added to "You should know" | When that part of Claude Code runs | `CSR_NO_YSK_BRIEF=1` |
| Notes that reach it over the Bridge | On with the Bridge | `csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1` for this process |
| Goals for the lead and the window last used | On with the Bridge | `CSR_GOAL_DELIVERY=0` |

## In Codex

Run `csr-engine setup` once. Claude Code is not needed. Setup asks about the Bridge, and the default is yes. Then type `/hooks` in Codex once to approve the hooks.

- **Finds past sessions** after setup, and reads back the original words of a turn.
- **Prompt recall, the opening recap and the git check:** on by default, without the Bridge. Approve the hooks with `/hooks`. The local hook records confirmed `apply_patch` edits in the Git worktree. It skips shell writes. `CSR_NO_HOST_MEMORY=1` stops recall, recaps and local edit tracking.
- **Compaction in the terminal.** Ask needs the full Bridge Stop hook and the shared server. The hook keeps working after you turn the Bridge off. Auto uses Codex’s own post-turn setting. Either local or Bridge SessionStart can restore a short note. [Compare it with Codex's own compaction](#/docs/compaction#in-codex).
- **What-if questions:** on by default, on your ChatGPT plan. The reader uses scrubbed session text and waits if quota is low or unavailable. Decline Dreams at setup, turn off on Dreams or use `csr-engine setup --what-if codex off`.
- **The panel** can open in herdr through either local or Bridge SessionStart.

What uses your Codex account:

| What | When | Off switch |
|---|---|---|
| What-if questions | On, your ChatGPT plan | `csr-engine setup --what-if codex off` |
| Compact offers | Ask by default | Run `csr-engine companion bridge codex-compact set off` first. It removes only Self-Reflect’s unchanged Auto line for new threads |
| Note after compaction | Local or Bridge SessionStart | Then export `CSR_NO_CODEX_COMPACT=1`. This leaves native settings intact |
| A what-if question that goes to the agent | On with the Bridge (including terminal sessions without a pane) | `csr-engine setup --dreams-to-agent off`, or `CSR_DUCK_AUTO_REVIEW=0` |
| Notes that reach it over the Bridge | On with the Bridge | `csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1` for this process |
| Goals for the lead and the window last used | On with the Bridge | `CSR_GOAL_DELIVERY=0` |

## In agy

Run `csr-engine setup`, then start a new agy session. Search and local memory work without the Bridge.

- **Finds past sessions** by default, and reads back the original words of a turn. An agy session is searchable when its project already has history or the session joined the room.
- **Prompt recall, the opening recap and the git check:** on by default, without the Bridge. Start a new agy session. The local hook records confirmed `edit_file` and `write_file` edits in the Git worktree. It skips shell writes. The Bridge can report recognized shell writes to active peers. `CSR_NO_HOST_MEMORY=1` stops recall, recaps and local edit tracking.
- **Help with a compaction:** not yet. There is no offer and no note in agy.
- **What-if questions:** on by default, on your Google plan. The reader uses scrubbed session text and waits if quota is low or unavailable. Decline Dreams at setup, turn off on Dreams or use `csr-engine setup --what-if agy off`.
- **The panel** can open in herdr through either local or Bridge SessionStart.

What uses your agy account:

| What | When | Off switch |
|---|---|---|
| What-if questions | On, your Google plan | `csr-engine setup --what-if agy off` |
| Notes that reach it over the Bridge | On with the Bridge | `csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1` for this process |
| Goals for the lead and the window last used | On with the Bridge | `CSR_GOAL_DELIVERY=0` |
| The usage meter. It asks agy for your usage, not a model | About every five minutes, once you have used agy 1.5.22 or later | `CSR_NO_AGY=1` |
| The Neon reader | Off until you run `csr-engine companion reader neon` | `csr-engine companion reader host`, or `CSR_NO_NEON=1` |

Typing helps route goals to the last-used window. It does not move the lead; the seat is checked every 60 seconds. A note or a goal is read by the agent that receives it, on that agent's account. Set a variable [where the program that reads it starts](#/docs/configuration#set-a-variable-on-the-right-process).

## Where to go next

- [Quick start](#/docs/quickstart) to get your first answer.
- [Installation](#/docs/installation) to choose what to turn on.

# Companion

The Companion is the side panel where you see what your agent is doing and what Self-Reflect found in its past work.

## What it is

The Companion sits beside your agent and shows your session, your room and your usage. It has three forms:

- **The picture panel.** The default in [herdr](https://herdr.dev), beside Claude Code, Codex or agy. It needs a terminal that shows pictures, and a GPU.
- **The classic cards.** The pane as it was in 10.1.5. You get it when the picture panel cannot run, or when you ask for it.
- **The `/csr` panel.** A smaller panel inside Claude Code, for a plain terminal.

![The Home page of the picture panel with invented data: the Bridge with Claude Code as lead, Codex and agy; the week of four plans, where Codex runs out on Monday; a waiting what-if question with four answers; and the Duck with its Auto switch](images/pane/panel-home.webp)

This page is the reference for the pane in herdr. To pick a form, read [Which view to use](#/docs/companion-views).

## Open it

1. Run `csr-engine setup`. It installs the Claude Code plugin. To install only the plugin, run `csr-engine companion plugin install`.
2. Restart Claude Code, or run `/reload-plugins`.
3. In a project you have worked in, type `/csr`.

In herdr, the Claude Code plugin can open the pane when you start a session in a repository. In Codex and agy, either local or [Bridge](#/docs/bridge) SessionStart can open it in an indexed folder or a subfolder.

## Find your way

- **The bar at the foot** has six tabs: Home, Changes, Threads, Dreams, Usage and Bridge. A dot on a tab means that something there waits for you. The session title appears on every page. The copy icon copies its title, ID and room address when available. Home keeps the waiting dream and answers above goals.
- **The line at the top** shows the session's name, how full its context is, what waits for you and who is in the room.
- **The moon or sun** switches between light and dark. The panel starts light each time.
- **The menu** at the top right opens More, which lists every other page by name.
- **The arrow** at the top left, or `Esc`, goes back to the page you came from.

Click a card to open it. Scroll with the wheel or the keys.

## The pages

### Home

Home shows what needs you first. A line on top says when the background service is not running.

| Card | What it tells you |
|---|---|
| **Bridge** | Who works in the room, and the question that waits for you |
| **Usage** | Which plan runs out first, and which model gets the next calls once you list your models |
| **Dreams** | The newest "what if" question, with four answers |
| **Duck** | Whether the newest dream goes to your agent by itself, and what the agent said of the last ones |
| **Derived goals** | The goals of this repository. Accept one with its circle. A new session with no goals shows **Last time here** in this place |
| **Context** | How full the session is |
| **Same page?** | A model's reading of the asks your agent missed |
| **Skills** | Something you keep asking for that could be a skill, a rule or a tool |

### Changes

Commits that changed files from your past work, with what stood there before (**Was**) and the commit.

### Threads

The session as a story, newest first. Each row starts with one word, such as asked, tinkered, landed, delegated, worried, made room or wondered. The notes of the room stand between them.

![The Threads page with invented data: planned, landed, worried and wondered, each with a sign and its time](images/pane/panel-threads.webp)

### Dreams

One "what if" question at a time, with what it rests on. Answer it with **Helpful**, **Considered**, **Not relevant** or **Ask**. For a few seconds, **Undo** or `u` takes an answer back. [How the Companion thinks](#/docs/how-the-companion-thinks) says where the questions come from.

![The Dreams page with invented data: the question What if a sixth retry reaches the provider, four answers, the reason under it, and the last 30 days in this project: Agent accepted 6 of 14 (43%)](images/pane/panel-dreams.webp)

### Usage

- **The first sentence** says which plan runs out first at this pace, and when. A plan that lasts until its reset is fine.
- **Model for calls** shows the next seven days. One bar is the model for architect calls, one is the model for worker calls. The words beside it say whether the load balancer is on. Press it to open the Bridge.
- **One lane for each plan:** Claude, Codex, Gemini and Antigravity. The thin bar is quota you can use. The hatched part is the time without quota. The ring is the reset. The legend under the plot names every mark.
- **Models set up** lists each model, its plan, and whether it works now, later or not. "Asks you first" means it starts only after your approval.
- **Below it:** the 5-hour windows, API credit if you use it, the context, and what Self-Reflect used in this session.

A reading older than an hour keeps its number and shows its age. It gets no forecast and no advice. A plan that was never read says **No reading yet**.

![The Usage page with invented data: at this pace Claude's 5-hour limit runs out 12:19 pm and Codex Mon 8:40 am; the model for calls; a week lane each for Claude, Codex, Gemini and Antigravity; the next 5 hours; and the API credit, $32.30 left of $50](images/pane/panel-usage.webp)

### Bridge

- **The team.** The lead stands on top. Each session, worker and subagent hangs under the one that started it, with its task, its state and its last note. Click one for details. **Org** and **Graph** are two ways to draw it.
- **What waits.** A question for you, or an offer to hand the lead over, stands above the team.
- **Load balancer.** The model for architect calls, the model for worker calls, and why. **Use** prepares the next ready task for the verified lead to submit.
- **Room activity.** The notes, in the groups **For you**, **Now** and **Earlier**.
- **Copy invite** copies the steps for another agent to join. [Invite a teammate](#/docs/bridge#invite-a-teammate) has the rest.

If the Bridge is off, the page says so and has the button to turn it on.

### Skills

Something you keep asking for may belong in a skill, a memory, a hook, a rule or a tool. Skills shows it with the turns it comes from, and writes a draft. You copy the draft and save it yourself. It is a model's reading and comes with the what-if questions.

### More

Agents, Where the work stands, Derived goals, Duck, Same page?, Skills, Context, Quota figure, Summary, Commit log, what Self-Reflect told your agent, Lost and found, and what Self-Reflect used.

**Quota figure** shows each limit and the tokens of each turn. **Summary** shows what the last compaction kept. **Lost and found** lists requests that went quiet, in this session and earlier ones.

## Keys

| Key | Action |
|---|---|
| `l` / `t` / `d` / `v` / `g` | Changes / Threads / Dreams / Usage / Bridge. The same key goes back |
| `?` | More |
| `a` / `i` / `s` | Agents / Quota figure / Summary |
| `G` | Derived goals |
| `N` | Where the work stands |
| `T` | The team, on the Bridge page |
| `Esc` | Close what lies on top, then go back a page |
| `j` / `k`, arrows, space | Scroll |
| `Tab` / `Shift+Tab` | Move from button to button. `Enter` or space presses it |
| `b` | Light or dark |
| `r` | Read everything again |
| `q` | Close the pane |

On some pages a key has a meaning of its own:

| Where | Key | Action |
|---|---|---|
| Home and Dreams | `1` `2` `3` `4` | Answer the dream: Helpful, Considered, Not relevant, Ask |
| Home | `y` | Open Dreams |
| Dreams | left / right / `u` | The dream before or after / undo your last answer |
| Bridge | `Tab`, `Enter`, left / right | Walk the team, open a session, fold or unfold what is under it |
| Bridge | `1` to `9` | Open a note |
| Bridge | `h` / `w` | Accept a hand-off offer / turn the Bridge on |
| An open note | `c` / `s` / `x` | Copy it / put a draft in the agent's prompt / hide it |
| A compact offer or countdown | `1` / `0` | Compact now / cancel. This comes before the answers to a dream |

`s` never presses Enter for you.

## Compact at the right moment

The Companion can offer to compact between turns in Claude Code and Codex. Codex needs the full Bridge Stop hook and the shared server. The card stands over the page. Press `1` for **Compact now** or `0` for no.

By default it asks. Choose **Ask**, **Auto** or **Off** on the **Context** page, under More. Codex Auto uses its own post-turn compaction at 70% of the effective window, or the percentage you set. New threads load it. Codex follows Claude Code until you choose separately.

[Compaction](#/docs/compaction) compares it with the agent's own compaction, for Claude Code and for Codex.

## Dreams that go to your agent

With the panel open, a new dream goes to your agent by itself five seconds after it appears. In a terminal outside herdr or without the panel, Claude Code and Codex receive it with your next message. The first time, a notice explains the choice. Turning it off takes back waiting dreams. The open Dreams card and Duck card count down; **Cancel** stops it. It is on by default and needs the Bridge. Claude Code in the VS Code chat and in the desktop app gets dreams only while a Companion panel is open. Codex in an IDE or desktop app has no automatic delivery.

- Nothing is typed over your words. With your cursor or a draft in the agent's prompt, the dream goes with your next message, and Cancel works until then.
- It waits while the agent works, asks you something or compacts.
- It never sends one dream twice. It sends at most one between two of your prompts, and ten a day in a project.
- The agent checks the dream, changes nothing and answers with a verdict and one sentence why.

Turn it off with the **Auto** switch on the Duck card, with `csr-engine setup --dreams-to-agent off`, or with `CSR_DUCK_AUTO_REVIEW=0`. Each one is for the whole computer. **Ask** on a dream still sends it by hand.

The **Dreams** page counts, for this project and 30 days, how many dreams were sent and what your agent said of them. Your own answers stand apart. The **Duck** page shows what the dreamer changed about its own questions, each with **Undo**.

![The Duck page with invented data: how a dream reaches your agent, and the dreams of this session](images/pane/panel-duck.webp)

## Goals

**Derived goals** says what the work in this repository is for. Press `G`, then accept, correct or reject a goal, declare one, or make one from a note or a dream. The command line does the same: `csr-engine companion goals list`.

With the Bridge on, up to four goals reach two windows by themselves: the lead, and the window last used. They get them with a prompt, and once more when the list changes. An idle one in herdr gets a pointer. Typing helps route the notes and does not move the lead. The lead seat is checked every 60 seconds. A goal you did not accept is marked as not confirmed. Other sessions and workers get only the goals you accepted and shared. `CSR_GOAL_DELIVERY=0` stops the delivery to your windows.

## Read where the work stands

Press `N`. The sheet shows four rows. **Done** is the newest claim about finished work, marked `(not checked)` when nothing backs it. **Now** is the live work. **Next** is the next task, or `Unknown.` **Blocked** lists questions that wait for you.

Below them, a chart shows what Self-Reflect cost and saved in this session, in input-price tokens. A cost that was not measured reads `unknown`, never `0`. Estimates carry a `*`.

## Other things it does

- **Terms coach.** When you keep explaining a short word of yours, a note above your prompt offers it. Press `1`, **Add to CLAUDE.md**. Self-Reflect writes one line under `## Terms` in your global `CLAUDE.md`, only on that press. `Dismiss` drops it.
- **Changed-file notes.** After your agent reads a changed file, a note can say **You should know**. After other file tools it says **Heads up**. Claude Code only.
- **Watch You should know.** Off by default. Turn it on in `/config`.
- **Push guard.** Off until a `csr-guard.json` file exists in the project's `.claude` folder or your home folder. It blocks `--no-verify` and pushes to protected branches. It is a guard rail, not a security boundary.

## When the picture panel cannot run

The pane checks before it draws. You get the classic cards when:

- your terminal shows no pictures. Ghostty, kitty and WezTerm do, and herdr does unless its server was started from Terminal.app
- there is no GPU. A software renderer does not count
- the first page did not come within 10 seconds, or three pictures in a row failed later

Then the pane tries the picture panel again after 1, 5 and 30 minutes, and every hour after that, once nobody has touched it for 30 seconds. The reason is one line in `~/.claude-self-reflect/csr-companion/pane-errors.log`.

Set `CSR_COMPANION_RENDERER=classic` to keep the classic cards. Set it where herdr's panes start, for example in `~/.zshrc`, and start a new herdr session.

## The classic cards

![The classic cards with invented data: a what-if question, Same page, a memory proposal, Lost and found, where the work stands, the Bridge with Claude Code as lead, and the week for Claude, Codex and Gemini](images/pane/home.webp)

The classic cards hold the same facts on one Home page, with three pages behind them: **Monologue** (`t`), **Changes** (`l`) and **Bridge** (`g`). The footer shows the keys that fit. A hidden key still works.

| Where | Keys |
|---|---|
| Home | `v` Usage, `g` Bridge, `t` Monologue, `l` or `m` Changes, `d` Dreams, `a` Agents, `s` Summary, `N` Where the work stands, `T` Team sheet, `G` Derived goals, `o` the first note card, `1` to `9` open an item or answer a question, `e` and `n` folded cards, `w` turn the Bridge on, `h` accept a hand-off, `i` Quota figure, `b` theme, `q` close, `z` zoom in a narrow phone layout |
| Usage | `v` back, `i` figure facts |
| Bridge | `g` back, `s` draft a reply, `x` dismiss, `u` mute a peer, `1` to `9` open an item, `j` and `k` scroll |
| A popup | `Esc` or `q` close, `c` copy, `s` put the text in the agent's prompt, `x` hide, `Tab`, `n`, `p` and arrows for the next or previous item, `r` resume on **What CSR told Claude**, `m` make a Bridge item a goal |
| A Codex compact | `1` compact now, `0` cancel, `A` change the choice, `C` request compaction when idle |

## Rest and wake

A pane with nothing to do rests after 5 minutes. It drops its pictures, fonts and database. A key, a click, a resize, new work or a message from Claude Code wakes it. Set `CSR_PANE_IDLE_MINS` to change the time. `CSR_PANE_NO_SLEEP=1` turns rest off.

## What it costs

The new picture panel takes about 50 to 60 MiB of memory most of the time, and jumps for a moment when it draws. In a 30-minute Mac Studio test with 186 clicks and scrolls while the session was writing, it peaked at 964 MiB, was over 150 MiB for 6.6% of the time, and stayed over it for at most 1.3 seconds in a row. When nobody touched it, it peaked at 828 MiB, or 832 MiB while its session was writing, and was over 150 MiB for less than 0.1% of the time. Asleep it took at most 2.6 MiB. Set `CSR_COMPANION_RENDERER=classic` to switch to the classic cards.

The picture pane releases graphics memory after drawing. It sends only screen areas that changed, and reads its sources together twice a minute at rest. A completed turn, wake or opened tab updates at once.

The pane itself makes no model calls. The what-if looks do, on your agent's account, and a dream that goes to your agent is a request on that agent's account. [How the companion thinks](#/docs/how-the-companion-thinks) gives the budget and the off switches.

## Turn it off

- **Close it for now:** press `q`. It can open again at the next session start.
- **Keep the pane as it was in 10.1.5:** set `CSR_COMPANION_RENDERER=classic`.
- **Stop panes that open by themselves in Codex and agy:** set `CSR_NO_PANE=1`.
- **Stop dreams that go to your agent:** `csr-engine setup --dreams-to-agent off`.
- **Stop the what-if looks:** turn **Dreams** off in `/config`, or set `CSR_NO_DREAMING=1`. In Codex or agy use Dreams or `csr-engine setup --what-if codex off` or `csr-engine setup --what-if agy off`.
- **Turn off the Claude Code plugin:** `claude plugin disable csr-companion@claude-self-reflect`. This also removes `/csr`. Later runs of `csr-engine setup` keep it off.
- **Never install it:** `csr-engine setup --no-companion`.

Search, hooks, MCP tools and the daemon keep working without the Companion.

## Where to go next

- [Pick the view for your terminal](#/docs/companion-views)
- [Diagnose missing readings](#/docs/troubleshooting)

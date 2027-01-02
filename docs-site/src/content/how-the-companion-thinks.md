# How the companion thinks

Now and then the Companion asks a model one "what if...?" about your work. This page says when, what the model sees, who pays and how to stop it.

## Which looks use a model, and who pays

| Work | Model | Account that pays | Default |
|---|---|---|---|
| A live look in Claude Code | A fork of your Claude session | Your Claude account | On unless you declined Dreams at setup or turned off **Dreams** |
| A live look in Codex | Codex | Your ChatGPT plan | On unless you declined Dreams at setup or turned it off for Codex |
| A live look in agy | agy | Your Google plan | On unless you declined Dreams at setup or turned it off for agy |
| The Neon reader | Google Gemini through agy | Your agy account | Off |
| The daemon's check of past decisions against git | None | Nobody | On |
| Nightly episode threads | `claude -p` | Your Claude account | Off (`CSR_DREAM_THREADS=1`) |

Session briefings and stories also use a model. [Privacy](#/docs/privacy) lists every remote call.

## The Neon reader

`csr-engine companion reader neon` turns it on. It sends scrubbed Claude Code, Codex and agy session text to Google through agy. `csr-engine companion reader host` returns to the session’s own reader.

By default the Neon model also writes the question. Other subscription readers can take over only after you run `csr-engine companion reader allow`.

It starts only when agy is signed in and online.

Codex and agy use their own plans by default. Their completed-turn hooks can start a look even with the Companion closed. They read scrubbed session text, wait for a reply and check for new work. A reader pauses when quota is low or unavailable. Each session can produce up to five questions and ten looks in two hours, after at least six counted model responses.

## What starts a look

In Claude Code, a look follows the steps of your main session, not its subagents. It counts them only while Dreams is on and a person is at the session.

- **First look:** after 6 steps of a new chapter. A chapter starts with the session, and again after a compaction or after 2 hours.
- **Later looks:** spread over the dreams left, using the usual length of your chapters (120 steps until Self-Reflect knows it). Never closer than 6 steps.
- **A finished background agent:** can start a look at the next step, or after 20 quiet seconds.
- **With the Neon reader:** a new prompt can also start a look, at most every 15 minutes.

A chapter holds 5 dreams. A dream you take up in the same chapter gives its place back.

No look starts when:

- nobody is at the session, or a note is already on screen
- another copy of the plugin already dreams in the session
- the chapter has used its dreams
- you typed past recent dreams (it skips 1, 2, then 4 looks, never more)
- the budget says no
- there is nothing new since the last look. The first look of a chapter is exempt

## What the model sees

A live look is a side request on your session. The model sees your conversation, plus a short brief that Self-Reflect builds on your machine. It is given no tools, and your agent keeps working.

| The brief holds | Limit |
|---|---|
| Files handled lately | 8 files |
| Code that changed after a past session worked on it | 5 lines |
| Rules you set for these files | 3 lines |
| Things you built in other sessions that came up now | 3 things |
| Corrections you typed in this repository lately | 3 lines |
| Lines you typed earlier that sound like ideas, such as "what if" | 4 lines |
| Dreams already offered, with your answers | 8 dreams |
| Background agents and their reports | 700 characters a report |

With the Bridge on, it also holds what the other agents do now. With **Watch You should know** on, it holds the newest of those notes. Self-Reflect also sends your last 3 prompts and past dreams, so it does not repeat them.

To choose the lines that are close to your work, Self-Reflect runs its local embedding model. It keeps at most 4: up to 3 from the last 30 days first, then older ones. The dream log keeps the brief with each dream.

## What is checked before you see it

1. The reply must be a question of 240 characters or fewer. "No dream" is a valid answer, and it is the default.
2. A repeat of an earlier dream is dropped.
3. A reversal of something your last 3 prompts decided is dropped.
4. A dream that rests only on lines older than 30 days is dropped.
5. A cited session or commit that cannot be found is marked `unchecked`. The dream still shows. Only the first 5 commit citations are checked.

When a shared goal has no check receipt, the question asks which check would settle it. The same look also returns notes on where the agent misread you. Those are the model's reading, not checked quotes.

## What reaches your agent

A dream shows above your prompt in Claude Code, and on Home and the Dreams page of the pane (`d`). A note you ignore for 2 prompts goes away.

**By itself, with the Bridge on.** An open pane counts five seconds. In Claude Code and Codex terminals without an open pane, the dream goes with your next message. Outside herdr, the program cannot type into your window. This is on by default. **Cancel** stops it, and so does any answer of yours. The agent checks the dream, changes nothing and answers with one of four verdicts: accepted, already done, not relevant or needs evidence. A dream older than an hour is not sent. The other limits and the off switches are in [the Companion](#/docs/companion#dreams-that-go-to-your-agent).

**By hand:**

- Above the prompt, press `1` (**Learn more**), then `2` (**Ask the agent**). The text goes into your prompt box if the box is empty. You press Enter.
- In the pane, press **Ask** under the dream. In herdr, the text goes into the agent's prompt if that is empty, and you press Enter. Otherwise it goes with your next message, and **Cancel** works until then.
- Beside Codex, **Ask** needs Codex in the Bridge room.

## What it learns from the answers

The dreamer reads which of its questions missed in the last 30 days, and why. After eight answers with a reason it may try one change: a topic to skip or to prefer. Every second look then uses the change, until 20 dreams on each side have an answer. It is kept only if clearly more were accepted. A project with few dreams starts no trial.

The **Duck** page lists each change with an **Undo** button. We do not know yet whether this makes the dreams better.

A question asked once in a session comes back only when it cites a session or commit that it did not cite before.

## What it costs

A look uses your tokens. For Claude Code, and Codex when token counts are available, Self-Reflect checks before each look that its spend stays within 1 token for every 10 your session spent. It guesses the price from the last look or the last step. A look can cost more than the guess. Then the next one waits until your own work catches up. A failed request is charged at the guess.

agy does not provide those session token counts.

When a look's token counts are available, its dream card shows a line such as "This look: 4.1k new, 38k from cache". New tokens include input, cache writes and output. The line covers the look that found the question.

A dream that goes to your agent costs about three extra requests in that session. Each one reads the conversation again from the cache, and the agent may read files to check the dream. That is not part of the budget above.

**What Self-Reflect used**, in the Companion, shows the spend by role and by vendor.

## Turn it off

- **Decline Dreams at setup** to stop night passes and live looks in Claude Code, Codex and agy. On upgrade, night passes stay off and later per-agent choices are respected. Answer yes to Dreams in a later interactive setup to restore the switches setup turned off.
- **Dreams** in `/config` (`csr-companion` / Dreams): stops new looks in Claude Code at once. A look already running can still finish.
- **Codex and agy:** turn off on Dreams, or run `csr-engine setup --what-if codex off` or `csr-engine setup --what-if agy off`.
- **`CSR_NO_DREAMING=1`**: set it before you start Claude Code. It stops the looks and wins over the setting. To stop the daemon's cycle on macOS too, run `csr-engine setup` with the variable set.
- **`CSR_NO_NEON=1`**: turns the Neon reader off.
- **`CSR_NO_YSK_BRIEF=1`**: see below.

- **`csr-engine setup --dreams-to-agent off`** or **`CSR_DUCK_AUTO_REVIEW=0`**: dreams still appear, and none goes to your agent by itself.

`CSR_NO_AI_NARRATIVES=1` does not stop the looks. It stops briefings and stories.

## You should know, and other plugins

You should know is a part of Claude Code that also forks your session. Self-Reflect adds facts to its request: changed code, your rules and corrections, and lines you typed earlier. `CSR_NO_YSK_BRIEF=1` stops this. Turning Dreams off does not.

## Where to go next

- [See every remote call](#/docs/privacy)
- [Use the Companion](#/docs/companion)

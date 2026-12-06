---
title: The Companion pane
---

<img src="images/machine-pane.webp" alt="The machine drawing: the console screen, lit." width="1200" height="720" />

## See where the work stands.

In herdr, a pane opens beside your session. In any terminal, type `/csr` in Claude Code. It shows context, active agents, weekly limits, and what Self-Reflect told Claude.

![The whole pane in herdr, top to bottom: the dreamer, Same page?, a proposal, Lost and found, where the work stands, usage pace and the context gauge](images/pane-full-10.webp)

What you see, top to bottom:

- **The masthead:** the session's name, its context use, and who else is in the room.
- **The cards:** the dreamer's last look, asks Claude may have missed, proposals, and threads left open.
- **Where the work stands:** what got done, what runs now, what is next, and what blocks it.
- **Usage and context:** each vendor's weekly limit with a forecast to its reset, and what fills the context window.

Claude Code is the pane's host. In herdr, Codex and agy sessions get a pane too. See [Choose your view](#/docs/companion-views) for setup, and [How the companion thinks](#/docs/how-the-companion-thinks) for how the dreamer runs.

## Masthead

Every page in the pane starts with a two-row header. A short pane (under 1,000 layout points tall) draws a one-line header with the session name and context percent.

### Row 1: session name and context

- **Session work names.** Sessions without an explicit `/rename`, a user-set Claude registry name, a Codex `thread_name`, or an `agy` title get a short display name (2 to 4 words, sanitized, at most 48 characters) from the dreamer's existing look. This uses no extra model call. Explicit renames and titles always win.
- **Held names.** The first dreamer name shows after one look. After that, a new name replaces the shown one only when it changes more than half of the words, two consecutive looks agree on it, and those two looks are at least 30 minutes apart and at least 30 minutes after the shown name. A denied look keeps the last name.
- **Address.** When the work name differs from the session's address (for example `csr-engine-50`), the address sits after it in quiet text when it fits. Display names never replace real addresses in `SendMessage` or `csr-engine companion bridge team`.
- **Context readout.** The right side shows `ctx N%`, or `ctx --` when no reading exists. It turns amber at `CC_CTX_AMBER_TOKENS` (default 100,000) and red at `CC_CTX_RED_TOKENS` (default 400,000).

### Row 2: workers by vendor, peers, and asks

Row 2 shows when the Bridge is on or while any worker runs.

```text
lead astra-01a2 · Claude 0 · Codex 1 · API 1 · agy 0 · 2 peers · 1 ask
```

- When another session leads the room, the row starts with `lead <name> ·` and the lead's vendor mark.
- Vendor counts include workers only. A Claude session with no Claude worker reads `Claude 0`.
- Subagents count under their own vendor only while they work.
- Interactive sessions in the room count as peers.
- API workers count from the API lanes' live files on this Mac. With no API source set up, the row shows `API off`.
- Asks waiting for you appear at the end in the accent color.

### Header taps and shortcuts

| Input | Opens |
|---|---|
| Tap row 1 (session name) or press `N` | **Where the work stands** |
| Tap row 2 (team row) or press `T` | **Team sheet** |

## Where the work stands

Press `N` or tap the masthead name to open **Where the work stands**. Inside the sheet, press `T` to switch to the Team sheet, `c` to copy every row with its source, or `N`, `Esc`, or `q` to close it.

The top line shows the work name, the session address when it differs, and `named <day> <time>` if no answered look named the session in the last 24 hours.

### Status rows

| Row | What it shows | Source |
|---|---|---|
| **Done** | Newest session story claim (`(not checked)` when ungrounded), else commit count since the last compaction or 12 hours ago, else `Unknown.` | Session story, else `git log` in the session folder |
| **Now** | Live Bridge worker runs and running API workers, else the session turn state (`Claude works on your prompt.` or `Claude waits for your prompt.`) | Bridge runs and API-lane live files, else session turn state |
| **Next** | The Bridge's next task, else the dreamer's next step from a should-be item, else `Unknown.` | Bridge next task, else dreamer's last look |
| **Blocked** | Asks waiting for you, or `Nothing blocks the work.` | Bridge asks waiting for you |

### Cost and value this session

Under the four status rows, a waterfall chart shows Self-Reflect's cost and value for the session in one unit: **input-price tokens** (fresh input 1×, cached input 0.1×, output 5×).

| Row | How it is read |
|---|---|
| **Saved by compaction** | Estimate from the cache payback model |
| **− Compaction cost** | Estimate from the cache payback model |
| **= Net from compaction** | Compaction savings minus compaction cost |
| **− Claude looks** | Measured from `dreams.jsonl` for this session |
| **− Context injected at start** | Marked `unknown` (not counted in this unit) |
| **− Story, briefings, memory** | Marked `unknown` (`narrative_usage` has no session column) |
| **= Net, known costs only** | Compaction net minus known costs |

Unmeasured costs draw hatched and read `unknown`, never `0`. If Neon read looks for this session, those tokens appear outside the sum in Gemini tokens. When the session used recalls, the sheet adds `What the recalls replaced: unknown.`.

Below the waterfall, **Self-Reflect this session** shows rings for compactions, estimated tokens saved (`*`), recalls used, and the estimated share of Claude's weekly limit (`*`). The sheet ends with one footnote: `* Estimate. c copies each row with its source.`

## Usage card

Press `v` to open the Usage page. From top to bottom, the card draws:

1. **Headline and Claude models.** A work-routing direction line built from the Bridge's 75% and 90% weekly headroom thresholds (for example, directing bulk work to `agy` while keeping Claude and Codex for lead and review). When any Claude source is read, one line shows all three places Claude models can be billed: `Claude models: plan 16% · agy 82% · API $200`. When the Claude plan is under its floor, the direction line names `agy` Opus (for lead or interactive work) or an API lane (for headless workers) before other vendors.
2. **API lanes block.** Sits on top of the vendor columns:
   - Shows credit left of the recorded credit and its source (`Console balance` when connected and fresh, `by cost API` with an Anthropic admin key, or `by ledger`).
   - Draws a bar with spent credit and hatched running-worker caps.
   - Lists `spent $X · N running, up to $Y` (plus promo and org details when Console balance is active), then `Today $X · 7 days $Y · runs out in N d*`.
   - Shows `API lanes off` when no API source is set up.
   - Tap the block to view API detail: monthly spend, tier cap, auto-reload, and account rate limits recorded by `csr-engine companion api setup`.
3. **Vendor columns.** Draws every quota window as a column grouped by vendor: Claude 5 Hour, Weekly, and per-model weekly shares (when enabled), Codex Weekly, and each `agy` group's 5 Hour and Weekly windows. Each column with pace data carries a pace mark (`▸ = % used at reset, at this pace.*`) and a `runs out <Day>` or `runs out today` chip when projected to hit 100% before reset. Installed vendors without a current reading show `unknown`, never `0`.
4. **Context.** Shows tokens used of the window, the hatched auto-compact buffer (when `autoCompactWindow` is set), a segment bar, and prompt cache state.
5. **Self-Reflect this session.** Shows rings for compactions, estimated tokens saved, recalls used, and the share of Claude's week. Tap to open **What Self-Reflect used**.
6. **Needs you.** At the foot of the card, up to 3 items in urgency order, each paired with the action that clears it.
7. **Footnote.** `* Estimate. Tap a figure for its source.`

### Needs you and silent faults

Every minute, the pane checks local daemon logs and usage feeds (with no model calls or network requests) and puts silent faults at the top of **Needs you**:

| Condition | Threshold | Action shown |
|---|---|---|
| Repeated daemon `WARN` or `ERROR` lines in `daemon.err.log` or `daemon.log` (such as Bridge disk I/O errors) | 5 or more matching lines in 30 minutes | `Run: csr-engine status --deep` |
| Claude 7-day feed stale or 7-day row missing | Over 30 minutes old | `Reopen the pane.` |
| Codex weekly reading stale | Over 2 hours old | `Reopen the pane.` |
| `agy` usage stale or missing groups | Over 2 hours old | `Reopen the pane.` |

After silent faults, **Needs you** shows up to the 3-item cap in this order:

1. API credit is used up or runs out in 3 days or less (`Add credit in the Claude Console. Then run: csr-engine companion api setup --credit <USD>`).
2. API lanes have no key (`Run: csr-engine companion api setup`).
3. Console balance needs attention, such as an expired session (`Run: csr-engine companion api setup --console`).
4. Anthropic rejected the admin key.
5. The CSR daemon is down.

## Home meters and Bridge headers

- **API row on Home.** When an API source is set up and the Home card has room (at least 25 pt spare, or 28 pt on the compact card), the Home weekly meters add a fourth row (`API · $<left> left · $<today> today`) with a spent-share bar. On short or full panes this row drops so other cards stay visible, while the Usage card keeps the full API block.
- **Bridge headers.** Both the Home Bridge card and the Bridge page (`g`) headers count workers by vendor (`Claude 0 · Codex 1 · API 1 · agy 0`, omitting `API` when unconfigured). Each header then shows asks (`· N for Claude` on Home; `· N waiting for you` on the Bridge page).
- **Bridge page.** Groups load-balancer, route, hand-off, week-left, run, and unattached context-window lines into one compact routing card. Subagents draw as branch rows under their parent and fold out 2 minutes after finishing. Runs whose process died clear `working` and show `lost · last seen <age> ago`, or `<state> · ended <age> ago` when an ended run still holds an open turn.

## Pages behind the cards

See what Claude did, exactly what Self-Reflect told it, and what it suggests you keep.

- **Monologue** (`t`): the session thinking out loud, one row per event. *Left open* marks a thread that never finished; it comes back in Lost and found. *Delegated* and *heard back* pair up: work Claude sent to a worker, and the answer coming home.
- **What CSR told Claude**: every block Self-Reflect put in front of Claude this run, and its size. Claude reads it as history, not as tasks. `r` resumes from it, `c` copies it. It opens from the "CSR handed over" row.
- **Should be a skill, memory or tool** (`o`): something you keep asking for, and where it belongs. The evidence is your own words. `s` sends it to Claude, `x` hides it.

![The Monologue page](images/pane-monologue-10.webp)

![What CSR told Claude](images/pane-told-claude-10.webp)

![A proposal to save a memory, with the evidence and the send, copy and hide keys](images/pane-proposal-10.webp)

## Keys

| Key | Action |
|---|---|
| `N` | Open or close **Where the work stands** |
| `T` | Open the **Team sheet** (and switch to it from **Where the work stands**) |
| `c` | Copy the open sheet or popup |
| `g` | Open or close the **Bridge** page |
| `v` | Open or close the **Usage** page |
| `i` | Toggle figure facts on the Usage page |
| `o` | Open the first observation or proposal card |
| `t` | Open or close **Monologue** |
| `l` | Open or close **Changes** (when commits exist) |
| `e` / `n` | Expand folded cards / step to the next folded card |
| `b` | Switch light or dark theme |
| `q` / `Esc` | Close the open sheet or pane |

## Reference

- **Name size.** The session name draws at 22.5 pt in full rows, 17 pt on small rows, and 12.5 pt in a short pane's one-line header.

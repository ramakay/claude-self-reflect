# Choose a companion view and read the room

Open the view your host supports, identify who holds the work and check the readings available for that session.

**Works in** Claude Code, Codex CLI and agy in herdr. The in-session panel is Claude Code only.

## Choose a view

| Where you run your coding agent | What you get | How it opens |
|---|---|---|
| A terminal, inside [herdr](https://herdr.dev) | The **herdr pane** beside your coding agent, labelled `CSR`, with the card keys (`i` figure, `b` theme, `q` close) | It can open when an interactive session starts in an indexed project. In Claude Code, `/csr` opens it again. |
| Inside herdr, in macOS Terminal.app | The herdr pane, with the cards drawn as text, not pictures | Same as above |
| A plain terminal, no herdr | In-session panel in Claude Code where supported | Type `/csr` to request the view. |

Use herdr if you want the companion on screen all the time, with the full cards. Use the in-Claude panel if you do not want another tool: it needs nothing beyond setup.

### Requirements

- For the Claude Code panel, install the companion through `csr-engine setup` or `csr-engine companion plugin install`.
- For a split, install herdr on your `PATH` or provide its location with `HERDR_BIN_PATH`.
- Picture cards require compatible terminal graphics. Text mode can be selected explicitly.

## Open the panel in Claude Code

1. Run setup. It installs the plugin after its other steps succeed, under the same consent:
   ```bash
   csr-engine setup
   ```
   Check the setup report for the installed companion version and scope.
2. Restart Claude Code, or run `/reload-plugins` in a session that is already open.
3. Open Claude Code in a project you have worked in.
4. Type `/csr` and press Enter.

**What to check:** type `/csr` to request the panel. Automatic placement depends on the host, project and available space.

## Open a pane in herdr

1. Install herdr:
   ```bash
   brew install herdr
   ```
2. Run setup, if you have not:
   ```bash
   csr-engine setup
   ```
3. Start herdr in your project folder:
   ```bash
   cd /path/to/your/project
   herdr
   ```
4. In the herdr pane, start Claude Code, Codex or agy. For example, to start Claude Code:
   ```bash
   claude
   ```

**What to check:** look for the `CSR` pane beside the session. In Claude Code, you can also request it with `/csr`.

`/csr` in herdr closes any older `CSR` pane in the same tab and opens a fresh one, so the pane always follows the session you typed it in. Its answer reads `CSR pane opened beside this one`.

## Check the active view

- Type `/csr`. The answer says `CSR pane opened beside this one` in herdr, and `CSR pane opened` for the in-Claude panel.
- `HERDR_PANE_ID` indicates a herdr session. If the split fails, the Claude Code plugin can fall back to the in-session panel.
- Check that the plugin is installed and on:
  ```bash
  claude plugin list
  ```
  Look for `csr-companion@claude-self-reflect`.
- The herdr pane is a process of its own. `ps -ax | grep "csr-engine companion pane"` lists it while it runs.

## Switch views

You do not run setup again to switch. The plugin decides at each session start and each `/csr`.

**From the in-Claude panel to herdr:**

1. `brew install herdr`
2. Quit Claude Code.
3. Run `herdr` in your project folder, then `claude` inside it.

**From herdr to the in-Claude panel:**

1. Quit Claude Code in herdr. Press `q` in the `CSR` pane to close it.
2. Start `claude` in a plain terminal window.
3. Type `/csr`.

If the plugin cannot open a herdr split (herdr is not on your `PATH`, or a herdr command fails), it opens the in-Claude panel instead.

## Choose picture or text cards

This applies to the herdr pane only. The in-Claude panel is drawn by Claude Code and has no pictures.

- Kitty graphics depend on terminal detection and the pixel override. Terminal.app defaults to text.
- herdr started from Terminal.app gets text cards, because Terminal.app does not draw kitty graphics. The pane knows the app herdr's server was started from, even when you attach from another terminal.
- `CSR_COMPANION_PIXELS=0` asks for text cards anywhere. `CSR_COMPANION_PIXELS=1` forces pictures on, for example for a herdr server started in Terminal.app that you attach to from Ghostty.

The pane reads the variable, not Claude Code. Set it where herdr's panes start, for example in `~/.zshrc`, then start a new herdr session.

## Identify your session

Pane height determines whether the header fits a second row. Team details depend on the room and available space.

### Row 1: session name and context

- **Name size.** The session name draws at 22.5 pt in full rows, 17 pt on small rows, and 12.5 pt in a short pane's one-line header.
- **Session work names.** Sessions without an explicit `/rename`, a user-set Claude registry name, a Codex `thread_name`, or an `agy` title get a short display name (2 to 4 words, sanitized, at most 48 characters) from the dreamer's existing look. This uses no extra model call. Explicit renames and titles always win.
- **Held names.** The first dreamer name shows after one look. After that, a new name replaces the shown one only when it changes more than half of the words, two consecutive looks agree on it, and those two looks are at least 30 minutes apart and at least 30 minutes after the shown name. A denied look keeps the last name.
- **Address.** When the work name differs from the session's address (for example `csr-engine-50`), the address sits after it in quiet text when it fits. Display names never replace real addresses in `SendMessage` or `csr-engine companion bridge team`.
- **Context readout.** Claude Code supplies native fields. Codex CLI can report 75% or higher with a room peer. agy has no native percentage producer. An unavailable reading can display `ctx --`.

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

## Check where the work stands

Press `N` or tap the masthead name to open **Where the work stands**. Inside the sheet, press `T` to switch to the Team sheet, `c` to copy every row with its source, or `N`, `Esc`, or `q` to close it.

The top line shows the work name, the session address when it differs, and `named <day> <time>` if no answered look named the session in the last 24 hours.

### Status rows

| Row | What it shows | Source |
|---|---|---|
| **Done** | Newest session story claim (`(not checked)` when ungrounded), else commit count since the last compaction or 12 hours ago, else `Unknown.` | Session story, else `git log` in the session folder |
| **Now** | Live Bridge and API worker runs, or the current vendor’s session state | Bridge runs, API lane files and session state |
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

## Read usage and quota

Press `v` for Usage. The list below describes the Claude Code layout. Codex and agy use vendor-specific meters and available receipts.

1. **Headline and Claude models.** A work-routing direction line built from the Bridge's 75% and 90% weekly headroom thresholds (for example, directing bulk work to `agy` while keeping Claude and Codex for lead and review). When any Claude source is read, one line shows all three places Claude models can be billed: `Claude models: plan 16% · agy 82% · API $200`. When the Claude plan is under its floor, the direction line names `agy` Opus (for lead or interactive work) or an API lane (for headless workers) before other vendors.
2. **API lanes block.** Sits on top of the vendor columns:
   - Shows credit left of the recorded credit and its source (`Console balance` when connected and fresh, `by cost API` with an Anthropic admin key, or `by ledger`).
   - Draws a bar with spent credit and hatched running-worker caps.
   - Lists `spent $X · N running, up to $Y` (plus promo and org details when Console balance is active), then `Today $X · 7 days $Y · runs out in N d*`.
   - Shows `API lanes off` when no API source is set up.
   - Tap the block to view API detail: monthly spend, tier cap, auto-reload, and account rate limits recorded by `csr-engine companion api setup`.
3. **Vendor columns.** Available readings depend on installation, consent and freshness. A missing value is unknown.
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

- **API row on Home.** When an API source is set up and the Home card has room (at least 25 pt spare, or 28 pt on the compact card), the Home weekly meters add a fourth row (`API · $<left> left · $<today> today`) with a spent-share bar. On short or full panes this row drops so other cards stay visible, while the Usage card keeps the full API block.
- **Bridge headers.** Both the Home Bridge card and the Bridge page (`g`) headers count workers by vendor (`Claude 0 · Codex 1 · API 1 · agy 0`, omitting `API` when unconfigured). Each header then shows asks (`· N for Claude` on Home; `· N waiting for you` on the Bridge page).
- **Bridge page.** Groups load-balancer, route, hand-off, week-left, run, and unattached context-window lines into one compact routing card. Subagents draw as branch rows under their parent and fold out 2 minutes after finishing. Runs whose process died clear `working` and show `lost · last seen <age> ago`, or `<state> · ended <age> ago` when an ended run still holds an open turn.

## Inspect a card or note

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

![The herdr pane, top to bottom: the dreamer, Same page?, a skill, memory or tool proposal, Lost and found, where the work stands, usage pace and the context gauge](images/pane-full-10.webp)

The main view is a stack of cards, top to bottom:

| Card | What it tells you | How to open more |
|---|---|---|
| **Self-Reflect's dreamer** | What the dreamer read of the session and what its last look found | No shortcut |
| **Same page?** | The model's read: how many of your asks Claude missed, and where you were unclear | Click the card |
| **Should be a skill / memory / tool** | Something you keep asking for, and where it could live | `o` |
| **Lost and found** | Requests left open in this session and earlier ones | Click a row |
| **Where the work stands** | The session story, refreshed as you work, and the files it touched | No shortcut |
| **Usage and context** | Pace against each vendor's own weekly limit (Claude, Codex, Gemini), a forecast line per vendor to its reset, and what fills the context window | `i` for the figure's facts |

The **CSR handed over** row opens **What CSR told Claude**. The **Self-Reflect this session** row opens **What Self-Reflect used**.

### The pages behind the cards

- **Monologue** (`t`): the session thinking out loud, newest first. Each row has a word for what happened: asked, tinkered, landed, delegated, heard back, made room (a compaction), wondered (a dream), left open. Click a left-open row for its handoff. `j`/`k` scroll; `t` or Esc goes back.
- **Changes** (`l`): commits that changed files from your past work. When Claude opens one of those files, Self-Reflect can point to them. The key shows only when there are commits.
- **What CSR told Claude:** displays recorded handover text and an estimated token count based on characters. Press `c` to copy or Esc to close.
- **What Self-Reflect used**: what Self-Reflect spent or caused, by role. The dreamer and the pane runner come first; the pane runner makes no model calls. Then narratives, the compactions Self-Reflect started, what it injected into Claude's turns, its own lookups, and the bridge runs it routed to each lane and vendor. Each vendor is counted in its own week, with tokens split into fresh, cached and output. Every number is marked M (measured) or E (estimated, with its basis). Anything nobody counted says "not recorded", never 0. `j`/`k` scroll it.
- **Should be a skill / memory / tool** (`o`): one proposal at a time, with your own words as evidence. `s` sends it to Claude, `c` copies it, `x` hides it, Tab shows the next one.

![The Monologue page](images/pane-monologue-10.webp)

![What CSR told Claude](images/pane-told-claude-10.webp)

![A proposal to save a memory, with the evidence and the send, copy and hide keys](images/pane-proposal-10.webp)

Other keys on the main view: `b` theme, `q` close, `d` the dream queue when it has items. A narrow pane shortens the labels, for example `chg` and `mono`.

### Other controls in the companion

- **How Claude read you:** spots shorthand Claude misread, such as "dknr" read as "done".
- **Your rules:** corrections you typed, kept in your own words, never Claude's.
- **CSR told Claude, Last session, Todos left:** cards showing the injected recap, the previous session and carry-over todos.
- **Cockpit gauges:** context, payback, cache and your account quotas.
- **`i`:** opens Usage and toggles its figure.
- **Changes (`l`):** connects recorded shifts to anchors, code nodes or witness bindings.
- **`m`:** toggles the same Changes view as `l`.
- **Heads up band:** the companion can show a recorded change when the current file matches earlier work.
- **You Should Know:** the companion can add a brief to a recognized proposal request from another plugin.
- **Terms coach:** offers a `## Terms` line for your CLAUDE.md that teaches Claude your shorthand.
- **Push guard:** opt-in. Blocks `--no-verify` and pushes to protected branches. A guard rail, not a security boundary.
- **Deferred threads:** before compaction, the companion can pass “later” threads to the summarizer as reminders. Compaction continues if this fails. Long subagent briefs keep their beginning and end.
- **autoCompact:** `off`, `suggest` (default) or `auto`.
- **Status line retired:** the pane's masthead shows context and limits. `csr-engine hook install --apply` puts back a status line an older version wrapped, and `/csr statusline` now only says so.
- **Phone layout:** the pane has a layout for a narrow terminal.
- **One dreamer per session, crash guard:** a lease stops two dreamers on one session, and a broken edit to the pane does not kill it.

## Close or disable the view

- **Close it for now:** press `q` in the herdr pane, or close the in-Claude panel with the `×` at its top right. The herdr pane opens again at the next session start in a project folder.
- **Turn the companion off:** there is no switch for the view alone. Disabling the plugin turns off everything it does in Claude Code, `/csr` included:
  ```bash
  claude plugin disable csr-companion@claude-self-reflect
  ```
  Later runs of `csr-engine setup` keep it disabled. `claude plugin enable csr-companion@claude-self-reflect` turns it back on.
- **Never install it:** `csr-engine setup --no-companion`. To add it later: `csr-engine companion plugin install`.

Search, the hooks, the MCP tools and the daemon do not need the companion. They keep working with it off.

## Why is the view missing?

### No panel after setup, plain terminal
Type `/csr` to request the panel. Check host support and available width if it does not appear.

### `/csr` is not a command
The plugin is not loaded. Run `/reload-plugins` or restart Claude Code. If `claude plugin list` does not show `csr-companion@claude-self-reflect`, run:
```bash
csr-engine companion plugin install
```
If it is listed but disabled, run `claude plugin enable csr-companion@claude-self-reflect`.

### In herdr, no `CSR` pane opens
- The folder may be neither a git repository nor a folder Self-Reflect has sessions from. Type `/csr`.
- Check that `herdr` runs from the shell Claude Code was started in. If it does not, the plugin falls back to the in-Claude panel.

### Black boxes, garbled rows or no pictures in the herdr pane
Your terminal does not draw the pictures. Use text cards: set `CSR_COMPANION_PIXELS=0` where herdr's panes start, then start a new herdr session.

### Text cards, but your terminal draws pictures
Check terminal detection and `CSR_COMPANION_PIXELS`. A text override can also explain text cards.

### "CSR engine missing" or "CSR engine keeps stopping"
The plugin could not start `csr-engine companion serve`. Run `csr-engine setup` again. It rewrites the plugin with the path of the binary you run.

## Identify separately installed mods

The `mods/` folder holds other Claude Code mods. They are not the companion, and setup installs none of them.

| Mod | What it is | Install |
|---|---|---|
| `csr-pane` | A TypeScript pane that paints the cards inside Claude Code, opened with `/csr-pane`. Optional. Not part of the 10.1.0 first-run test. | From a clone: `mods/csr-pane/install.sh install`. Undo: `mods/csr-pane/install.sh rollback`. |
| `csr-recall` | A spike: recall as an in-process function hook. | Loaded by hand with `CLAUDE_CODE_ENABLE_FUNCTION_HOOKS=1 claude --plugin-dir <path>`. See `mods/csr-recall/README.md`. |
| `csr-decide` | A spike: typed decisions from a local endpoint. | Same flag. See `mods/csr-decide/README.md`. |

## Where to go next

- [Diagnose missing readings](#/docs/troubleshooting) to check pane setup and missing usage or context readings.

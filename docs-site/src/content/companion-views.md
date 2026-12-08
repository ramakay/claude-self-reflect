---
title: Choose your view
---

Your coding agents can use a companion pane in herdr. The in-session panel and live what-if dreams are Claude Code only. In Claude Code, `/csr` requests a view. The plugin checks the terminal and host before opening a pane or panel.

## Which one should I use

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

## Set up the in-Claude panel (no herdr)

1. Run setup. It installs the plugin after its other steps succeed, under the same consent:
   ```bash
   csr-engine setup
   ```
   Check the setup report for the installed companion version and scope.
2. Restart Claude Code, or run `/reload-plugins` in a session that is already open.
3. Open Claude Code in a project you have worked in.
4. Type `/csr` and press Enter.

**What to check:** type `/csr` to request the panel. Automatic placement depends on the host, project and available space.

## Set up the herdr pane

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

## Check which view is active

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

## Turn it off

- **Close it for now:** press `q` in the herdr pane, or close the in-Claude panel with the `×` at its top right. The herdr pane opens again at the next session start in a project folder.
- **Turn the companion off:** there is no switch for the view alone. Disabling the plugin turns off everything it does in Claude Code, `/csr` included:
  ```bash
  claude plugin disable csr-companion@claude-self-reflect
  ```
  Later runs of `csr-engine setup` keep it disabled. `claude plugin enable csr-companion@claude-self-reflect` turns it back on.
- **Never install it:** `csr-engine setup --no-companion`. To add it later: `csr-engine companion plugin install`.

Search, the hooks, the MCP tools and the daemon do not need the companion. They keep working with it off.

## What the herdr pane shows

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

## Picture or text cards

This applies to the herdr pane only. The in-Claude panel is drawn by Claude Code and has no pictures.

- Kitty graphics depend on terminal detection and the pixel override. Terminal.app defaults to text.
- herdr started from Terminal.app gets text cards, because Terminal.app does not draw kitty graphics. The pane knows the app herdr's server was started from, even when you attach from another terminal.
- `CSR_COMPANION_PIXELS=0` asks for text cards anywhere. `CSR_COMPANION_PIXELS=1` forces pictures on, for example for a herdr server started in Terminal.app that you attach to from Ghostty.

The pane reads the variable, not Claude Code. Set it where herdr's panes start, for example in `~/.zshrc`, then start a new herdr session.

## Troubleshooting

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

## Other mods in this repository

The `mods/` folder holds other Claude Code mods. They are not the companion, and setup installs none of them.

| Mod | What it is | Install |
|---|---|---|
| `csr-pane` | A TypeScript pane that paints the cards inside Claude Code, opened with `/csr-pane`. Optional. Not part of the 10.1.0 first-run test. | From a clone: `mods/csr-pane/install.sh install`. Undo: `mods/csr-pane/install.sh rollback`. |
| `csr-recall` | A spike: recall as an in-process function hook. | Loaded by hand with `CLAUDE_CODE_ENABLE_FUNCTION_HOOKS=1 claude --plugin-dir <path>`. See `mods/csr-recall/README.md`. |
| `csr-decide` | A spike: typed decisions from a local endpoint. | Same flag. See `mods/csr-decide/README.md`. |

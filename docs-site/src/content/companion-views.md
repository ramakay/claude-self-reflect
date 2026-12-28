# Which view to use

Use the pane in herdr for the full Companion, or the `/csr` panel if you run Claude Code in a plain terminal.

## Pick one

| Where you run your agent | What you get | How it opens |
|---|---|---|
| Claude Code, Codex or agy inside [herdr](https://herdr.dev) | The **picture panel**: six tabs and the Bridge room, beside your agent | By itself at session start. In Claude Code, `/csr` too |
| The same, on a machine without a GPU | The **classic cards**, as in 10.1.5 | The same |
| The same, with herdr started from macOS Terminal.app | The classic cards in text | The same |
| Claude Code in a plain terminal | The **`/csr` panel**: fewer cards, inside Claude Code | Type `/csr` |
| Codex or agy in a plain terminal | No automatic pane | Use herdr or run `csr-engine companion pane --watch --sid <id>` in a second terminal |

The `/csr` panel shows this session and this week, Dreams, what changed since your sessions, and what CSR can do here. When Dreams are off, key `1` turns them on.

The [Companion reference](#/docs/companion) lists the pages and keys of the pane.

## Open the panel in Claude Code

1. Run `csr-engine setup`.
2. Restart Claude Code, or run `/reload-plugins`.
3. Type `/csr`.

Claude Code opens the panel by itself only in a window 144 columns wide or more (110 after you opened it once). `/csr` opens it at any width.

## Open the pane in herdr

1. Install herdr: `brew install herdr`.
2. Run `csr-engine setup`.
3. Run `herdr` in your project folder.
4. Inside herdr, start `claude`, `codex` or `agy`.

In a repository, the Claude Code plugin can open a second pane titled `CSR`. In an indexed folder or a subfolder, Codex and agy can open it through local or [Bridge](#/docs/bridge) SessionStart hooks. If `herdr` is not on your `PATH`, set `HERDR_BIN_PATH`.

In Claude Code, `/csr` closes an older `CSR` pane in the tab and opens a new one. It answers `CSR pane opened beside this one`. If herdr fails, Claude Code opens the `/csr` panel instead.

## Picture panel, classic cards or text

This applies to the pane in herdr. The `/csr` panel has no pictures.

| You get | When |
|---|---|
| The picture panel | The default. The terminal shows pictures and the machine has a GPU |
| The classic cards | There is no GPU, the picture panel failed to start, or you set `CSR_COMPANION_RENDERER=classic` |
| The classic cards in text | The terminal shows no pictures, or you set `CSR_COMPANION_PIXELS=0` |

- Ghostty, kitty and WezTerm show pictures. Under herdr, the pane sends pictures unless herdr's server was started from Terminal.app.
- `CSR_COMPANION_PIXELS=1` forces pictures. Use it when you attach from a picture terminal to a herdr server that Terminal.app started.
- After a failed start, the pane tries the picture panel again by itself. [When the picture panel cannot run](#/docs/companion#when-the-picture-panel-cannot-run) has the times and the log.
- Set a variable where herdr's panes start, for example in `~/.zshrc`. Then start a new herdr session.
- We tested the picture panel on Macs with Apple silicon, and not yet on Linux.

## Fix a missing view

| You see | Do this |
|---|---|
| `/csr` is not a command | Run `/reload-plugins`. Check `claude plugin list` for `csr-companion@claude-self-reflect`. If it is missing, run `csr-engine companion plugin install`. If it is off, run `claude plugin enable csr-companion@claude-self-reflect` |
| No `CSR` pane in herdr | In Claude Code, type `/csr`. Codex and agy need a SessionStart hook and an indexed folder or parent. Check `/hooks` in Codex or restart agy |
| Black boxes or broken rows | Set `CSR_COMPANION_PIXELS=0` |
| Text, but your terminal draws pictures | Check `CSR_COMPANION_PIXELS`. Start herdr from your picture terminal |
| The classic cards, but your machine has a GPU | Check that `CSR_COMPANION_RENDERER` is not `classic`. Then read the last line of `~/.claude-self-reflect/csr-companion/pane-errors.log` |
| `CSR engine missing` or `CSR engine keeps stopping` | Run `csr-engine setup` again |

To close or remove a view, see [Turn it off](#/docs/companion#turn-it-off).

## Other mods in this repository

The `mods/` folder holds other Claude Code mods. They are not the Companion, and setup installs none of them.

| Mod | What it is | Install |
|---|---|---|
| `csr-pane` | Another pane inside Claude Code, opened with `/csr-pane`. Its band above the prompt hides while a Companion pane for the session is in view | `mods/csr-pane/install.sh install`. Undo with `rollback` |
| `csr-recall` | An experiment: recall as a function hook | See `mods/csr-recall/README.md` |
| `csr-decide` | An experiment: decisions from a local endpoint | See `mods/csr-decide/README.md` |

## Where to go next

- [Read the Companion reference](#/docs/companion)

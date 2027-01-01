# btw, these too

Small useful things in Self-Reflect 10.1.7, each with how to use it or turn it off.

## What each agent gets

Claude Code gets eight hooks on seven events. Codex and agy get search, a recap, prompt recall and edit tracking by default. See [Hooks](#/docs/hooks).

## In your results

- **It names the commit that changed the code.** A past result can read `[evolved]` or `[stale anchor]` with the commit that changed or removed the function. `csr-engine symbol change` asks git about one commit. `CSR_NO_DREAMING=1` stops new marks.
- **It labels its own text.** Self-Reflect text that comes back as input is marked `[CSR text]`. It ranks below your words and stays out of recaps.
- **It searches each message on its own,** including your prompts typed while the agent was busy. See [Search](#/docs/search). `CSR_MESSAGE_PARTS=0` turns the message index off.
- **It searches with the network off,** after the search models download once.
- **File history on mention:** name a file in your prompt and its edit history can come with it.
- **Resume:** after `claude -c`, the recap names the session you continued.
- **Dream line:** when your prompt names a symbol a dream was about, one line appears. `CSR_NO_DREAM_INJECT=1` turns it off.

## Kept for you

- **Copies of transcripts.** Self-Reflect keeps compressed copies after the agent deletes its file. Claude Code copies are full, subagents included. Codex and agy copies keep text, tool calls and tool results only. Manage them with `csr-engine mirror sync`, `mirror agents`, `mirror status` and `mirror purge --yes`.
- **Secrets removed.** Known kinds of keys and tokens become `[secret redacted: <kind>]`. Text in `<private>...</private>` is left out. See [Privacy](#/docs/privacy).
- **Images become markers,** so copies stay small. `CSR_MIRROR_KEEP_IMAGES=1` keeps them.

## In the side panel

- **The picture panel can fail and come back.** The classic cards take over, and the pane tries again after 1, 5 and 30 minutes, then every hour.
- **`?` lists every page.** Letters open pages directly: see [the keys](#/docs/companion#keys).
- **Beside Codex, Ask goes over the Bridge.** Nothing is typed into the terminal.
- **`csr-engine companion bridge codex-compact status --thread <id>`** says why a Codex session is, or is not, offered a compact.

## Commands you can run

- `csr-engine transcript <session> <view>`: read a session. Views are `receipt`, `stats`, `prompts`, `yourasks`, `tools`, `files`, `errors`, `slice` and `grep`. Your agent has the same as `csr_transcript`.
- `csr-engine companion bridge feed`: recent decisions, questions, replies and runs.
- `csr-engine lessons --project P`: corrections you repeated, as candidate `CLAUDE.md` lines. It writes nothing.
- `csr-engine dreams`: this week's dream for each project. It asks a model. `--no-llm` skips that.
- `csr-engine dream --report`: an HTML journal. It opens on macOS. `--no-open` stops that.
- `csr-engine ratify <conv-id>...`: scores the sessions you pick, with a model.
- `csr-engine telemetry --tui`: live hook timings and health.
- `csr-engine status --deep`: a fresh full integrity check.
- `csr-engine status --swiftbar`: health in the macOS menu bar.
- `csr-engine backfill-stories`: stories for old sessions.
- `csr-engine rebuild-index`: rebuild the search index when no daemon runs.
- `csr-engine uninstall`: shows its plan first. It removes only with `--yes`.

## The dream journal in your browser

Open `http://127.0.0.1:7373/`. It is served on your machine only.

- `/board` shows open items. You can resolve or dismiss a dream there.
- `/corrections` shows your corrections over time.
- `/dream/{id}` shows the code before and after.

`CSR_JOURNAL_PORT` moves the port. `CSR_NO_JOURNAL_SERVER=1` turns it off.

## It looks after itself

- On macOS the daemon restarts on the new build after an upgrade. Restart open agent sessions yourself.
- A recall check runs every six hours.
- A catch-up pass runs every 30 minutes when idle, for files a watch event missed.
- Results tell you when a session still runs the old build.
- If vector search is down, results come back marked `[keyword]`.

## Switches

`CSR_NO_RECAP`, `CSR_NO_LEARNT`, `CSR_NO_COMPACT_POINTER`, `CSR_NO_DREAMING`, `CSR_NO_DREAM_INJECT`, `CSR_NO_DREAM_ON_COMPACT`, `CSR_NO_AI_NARRATIVES`, `CSR_NO_MIRROR`, `CSR_NO_SECRET_SCRUB`, `CSR_NO_CODEMAP`, `CSR_NO_BRIDGE`, `CSR_NO_NEON`, `CSR_NO_PANE`, `CSR_NO_HOST_MEMORY`, `CSR_NO_PROMPT_RECALL`, `CSR_NO_AGY`, `CSR_NO_CODEX_COMPACT`, `CSR_DUCK_AUTO_REVIEW=0`, `CSR_COMPANION_RENDERER=classic`, `CSR_NO_CODEX_IMPORT`, `CSR_NO_JOURNAL_SERVER`, `CSR_MESSAGE_PARTS=0`.

[Configuration](#/docs/configuration) says what each does and which process reads it.

## Where to go next

- [Browse the CLI reference](#/docs/cli)

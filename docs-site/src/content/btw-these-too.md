---
title: btw, these too
---

Smaller features that ship in this release. Each line says what you get.

## Context that shows up by itself

- **Opening recap (Claude Code only):** startup or resume can show supported items from earlier work.
- **Compact receipt:** after a compact, the new context starts with a pointer line and `csr_transcript` slice pointers for the turns the summary replaced (`CSR_NO_COMPACT_POINTER=1` turns it off).
- **Learnt line (Claude Code only):** only at startup or resume, and only when CSR stored something for your last session: memory notes, verdicts you confirmed, anchors a commit retired. Each clause carries a receipt. When CSR stored none of these, there is no line. At most 320 bytes.
- **Worktrees and subfolders:** your coding agents can search a repository’s imported history from a linked worktree or subdirectory.
- **Resume lineage:** after `claude -c` or a resume, CSR names the session you continued and treats it as the last session.
- **Dream line (Claude Code only):** injection requires an eligible, receipted match that has not already been delivered.
- **Prompt file history (Claude Code only):** a matching file can bring in available history when delivery succeeds.
- **Trust labels:** the Claude Code session briefing begins with `[briefing: model-derived, trust=...]`. The companion’s “Same page?” reading uses its own label.
- **Echo filtering:** some generated records carry `[CSR text]`. Filtering and scoring depend on the query path.

<span id="it-keeps-what-claude-code-throws-away"></span>

## Reading history after the original is gone

- **Transcript mirror:** your coding agents can read scrubbed copies captured before deletion. Inspect them with `csr-engine mirror status`.
- **Queued prompts:** the importer can recover human-typed queued prompts from a Claude Code transcript.
- **Codex and agy sessions:** your coding agents can search imported Codex rollouts and eligible agy sessions alongside Claude Code history. An agy session in an unknown, unenrolled workspace can remain mirror-only.
- **Memory file catalogue:** CSR knows which Claude memory files exist (metadata only, never embedded).

## Privacy built in

- **`<private>` tags:** a complete `<private>...</private>` pair is scrubbed within a processed text value. A pair split across mirror records can leave its contents visible.
- **Secret redaction:** recognized credential patterns are replaced with markers. `CSR_NO_SECRET_SCRUB=1` disables the scrubber.
- **Private companion storage:** the companion's data folder is `0700`, its files `0600`, and recognized credentials are redacted from the text it keeps.
- **Loopback-only journal:** the dream journal binds to 127.0.0.1 only. Its POSTs need a CSRF token, and its pages run no scripts (CSP `default-src 'none'`).

## Commands you can run yourself

- **`csr-engine transcript <session> receipt|stats|prompts|yourasks|tools|files|errors|slice|grep`:** choose a view of a captured session. The receipt can point to turns replaced by compaction. Other views show available prompts, tools, files, errors or matching text.
- **`csr-engine lessons --project P`:** turns corrections you repeated across sessions into candidate CLAUDE.md lines, each with receipts.
- **`csr-engine dreams`:** prints this week's dream per project in the terminal. No browser needed.
- **`csr-engine dream --report`:** writes a self-contained HTML dream journal you can keep or share.
- **`csr-engine ratify <conv-id>`:** scores the sessions you pick right now, without waiting for the queue.
- **`csr-engine bench`:** select the dataset with `--data` and the matching scoring format with `--format`.
- **`csr-engine telemetry --tui`:** a live dashboard of hook latency, startup and enrichment health.
- **`csr-engine backfill-stories`:** writes stories for your old sessions.
- **`csr-engine rebuild-index`:** repairs the search index with no daemon running.
- **`csr-engine status --swiftbar`:** macOS menu-bar health, via `scripts/csr-status.30s.sh`.
- **`csr-engine status --deep`:** forces a fresh full integrity check (normally cached).
- **`csr_transcript`:** your coding agents can read available source or mirrored turns. Indexed fallback can return partial text.

## The dream journal in your browser

Open `http://127.0.0.1:7373/`. `CSR_JOURNAL_PORT` moves the port and `CSR_NO_JOURNAL_SERVER=1` turns the server off.

- **Home:** the week's dreams.
- **`/board`:** open items at a glance. **`/corrections`:** your corrections over time.
- **`/dream/{id}`:** the code's shape before and after, as an AST diff.
- **Act in the browser:** resolve or dismiss a git-check dream.
- **Scripting:** `/api/dreams` (JSON) and `/healthz`.

## Companion pane, beyond the five axes

The cards and keys below (`i`, `l`, `m`) are the herdr pane's; the band, the guard and the compaction items come from the plugin and work in both views. Inside the [herdr](https://herdr.dev) terminal multiplexer (`brew install herdr`) your coding agents can open a companion pane beside their session. Picture cards require a compatible graphics mode. In macOS Terminal.app the pane draws its cards as text; `CSR_COMPANION_PIXELS=0` asks for text anywhere, and `CSR_COMPANION_PIXELS=1` forces pictures on (for a herdr server started in Terminal.app and attached from another terminal). Without herdr, type `/csr` in Claude Code: a panel with a smaller card set opens inside Claude Code. See [Choose your view](#/docs/companion-views).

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

## Quiet MCP niceties

- **Argument completions:** the server can return project, file, session and time candidates. Concept completion returns an empty list.
- **Background tasks:** the MCP Tasks extension is opt-in and applies to selected tools.
- **Upgrade notice:** after an upgrade, results tell you to restart a session that still runs the previous build.
- **Keyword fallback:** results come back as `[keyword]` matches when the vector path is down.
- **Health resource:** your coding agents can read `status://system-health` through the registered MCP server.
- **Confirmations:** elicitation uses a UTF-8 byte threshold. Unsupported or failed elicitation can permit storage. A resolution earns user-confirmed provenance only for a matching accepted digest.

## It looks after itself

- **Hands-free upgrades:** the daemon exits when its binary is replaced, so launchd restarts it on the new build.
- **Recall canary:** a known-item recall check runs on a six-hour loop.
- **Catch-up sweep:** eligible files can be picked up later. Age, readability and prior deferrals affect import.
- **Installer checks:** it warns when an older `csr-engine` earlier on your PATH would win, and restarts the daemon so an upgrade takes effect.

## Dials

- **Kill switches:** `CSR_NO_RECAP`, `CSR_NO_LEARNT`, `CSR_NO_DREAMING`, `CSR_NO_DREAM_INJECT`, `CSR_NO_DREAM_ON_COMPACT`, `CSR_NO_MIRROR`, `CSR_NO_SECRET_SCRUB`, `CSR_NO_STORY_MAP`, `CSR_NO_CODEX_IMPORT`, `CSR_NO_CODEX_MCP`, `CSR_NO_HEALTH`, `CSR_NO_JOURNAL_SERVER`, `CSR_NO_AI_NARRATIVES`, `CSR_NO_TIMING_DETAIL`, `CSR_NO_DAEMON_MALLOC_TUNING` (macOS: the daemon keeps malloc's large-block cache on).
- **Dream cost:** `CSR_DREAM_EFFORT=less|balanced|max` and `CSR_DREAM_BUDGET`.
- **Dream timing:** `CSR_DREAM_INTERVAL_SECS`, `CSR_DREAM_IDLE_MINS` (default 30), `CSR_DREAM_FLOOR_HOUR` (default 3).
- **Search path:** `CSR_SEARCH_MODE=hybrid|vector|fts`.
- **CPU caps:** `CSR_EMBED_THREADS`, `CSR_TOKIO_WORKERS`.

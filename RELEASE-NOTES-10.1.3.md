# Self-Reflect 10.1.3: the Bridge

Your coding agents can now pass notes to each other. Claude Code, Codex and Antigravity (`agy`) sessions in the same repository share decisions, changed files, blockers, tasks and questions through one local store. The companion shows who is working and how much of each agent's week is left.

The Bridge is off until you turn it on.

## What it does

- A session publishes short typed notes. Its peers see them in the pane.
- A peer gets a note at its next prompt, at most 2 at a time. A note addressed to one session can land inside its running turn.
- A note never starts a turn and never wakes an idle session. Nothing presses Enter for you.
- When Fable's weekly share is nearly used up and Codex or agy's Gemini lane has room, the pane offers to send the task there. You press the key. This needs the opt-in model limits reading (macOS).

## What crosses, and what does not

- With the Bridge on, notes and their bodies (edit diffs, written file contents, tool output) can reach your other agents. A note that reaches an agent is read by that agent's model, so its vendor sees it.
- Secrets are replaced before a note is stored. A note that still holds a credential is rejected.
- Text in `<private>` tags and CSR's own output never cross.
- The notes stay in `~/.claude-self-reflect/csr-companion/bridge.db` on your machine.

## Also in this release

- The Bridge map and Home card align arrival rings with icon centres, show node roles and next-ask precedence (`next:`, rank, or dimmed reason), and display live state and time (`working`, `running`, `paused · quota`, `muted`, `ready`, `away`) instead of plain "idle".
- The limits card is one column chart: Claude's 5-hour and weekly windows, each model's weekly share (opt-in, macOS), the Codex week and each agy group.
- Codex and agy sessions are kept in the transcript mirror as scrubbed copies, beside Claude's (`CSR_NO_MIRROR=1` turns mirroring off).
- Compressed Codex rollouts (`.jsonl.zst`) are imported.
- An opt-in Neon reader: the companion can read the session with Gemini through agy. Session text then goes to Google.

## Upgrade

There is no data migration.

1. `npm install -g claude-self-reflect`, then `claude-self-reflect setup`. Or run `scripts/install.sh` again.
2. Restart Claude Code.
3. To turn the Bridge on, answer yes at setup, or run `csr-engine companion bridge on`.
4. Then start `codex` once and accept the CSR hook, and restart open agy sessions.

Turn it off with `csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1` where an agent runs.

Docs: [The Bridge](https://ramakay.github.io/claude-self-reflect/docs/#/docs/bridge). Full list: [CHANGELOG](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md).

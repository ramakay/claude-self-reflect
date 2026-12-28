# Quick start

Install Self-Reflect and get your first answer from a past session.

## Install the program

```bash
curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh
```

You see a question: run setup now? Answer yes, or run the command for your agent below. With npm, run `npm install -g claude-self-reflect`, then `claude-self-reflect setup`.

The first run downloads the search models. See [the sizes](#/docs/installation#what-the-first-run-downloads).

## Claude Code

1. Run setup.

   ```bash
   csr-engine setup
   ```

   You see `=== Setup Complete ===` with your conversation count and `MCP hosts confirmed`.

2. Restart Claude Code.

   In a project you have worked in, the first line can recap where you left off.

3. Ask: `What did we decide last week, and why? Show me the original turn.`

   The agent calls `csr_reflect_on_past` and shows passages from past sessions.

## Codex alone

1. Run setup. It does not need Claude Code.

   ```bash
   csr-engine setup
   ```

   You see `=== Setup Complete ===` and `MCP hosts confirmed: 1`.

2. Restart Codex.
3. Ask: `What did we decide last week, and why? Show me the original turn.`

   The agent shows passages from your imported Codex sessions.

Recall on each prompt is on by default. Review hooks with `/hooks`.

## agy

1. Run setup. It imports your history.

   ```bash
   csr-engine setup
   ```

   Setup registers search and local memory in agy. The Bridge is optional.

2. Check the Bridge.

   ```bash
   csr-engine companion bridge status
   ```

   You see whether the Bridge is on. If you answered no, run `csr-engine companion bridge on`.

3. Restart agy, then ask: `What did we decide last week, and why? Show me the original turn.`

   agy search covers a project that already has history, or a session that joined the Bridge.

## Read back one turn

1. Ask: `Call get_recent_work. Show me the session ID for the work we just did.`

   You see recent sessions from all projects, unless you name one. Choose one you remember.

2. Ask: `Call csr_transcript with that session ID and view="yourasks".`

   You see your own requests, with turn numbers.

3. Ask for `view="slice"` with a turn number to read the whole exchange.

In a terminal, `csr-engine transcript <session> yourasks` shows the same requests.

## New Codex and agy sessions

The daemon imports new Codex and agy sessions. On macOS, setup starts it. A new Codex turn can take up to half an hour to show in search. On Linux and WSL2, setup does not start it. Run it yourself and leave it running:

```bash
csr-engine daemon
```

Search and the message index need no daemon. The first open agent session builds the index. The earlier search answers until the index is ready.

## Where to go next

- [Search](#/docs/search) to ask better questions.
- [Recovery](#/docs/recovery) to read back a session after a compaction.
- [Installation](#/docs/installation) if setup reports a problem.

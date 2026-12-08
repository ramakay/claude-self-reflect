# Read back your first turn

Ask your coding agent for a recent session and check your own words in its transcript.

**Works in** Claude Code, Codex and agy with the MCP server registered.

## Connect your agent

Run setup, then restart or refresh your agent’s MCP connection. Use `claude-self-reflect setup` for npm or `csr-engine setup` for the shell installer. Check [installation](#/docs/installation) if setup reports an incomplete registration.

## Pick a session you recognize

In Claude Code, Codex or agy, ask:

> Call `get_recent_work`. Show me the session ID for the work we just did.

Results are grouped by conversation by default. Choose one whose work you remember.
An agy session in an unknown, unenrolled workspace does not appear in `get_recent_work`.

## Read back one turn

> Call `csr_transcript` with that session ID and `view="yourasks"`. Show me my request.

Compare the wording with what you asked. Use its turn number with `view="slice"` to read the surrounding exchange. If you cannot identify the session, [search by a file, date or phrase](#/docs/search).

## Where to go next

- [Recover interrupted work](#/docs/recovery) to follow a compaction receipt or read a captured turn after the original disappears.

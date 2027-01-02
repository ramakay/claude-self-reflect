# Recover a turn after an interruption

Ask your agent to read the exact turn back, even after a compaction or after the agent's app deleted the file.

## Where a turn is kept

![The agent writes a live file, and Self-Reflect keeps a scrubbed, compressed copy and indexes the turns. When the live file is gone, the turn is read back from the copy.](images/diagrams/transcript.svg)

## Identify the session and its source

Get the session id from `get_recent_work` or a search result. Then ask your agent to call `csr_transcript` with it.

**Claude Code** is read from these, in order:

1. The original transcript.
2. The scrubbed copy, if the original is gone. `csr-engine mirror status` shows the copies, and `csr-engine mirror sync` makes them now.
3. Indexed text, if both are gone. It takes the exact id or a unique prefix of at least 8 characters. The result is labelled as a reconstruction, and turns can be missing.

Without a daemon, Self-Reflect copies large Claude Code transcripts after the turn in a low-priority worker. It also catches up on earlier transcripts whose originals are still available. The same mirror off switch, image handling and secret scrubbing apply to these copies.

**Codex and agy** are read from Self-Reflect's trimmed copy: text, tool calls and tool results. Give the whole id, such as `codex:<full-session-id>` or `agy:<full-session-id>`. A short form does not work.

```json
{"session":"codex:<full-session-id>","view":"yourasks"}
```

The daemon makes these copies. On Linux, setup does not start it. Run `csr-engine daemon`, or `csr-engine mirror agents` for a single pass.

## Find the request after compaction

In Claude Code, a compaction receipt points to the turns a summary replaced. It needs the original or a complete enough copy.

```json
{"session":"SESSION_ID","view":"receipt"}
```

```json
{"session":"SESSION_ID","view":"yourasks"}
```

Other views are `stats`, `prompts`, `tools`, `files`, `errors` and `grep`.

## Read a turn and continue a truncated result

To read turns 40 and 41:

```json
{"session":"SESSION_ID","view":"slice","turns":"40..41","json":true}
```

The range includes both ends. A long result stops at the character limit. Pass the returned `resume_turns` as `turns` and `resume_offset` as `offset`:

```json
{"session":"SESSION_ID","view":"slice","turns":"40..41","offset":1200,"json":true}
```

The offset counts characters in the first turn of the slice.

## Check what a purge would remove

The copy can be the last one left. New copies hold a short marker in place of each picture, also a picture inside a tool result. `CSR_MIRROR_KEEP_IMAGES=1` keeps pictures, and `CSR_NO_MIRROR=1` stops new copies.

A plain uninstall keeps your database and transcript copies, and deletes the downloaded models. `--purge` deletes everything in `~/.claude-self-reflect/` except the transcript mirror: database, message index, saved reflections, Bridge notes, settings and backups. `--purge-mirror` includes `--purge` and deletes the mirror too.

```bash
csr-engine uninstall --dry-run
csr-engine uninstall --dry-run --purge
csr-engine uninstall --dry-run --purge-mirror
```

Read the listed paths before you apply a plan. See [preview removal](#/docs/installation#preview-removal).

## Where to go next

- [Find a missing turn](#/docs/search) by wording, file or date.
- [See what a compaction leaves your agent](#/docs/compaction), and who picks the moment.

# Recover a turn after an interruption

Find the request that settled a decision. Check which copy supplied it and continue reading if the reply stops mid-turn.

**Works in** Claude Code, Codex and agy for captured turns. Automatic compaction receipts are Claude Code only.

## Identify the session and its source

Use the session ID from `get_recent_work` or from a search result. Ask your agent to call `csr_transcript` with that ID. The reader tries these sources in order.

1. **Original transcript.** Read the available source turns.
2. **Scrubbed mirror.** If the original has disappeared, the reader can use a copy captured earlier. Check `csr-engine mirror status` to inspect the mirror.
3. **Partial indexed text.** If both are gone, an exact session ID or a unique prefix of at least eight characters can recover text from indexed chunks. The result is labelled as a reconstruction. Missing turns can include the one that settled the decision.

In the Codex recovery test, the original rollout is deleted after capture. Calling `yourasks` on `codex:codex-fixture` still finds the request “Check the queue please”. Use your own session ID when you try this.

## Find the request after compaction

In Claude Code, a compaction receipt can point to the turns a summary replaced. Use the receipt’s slice call for the request, edit or error you need. An exact compaction receipt requires the original turns or a sufficiently complete mirror.

For example, replace `SESSION_ID` with the session you chose. Request the receipt, then list the requests attributed to you:

```json
{"session":"SESSION_ID","view":"receipt"}
```

```json
{"session":"SESSION_ID","view":"yourasks"}
```

## Read a turn and continue a truncated result

If your request was on turn 40, read it and the following turn:

```json
{"session":"SESSION_ID","view":"slice","turns":"40..41","json":true}
```

The range includes both ends. A receipt pointing at this range would show a call such as `csr_transcript(session="SESSION_ID", view="slice", turns="40..41")`. A long turn or tool result can exceed the character budget. Pass the returned `resume_turns` as `turns` and `resume_offset` as `offset` in the next call. The offset counts characters in the first turn of that slice. In a text reply, follow the suggested next call.

For example, if a truncated reply gives `resume_turns="40..41"` and `resume_offset=1200`, continue at character 1200:

```json
{"session":"SESSION_ID","view":"slice","turns":"40..41","offset":1200,"json":true}
```

## Check what a purge would remove

The mirror can hold the last captured copy. New writes replace recognized image payloads with markers unless `CSR_MIRROR_KEEP_IMAGES=1` is set. Older copies retain their images. `CSR_NO_MIRROR=1` stops new copies.

Ordinary removal keeps the database and mirror. `--purge` removes the database, including indexed fallback and saved reflections, but keeps the mirror. `--purge-mirror` also removes the captured transcripts. If the original is gone, check the turn you need before choosing either option.

Preview the exact removal plan first:

```bash
csr-engine uninstall --dry-run
csr-engine uninstall --dry-run --purge
csr-engine uninstall --dry-run --purge-mirror
```

Review the listed paths and retained data. See [remove the integrations](#/docs/installation#preview-removal) for the apply step.

## Where to go next

- [Find a missing turn](#/docs/search) to look up a session by wording, file or date.

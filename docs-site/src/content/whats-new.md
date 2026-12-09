# Check what changed and what was measured

Find the changes in your release and read the measurements with their workloads and dates.

**Works in** Claude Code, Codex and agy for room notes and read-back. Pane readings and automatic memory differ by host.

## Read the release history

### 10.1.5 (December 9, 2026)

- **Read the room.** `csr-engine companion bridge feed` shows decisions, asks, replies and run changes. Request an explicit wake to deliver a pointer to a verified idle, unfocused Claude Code, Codex CLI or agy pane in herdr. See [hand off work](#/docs/bridge).
- **Check a lane after an idle period.** Restart the 10.1.5 daemon and set `group = "Codex"` on the lane’s pre-launch command gate to enable the idle Codex baseline.
- **Keep your place in the pane.** Open popups keep their item if the row disappears. A click during a redraw acts on the row under the pointer. Fresh Codex and agy sessions retain their new-session help when peers already have turns.
- **Recover text without storing new images.** New mirror writes replace recognized complete PNG, JPEG, GIF and WebP payloads with markers. Older copies retain their images. See [recover a turn](#/docs/recovery) for both mirror switches.
- **Check recall coverage.** `csr-engine status` reports seven-day prompt outcomes and observed coverage. On large corpora, selective keyword queries can retry with all terms. Set `CSR_KEYWORD_ALL_TERMS=1` for full queries throughout. The daemon can keep the serving index warm during recent client activity. `CSR_NO_INDEX_KEEPWARM=1` disables warming. The release retains the same ranker.
- **Upgrade from 10.1.4.** The Bridge creates its Codex pane binding table. The corpus requires no manual migration.

[Read the detailed 10.1.5 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1015---2026-12-09).

### 10.1.4 (December 6, 2026)

- Open **Where the work stands** from the masthead. The pane holds session names between looks and counts live workers by vendor. **Needs you** reports repeated daemon errors and stale usage feeds.
- API lanes can run workers on Anthropic API credit. Dry sizing sends the prompt for token counting. See the [caller and billing table](#/docs/privacy).
- Bridge lead elections check eligibility and lease policy. Managed headless lead seats are disabled. `csr-engine companion bridge lead elect --stats` shows the recorded outcomes.
- The daemon keeps verified hourly Bridge snapshots for startup recovery. Repeated I/O or integrity errors block writes. Read-only Bridge commands can use a private snapshot when the sandbox denies writes.

[Read the detailed 10.1.4 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1014---2026-12-06).

### 10.1.3 (November 30, 2026)

- The Bridge defaults on for disclosed agents at first setup. A previous refusal persists. A room can have a lead, teams and a session brief. [Check host enrollment](#/docs/bridge) for Codex trust and agy reload instructions.
- The companion can show vendor quota, a session’s team and a dream learn score. Model-specific readings have their own consent controls. The opt-in Neon reader sends a scrubbed packet through agy.
- The mirror includes captured Codex and agy turns. Import also reads compressed Codex rollouts. agy workspaces can have a mirror without a search entry.
- Setup handles a busy database and preserves the selected vendor settings. The daemon’s duplicate health check uses per-row digests.

[Read the detailed 10.1.3 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1013---2026-11-30).

### 10.1.2 (November 23, 2026)

`CSR_NO_DREAMING=1` also stops live companion looks. Turn Dreams off in `/config` to stop new looks for a finished agent during the session. An already running look can finish. The pane and `/csr dreams` report the environment switch. The release also updated the cookie dependency and repository history scanning.

[Read the detailed 10.1.2 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1012---2026-11-23).

### What came with 10.1.0?

10.1.0 was the first public 10.x release after 9.5.8. Claude Code gained an opening recap, a line for recorded learnings and pointers to compacted turns. The per-worktree code map supplies file and symbol results. The importer filters recognized CSR output, and the companion runs in the engine. For earlier releases and further changes, see the [release changelog](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md).

## Compare the measurements

| When and what was measured | Result | How to read it |
|---|---|---|
| December 8, 2026, 10.1.5, top-five retrieval on the sealed set | 11 of 100 reworded questions returned the expected result | The query restated the original question. |
| December 8, 2026, 10.1.5, top-five retrieval on the sealed set | 29 of 30 exact-wording questions returned the expected result | The query used the original wording. |
| November 18, 2026, 10.1.0 on one installation with 1,083,965 chunks, 6,322 conversations and 345 projects | 18.47 ms p95 for 50 vector-index lookups | `csr-engine eval --full` times the lookup only. Its target is below 1 ms. |

Use the same operation, corpus and question set when comparing releases. See [find a turn](#/docs/search) for ways to search with exact wording or a filename.

## Where to go next

- [Upgrade](#/docs/installation) to refresh registrations and check for stale processes.

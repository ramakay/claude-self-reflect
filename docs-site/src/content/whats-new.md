# What's new in 10.1

10.1.7 searches from your shell, can wake an idle agent when a question arrives, finishes imports that stopped halfway and removes more kinds of secrets. 10.1.6 brought the message search and the picture panel.

## Read the release history

### 10.1.7 (January 1, 2027)

- **Search from your shell.** `csr-engine recall "why do retries wait a random time?"` prints up to five matching messages with date, agent and project. `csr-engine show <id>` opens one, and `--around 2` adds the messages beside it. It needs no agent and downloads nothing. See [Search](#/docs/search).
- **A question can wake an idle agent.** An ask or a task sent to one session can start its turn: Claude Code and Codex in any terminal, agy and older Codex versions in herdr. If no session can take it, or you stopped the agent yourself, the note waits for the next prompt. Other notes wait for the next turn. Each note wakes once, and each session wakes at most six times an hour. The turn uses that agent's plan and runs with the permissions its session already has, also when nobody is watching. `csr-engine companion bridge wake off` turns it off, and `--no-wake` skips it for one note. See [the Bridge](#/docs/bridge) and [what it means for privacy](#/docs/privacy).
- **A busy agent answers when its turn ends.** Claude Code and Codex pick up a waiting question at the end of the running turn. An answer goes back to the agent that asked.
- **Your notes come first.** A plain `csr_bridge_pull` starts with unread notes addressed to you.
- **A live lead keeps its seat.** Typing in another window no longer moves it.
- **A stopped import picks up where it left off.** The next import stores what is missing. After the upgrade, a one-time repair looks for conversations an earlier version cut short. It needs the transcript to still be on disk.
- **Old answers say what changed.** `csr_why` marks an entry `[evolved]` or `[stale anchor]` and names the commit, as search results do.
- **A helper agent's words do not count as yours.** Without a record of the message that started it, its text gets no extra weight in search.
- **More kinds of secrets are removed.** Tokens from more services, bearer tokens, passwords inside web addresses, and values named as a key, token or password. Your corrections are cleaned as well. The daemon also cleans text already in the main database. Copies kept on disk by earlier versions stay as they are, and secrets in them are removed when the text is shown. See [privacy](#/docs/privacy).
- **Smaller copies, shorter pages.** New transcript copies also leave out pictures inside tool results. When you read turns back, the same tool output is shown once and later turns point to it. See [Recover a turn](#/docs/recovery).
- **Past work in prompts has its own switch.** `CSR_NO_PROMPT_RECALL=1` stops it in all three agents. It stays on by default.
- **Status says if search works offline.** `csr-engine status` prints `Offline ready: yes`, or names the command to run.
- **One "no" to what-if questions counts for all three agents.** A later "yes" for one agent stays. A dream card shows how many tokens the look used.
- **A due compaction is not lost.** If a queued prompt gets in first, the compaction runs when that turn ends. Typing still gives you the countdown first.

The full list is in the [changelog](#/docs/changelog).

### 10.1.6

- **Search finds the message that answers.** `csr_reflect_on_past` searches your words, the agent's words and thinking, tool calls and tool output, each on its own. A re-ranker picks 8 results, each shown with its exchange. See [how search works](#/docs/search).
- **The next page continues the same search.** `csr_get_more` returns what comes after the results you have.
- **Ranking and speed.** A supported Mac GPU uses full ranking. Other machines, Linux included, use quick ranking: about 2.5 seconds a question instead of 12. Set `CSR_PARTS_RANKING=full` for full ranking without a GPU.
- **Results.** On 676 public questions, also used during development, full ranking put the source first 442 times against 295 for Funes 1.14.0 (155 first only in Self-Reflect, eight only in Funes). Within eight results the counts were 604 against 601, inconclusive (p = 0.58). Quick ranking put 421 first and found 585 within eight results, fewer than Funes (601). [See the comparison](#/docs/recall-eval).
- **A new side panel.** Beside Claude Code, Codex and agy, the Companion opens as a picture panel with Home, Changes, Threads, Dreams, Usage and Bridge. It needs a terminal that shows pictures, and a GPU. Otherwise you get the classic cards. `CSR_COMPANION_RENDERER=classic` keeps them. See [the Companion](#/docs/companion).
- **Usage says what to do.** One sentence says which plan runs out first and when, and the page names the model for the next calls once you list your models.
- **Compact offers for Codex.** Ask is the default and comes with the Bridge hooks. Auto uses Codex’s own post-turn setting. After a compact, Codex can get your requests, rules and open steps back. [How to turn it off](#/docs/compaction#ask-auto-or-off).
- **Dreams go to your agent.** After a five-second countdown, the agent checks the dream and answers with a verdict. It is on by default and needs the Bridge. `csr-engine setup --dreams-to-agent off` turns it off.
- **After upgrade.** The earlier search answers until the message index is ready. The daemon builds the index. On Linux and WSL2 with no daemon, an open agent session builds it. Allow room for a second index: in one test with 9,415 conversations it took 3.76 GB. Older Codex and agy sessions are filed under their project once, and Time Machine snapshots can hold the old pages for a while. See [upgrading](#/docs/upgrading), also for the way back to 10.1.5.
- **Codex and agy.** Plain setup enables local search, recall, recap and edit tracking without the Bridge. What-if questions use each agent’s own plan by default. Review Codex hooks again in `/hooks` and restart agy.
- **Bridge.** Automatic lead handoff is on by default, and an explicit `false` is kept. Open Bridge and press **Copy invite** to invite an agent. `bridge join --independent` joins without taking the lead. Unnamed runs rank eligible plan lanes by role and weekly allowance, and linked rework stops after 2 rounds.
- **Cleaner history.** New imports leave injected skill text out. `csr-engine backfill skill-rows` previews older rows.
- **Opt-in Gemma** for the earlier search: set `CSR_GEMMA_DIMS=768` or `256`.
- **x86 processors without VNNI.** The earlier search ranks less well there. The new search is not affected.
- **No more surprise sign-in pages.** With agy installed but signed out, earlier versions could open Google sign-in pages by themselves. The panel now says that Gemini is signed out. The reading needs agy 1.5.22 or later.
- **Fewer usage checks, a current Claude meter.** The daemon runs your usage command about once every five minutes for all rooms. On macOS with model limits on, the weekly meter stays current while your windows are idle. On Apple silicon, setup puts Homebrew's folder ahead of `/usr/local/bin` in the daemon's `PATH`.

The full list is in the [changelog](#/docs/changelog).

### 10.1.5 (December 9, 2026)

- **Read the room.** `csr-engine companion bridge feed` shows decisions, asks, replies and run changes. Request an explicit wake to deliver a pointer to a verified idle, unfocused Claude Code, Codex CLI or agy pane in herdr. See [hand off work](#/docs/bridge).
- **Check a lane after an idle period.** Restart the 10.1.5 daemon and set `group = "Codex"` on the lane's pre-launch command gate to enable the idle Codex baseline.
- **Keep your place in the pane.** Open popups keep their item if the row disappears. A click during a redraw acts on the row under the pointer. Fresh Codex and agy sessions retain their new-session help when peers already have turns.
- **Recover text without storing new images.** New mirror writes replace recognized complete PNG, JPEG, GIF and WebP payloads with markers. Older copies retain their images. See [recover a turn](#/docs/recovery) for both mirror switches.
- **Check recall coverage.** `csr-engine status` reports seven-day prompt outcomes and observed coverage. On large corpora, selective keyword queries can retry with all terms. Set `CSR_KEYWORD_ALL_TERMS=1` for full queries throughout. The daemon can keep the serving index warm during recent client activity. `CSR_NO_INDEX_KEEPWARM=1` disables warming. The release retains the same ranker.
- **Upgrade from 10.1.4.** The Bridge creates its Codex pane binding table. The corpus requires no manual migration.

[Read the detailed 10.1.5 release notes](#/docs/changelog) or [view CHANGELOG.md on GitHub](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1015---2026-12-09).

### 10.1.4 (December 6, 2026)

- Open **Where the work stands** from the masthead. The pane holds session names between looks and counts live workers by vendor. **Needs you** reports repeated daemon errors and stale usage feeds.
- API lanes can run workers on Anthropic API credit. Dry sizing sends the prompt for token counting. See the [caller and billing table](#/docs/privacy).
- Bridge lead elections check eligibility and lease policy. Managed headless lead seats are disabled. `csr-engine companion bridge lead elect --stats` shows the recorded outcomes.
- The daemon keeps verified hourly Bridge snapshots for startup recovery. Repeated I/O or integrity errors block writes. Read-only Bridge commands can use a private snapshot when the sandbox denies writes.

[Read the detailed 10.1.4 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1014---2026-12-06).

### 10.1.3 (November 30, 2026)

- The Bridge defaults on for disclosed agents at first setup. A previous refusal persists. A room can have a lead, teams and a session brief. [Check host enrollment](#/docs/bridge) for Codex trust and agy reload instructions.
- The companion can show vendor quota, a session's team and a dream learn score. Model-specific readings have their own consent controls. The opt-in Neon reader sends a scrubbed packet through agy.
- The mirror includes captured Codex and agy turns. Import also reads compressed Codex rollouts. agy workspaces can have a mirror without a search entry.
- Setup handles a busy database and preserves the selected vendor settings. The daemon's duplicate health check uses per-row digests.

[Read the detailed 10.1.3 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1013---2026-11-30).

### 10.1.2 (November 23, 2026)

`CSR_NO_DREAMING=1` also stops live companion looks. Turn Dreams off in `/config` to stop new looks for a finished agent during the session. An already running look can finish. The pane and `/csr dreams` report the environment switch. The release also updated the cookie dependency and repository history scanning.

[Read the detailed 10.1.2 release notes](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md#1012---2026-11-23).

### 10.1.1 (November 23, 2026)

Fixes from the first week of 10.1.0. `csr_transcript` view `slice` takes an `offset`, so a long turn can be read whole.

### What came with 10.1.0?

10.1.0 was the first public 10.x release after 9.5.8. Claude Code gained an opening recap, a line for recorded learnings and pointers to compacted turns. The per-worktree code map supplies file and symbol results. The importer filters recognized CSR output, and the companion runs in the engine. For earlier releases and further changes, see the [Changelog](#/docs/changelog).

## Compare the measurements

| When and what was measured | Result | How to read it |
|---|---|---|
| December 8, 2026, 10.1.5, top-five retrieval on the sealed set | 11 of 100 reworded questions returned the expected result | The query restated the original question. |
| December 8, 2026, 10.1.5, top-five retrieval on the sealed set | 29 of 30 exact-wording questions returned the expected result | The query used the original wording. |
| November 18, 2026, 10.1.0 on one installation with 1,083,965 chunks, 6,322 conversations and 345 projects | 18.47 ms p95 for 50 vector-index lookups | `csr-engine eval --full` times the lookup only. Its target is below 1 ms. |

Use the same operation, corpus and question set when comparing releases. See [What we're working on](#/docs/report-card) for next targets, and [Search Strategies](#/docs/search-strategies) for combining natural language with exact identifiers.

## Where to go next

- [Upgrade](#/docs/upgrading) to refresh registrations and check for stale processes.
- [What we're working on](#/docs/report-card) for measured gaps and next targets.

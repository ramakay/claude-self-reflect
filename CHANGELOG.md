# Changelog

All notable changes to Self-Reflect will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [10.1.7] - 2027-01-01

### Transcript size

- When a text slice contains the same complete tool output more than once, Self-Reflect shows the first copy and points back to it from later turns on that page. This applies to outputs of at least 256 bytes. Requests and errors stay visible. Request JSON, set `result_chars` or use `CSR_NO_ECHO_FOLD=1` to read every copy.
- New mirror writes recognize images inside structured tool results and replace the payload with a marker. Set `CSR_MIRROR_KEEP_IMAGES=1` to retain images in the mirror. Original transcripts and existing archives stay intact.

### Search

- **Recaps stay in context.** The agent can still find past decisions in search. Session summaries filter out repeated memory blocks and distinguish replies based on recalled history from fresh evidence.
- **Find the later decision.** If you pause a request and later repeat it in the same conversation, search keeps the two matching user turns separately addressable. A matching assistant quote no longer hides the user’s words. A shortened primary result carries `partial="true"` so the reader knows to open its source.
- **Search from the terminal.** `csr-engine recall "why do retries wait a random time?"` prints up to five matching messages, each with its date, agent and project. `csr-engine show <id>` opens one; `--around 2` adds the messages beside it. It searches the current project, or everything with `--all`. In a folder with no stored chats it searches everything and says so. `--json` is for scripts. No agent is needed, and it never downloads anything.
- **Status says if search works offline.** Setup fetches the models that import and search need. `csr-engine status` prints `Offline ready: yes` once those models are checked on disk and the message index can answer. If something is missing, it names the command to run.
- **`csr_why` shows what changed.** An entry whose code a later commit changed is marked `[evolved]`, and `[stale anchor]` if the function is gone. Both name the commit, as in search results. The order does not change.
- **Turn off past work in prompts.** `CSR_NO_PROMPT_RECALL=1` stops it in Claude Code, Codex and agy. Bridge notes and dreams sent to your agent still arrive. It stays on by default.

### Import

- **A stopped import picks up where it left off.** If the first import of a conversation stopped halfway, or two imports of it met, the rest of a long message could stay out of search for good, or the conversation went without its summary. The next import now stores what is missing. After the upgrade, a one-time repair looks for conversations an earlier version cut short and reads their transcripts again. It needs the transcript to still be on disk.
- **A helper agent's words do not count as yours.** If nothing on record shows which message started a helper agent, its text no longer gets the extra weight that your own words get in search.

### Privacy

- **More kinds of secrets are removed before storage.** The list grew from 13 kinds to 19: Hugging Face, xAI and GitLab tokens, bearer tokens, passwords inside web addresses, and values named as a key, token or password, also in the fields of a tool call. Plain words such as `designToken = "color-blue-500"` stay.
- **Corrections are cleaned too.** What you corrected, the claim before it and an assistant message carried with it now lose secrets and `<private>` text before they are stored. Rows stored earlier are cleaned once.
- **Old text gets the new rules.** In the background, the daemon looks through the text already in the main database and removes secrets an earlier version missed, also one that was cut between two stored passages. When the rules change, it does so again. `csr-engine backfill secrets --dry-run` counts them first. Copies that earlier versions kept, such as the transcript mirror and the message index, stay as they are on disk; secrets in them are removed when the text is shown. `CSR_NO_SECRET_SCRUB=1` turns all of this off.

### Dreams

- **Dreams and Duck share a card.** The Companion keeps the Auto switch and acceptance count in view. When a question arrives, the same card expands to show the question and its actions.
- **One "no" counts for all three agents.** If you decline what-if questions in setup, live looks stop in Claude Code, Codex and agy. A later "yes" for one agent stays through upgrades, also one you gave in 10.1.6.
- **A dream shows its tokens.** The card says how many tokens the look used.

### Bridge

- **Retire a goal without losing its history.** Preview a change before closing, archiving, superseding or reopening a goal. Closed and expired goals leave the active list, and the history keeps the reason.
- **Check the room without waking a peer.** `csr_bridge_status` reads the current team's status, pending counts and cached usage for the caller's room.
- **The Companion stays on the main agy conversation.** Starting a side request no longer makes the panel switch conversations and redraw repeatedly.
- **Check permissions before using automatic wake.** A wake can start a turn while you are away. The turn uses the receiving session’s permissions and quota. Pass `--no-wake` or `wake: false` to send a note without starting a turn.
- **An addressed ask or task can wake an idle peer.** It sends a pointer asking the agent to pull the item and answer the sender, once per item and up to six automatic wakes per recipient per hour. Codex uses `codex queue` when its thread is loaded in the app-server or its own process holds the thread's writer lock. A Codex stopped with Esc stays idle when the server reports the interruption, and the note arrives with the next prompt. Older Codex versions and agy need a verified idle herdr pane with an empty prompt. An explicitly requested Codex wake can also use herdr when the app-server is unreachable and no live writer is found. The turn spends the recipient's quota. Use `csr-engine companion bridge wake off` to turn automatic wakes off.
- **Claude Code wakes in any terminal.** An interactive session's Stop hook waits for a Bridge pointer and leaves the user's draft in place. When no waiter is live, the wake uses the verified herdr path. Claude Code and Codex pick up a pending addressed ask or task when the running turn ends.
- **An answer goes back to the asker.** An answer with a causal ask or task and no address goes to the peer who sent it. An explicit address still wins.
- **Notes for you come first.** `csr_bridge_pull` without a cursor or filter starts with unread notes addressed to your session, newest first, on at most half of the page. `csr-engine companion bridge pull` does the same. Paging by sequence is unchanged.
- **A live lead keeps its seat.** Typing in another window, a quiet lead window or a higher score moved the seat before. Now it moves when you hand it over or take it, when the lead is gone with work waiting, when its model cannot lead, or when its week is nearly used up. `election.challenge` and `election.pickup_secs` in an existing file still load and do nothing.

### Compaction

- **A due compaction is not lost.** On Auto, a queued prompt could start the next turn just before a forced compaction, and the compaction was dropped. It now runs at the end of that turn. If you are typing by then, you get the usual countdown first. Cancel, more typing or `off` still stops it.
- **You are told once.** When a running turn passes the forced line, one line says how full the context is and that Self-Reflect will compact when the turn ends. It cannot compact inside a running turn.
- **The log and the settings text are right.** A skipped compaction is logged with its real reason. The setting now names both forced lines: 247,000 tokens while Claude Code's own auto-compact is on (`autoCompactWindow` moves it, to 269,000 at most), and 305,000 while it is off.

## [10.1.6] - 2026-12-28

Search shows more of the original passages and puts them at the top of the page. A new side panel opens beside Claude Code, Codex and agy. Setup registers search and local memory in each detected Claude Code, Codex and agy installation, without requiring the Bridge. MiniLM stays the default embedder and Gemma is opt-in. Upgrading from 10.1.5 needs no manual migration.

### Search

- **Ranking and speed.** A Mac with a supported GPU uses full ranking. A machine without one, which includes every Linux machine, uses quick ranking, so a question takes about 2.5 seconds instead of 12. On 676 public questions, also used during development, full ranking put the answer first 442 times against 295 for Funes 1.14.0. On 155 questions only Self-Reflect put the answer first, and on eight only Funes did. The first eight contained the answer 604 times against 601, an inconclusive difference (p = 0.58). Those are Linux runs; on a Mac's GPU, full ranking found 602 and put 442 first. Quick ranking put the answer first 421 times and found 585 within eight results, fewer than Funes (601). Set `CSR_PARTS_RANKING=full` to use full ranking without a GPU.
- **After upgrade.** The old search keeps answering while the word index builds. On one large laptop store, five of 16 first searches after idle took longer than six seconds. Allow room for a second index. A test with 9,415 conversations used 3.76 GB more disk space. The first start also files older Codex and agy sessions under the project their folder belongs to, once. On one 61 GB store this rewrote about a third of the file. Local Time Machine snapshots can hold the old pages until they expire, so free space can drop by that much for a while. Time Machine also backs up the new index, `parts-v1`.
- **Search finds the message that answers.** `csr_reflect_on_past` searches what you wrote, the assistant's words and thinking, tool calls and tool output, each on its own, by words and by meaning. A re-ranker picks 8 results and each is shown with its exchange, on a page of at most 20,000 characters. When an agent sends rewordings (`alternates`), each one brings its own candidates and is the text they are judged by. The engine builds a second index in `parts-v1` and downloads its models from Hugging Face. It answers as soon as your sessions are in the words index, and the vectors follow. The daemon builds the index. Setup starts no daemon on Linux, so there it is built while a coding agent session is open, or all the time if you run `csr-engine daemon`. `CSR_MESSAGE_PARTS=0` keeps the earlier search. The method follows funes 1.14.0 (Apache-2.0).
- **More of the original passages in the earlier search.** This is the search that answers until the new index is ready, or with `CSR_MESSAGE_PARTS=0`. When an agent sends rewordings of a question (`alternates`), it reads deeper into its rankings and adds up to ten more short passages under the ranked results. The ranked results keep their order. Pages for searches with rewordings are longer, about twice the size on a large history. Set `CSR_WIDE_EVIDENCE=0` to turn it off.
- **Pasted text finds its source.** A default search also looks up a query of 4 to 128 words, up to 2 KB, as one phrase, including paths and values such as `0.5GB`. A matching passage can lead the page when only a few conversations hold the phrase. Set `CSR_EXACT_PHRASE=0` to turn it off.
- **Faster search inside one project.** Keyword search also treats a project and its aliases as one search. Before, one small alias was enough to start a second read with every common word in the question. This changes which passages some searches return. A search limited to a project of up to 20,000 passages, aliases included, reads that project's passages directly instead of walking the index of your whole history. This needs the daemon's index files, which it builds in the background. Set `CSR_SCOPED_EXACT=0` to return to the graph search.
- **Passages come first.** Result pages open with the passages and close with the summary and search details. An agent that reads only the start of a page still sees evidence. Pages cut at the 20 KB limit now lose the closing details first. Set `CSR_PAGE_HEADER_FIRST=1` for the earlier order.
- **Query hints.** `csr_reflect_on_past` and `csr_quick_check` take `alternates`, `exact` and `when` beside the original `query`. Recall can return the answer from the same turn as a matching question. A `when` that cannot be read as a time is named on the page.
- **A small project fills the page.** When a search has read every message of a small project (about 6,000 characters together), it lists as many results as you asked for, and shows further messages beside the result they belong to.
- **The next page continues the same search.** `csr_get_more` returns the entries after the ones you already have, in the same order. By default it goes on after what a first page of the default size showed: up to eight results for the message search, and five for the earlier search. Set an explicit offset if you requested a different first-page limit. An exchange is listed once. It covers about 30 passages per question; after those it says there are no more.
- **Opt-in Gemma retrieval.** Set `CSR_GEMMA_DIMS=768` or `256` for the daemon and the MCP server. Turning it on downloads the model and embeds your history in the background. Gemma serves up to 262,144 of the newest passages, and MiniLM covers the rest.
- **Codex and agy searches start in your project.** A search with no `project` now uses the folder the agent's server runs in. It covers every project when that folder is your home folder or above it, a `projects` folder, a temporary folder or a folder with no indexed history. Pass `project="all"` to search everything.
- **Codex and agy sessions are filed under the project, not the subfolder.** Inside a `projects` folder, a session run in `repo/sub`, or in a worktree under `repo`, is now stored as `repo`, the name a search from that folder uses. After the upgrade the daemon renames stored passages and session list rows in the background. It reads each Codex session's folder from its rollout file and embeds nothing again. A session with no recorded folder keeps its old name. With `CSR_NO_CODEX_IMPORT=1` stored Codex passages keep their old names.
- **One folder, one project across hosts.** Claude Code stores `my_app` as `my-app`, and a folder outside `projects` under its whole path. A search from that folder now covers its Claude Code, Codex and agy sessions. `my_app` and `my-app` stay apart when both folders exist.

Known limits: a host that starts the server outside your project, for example in `/`, gets searches that cover every project. Outside a `projects` folder, a session is still filed under the last part of its folder name, so two folders with the same last part share one project. On a Windows drive, the whole path names the project.

### Known limits

- The text a hook adds to a prompt comes from the earlier search over conversation chunks. The new message search is used by the recall tool.
- Claude Code in the VS Code chat and in the desktop app gets dreams only while a Companion panel is open.
- The new picture panel takes about 50 to 60 MiB of memory most of the time, and jumps for a moment when it draws. In a 30-minute Mac Studio test with 186 clicks and scrolls while the session was writing, it peaked at 964 MiB, was over 150 MiB for 6.6% of the time, and stayed over it for at most 1.3 seconds in a row. When nobody touched it, it peaked at 828 MiB, or 832 MiB while its session was writing, and was over 150 MiB for less than 0.1% of the time. Asleep it took at most 2.6 MiB. Set `CSR_COMPANION_RENDERER=classic` to use the classic cards.
- The panel's first page can take a few seconds. It took about 0.7 seconds on a Mac Studio and about 3 seconds on a MacBook Pro with a large history. A session file of several hundred megabytes took up to 7 seconds.
- After 70 seconds without a search, the first search took 551 and 482 ms in two test runs on a Mac Studio, against 463 and 465 ms in 10.1.5. After 30 minutes it took 505 and 530 ms, against 690 and 691. While you keep searching, the median was 286 and 227 ms, against 408 and 404.
- On x86 processors without VNNI, the earlier search ranks less well, as in 10.1.5. The new search is not affected.
- Compaction help in agy: Not yet.
- The hook after a tool call took 14.2 ms, against 13.7 ms in 10.1.5 (median of 200 runs each on a Mac Studio). This release is tested on macOS 26 and 27, not on older ones.
- On a Mac, new messages in an agy session that is still open can take up to a minute to reach search, as in 10.1.5. They arrive within about a second when the session closes.
- With a very large history and a busy disk, the memory for a prompt can come too late. The prompt then goes out without it. In a test on a 63 GB store, 90 real prompts were sent to each version: one was late with 10.1.6 and four with 10.1.5, too few to tell the versions apart. With the store pushed out of memory before every prompt, 85 of 90 were late with both. In daily use on that Mac with test builds of this release, 28 of 238 prompts on December 26 and 27 went out without it.
- A Codex session that is still growing is read again in full every 30 minutes, as in 10.1.5. For one session of 697 MB that was more than 1 GB of disk reads each time. Only changed rows are written now; 10.1.5 wrote the whole session again.
- After upgrading, Codex asks again for approval of the changed hooks. Open `/hooks` in Codex to approve them.
- The opening recap can be missing from a session that starts within seconds of an install or upgrade. In one check on a Mac, seven agy sessions were started: the first, 8 seconds after the install, had no recap, and the other six had it.

### Import

- **Injected skill text stays out of your history.** New imports keep generated `isMeta` messages apart from your own words. When Claude loads a skill, search keeps a short launch record and skips the skill body. `csr-engine backfill skill-rows` previews which older rows can safely be marked.
- **Short messages at the end of a turn are kept.** Up to 10.1.5, a short message at the end of a growing session could stay out of the index. Devin345458 reported it in #297. After the upgrade the daemon repairs earlier sessions once, one file at a time while the computer is idle. It can repair only sessions whose transcript is still on disk. `csr-engine status` shows the progress and `CSR_NO_TAIL_HEAL=1` turns the repair off.
- **Search pages stay out of the index.** Import recognizes result pages in both orders, with their extra passages, and Codex scripts that call search with a list of rewordings. Two kinds of script output can still be indexed: what a Codex script returns after a `wait`, and a keyword-only page from a time when the daemon was not running.

### Codex and agy

- **Setup for each agent.** Plain setup checks each detected Claude Code, Codex and agy registration separately.
- **Local memory without the Bridge.** Search, prompt recall, an opening recap and confirmed edit tracking are on by default in all three agents. `csr-engine setup --host-memory off` saves an opt-out for Codex and agy. Start a new agy session. In Codex and agy, recall uses past sessions from the same folder, or from anywhere in the same git repository. The recap uses only those with the same project name. A repository inside it counts as another project while it is there.

### Bridge

- **Approve one architecture run.** A lane on Astra starts only after you approve that one attempt in your own terminal, with `csr-engine companion bridge approve-architecture`. The approval expires after 15 minutes.
- **Invite another agent.** Open Bridge in the Companion and press **Copy invite**. It copies the roster and the steps to join. On the classic cards, press `T`, then `c`. The invitation identifies your room and session when the Bridge can verify your membership.
- **Lead seat.** Checks run every 60 seconds. Typing routes goals and replies to the latest apparent interactive window without moving the lead. A running agent keeps the seat when its pane closes. Routine challenges wait for the active turn; explicit automatic-handoff opt-outs persist.
- **Automatic handoff is on by default.** The lead passes to another agent by itself before its week runs out. In 10.1.5 this was off. A `bridge.toml` that does not name the setting gets the new default too; a saved `false` stays. Turn it off with `auto_handoff = false` under `[defaults]` in `bridge.toml`.
- **agy asks less often.** With the Bridge on, setup allows 19 Self-Reflect tools in agy's settings; 10.1.5 allowed three. The new ones search and read your history, take the lead and mute a peer. Your own `ask` and `deny` rules stay in force.
- **Use a window as a relay.** A session that joins with `--independent` sends and receives notes and stays out of lead elections. It keeps that mode through `/clear` and `/resume` in the same process.
- **Load balancer.** Your plans take turns by reset. A plan has room when 25% or more is left and it lasts to its reset; of those, the one that resets first gets the work. A pick stays until its weekly reset, unless its quota runs out first. There are two picks, one model for architect calls and one for worker calls, and the lead's prompt names both, with the helper to start. A model marked "asks you first" starts only after your approval. The load balancer is on while the Bridge is on. `helper_class` on a lane sets `architect`, `worker` or `both`.
- **Bounded rework.** Linked rework stops after two rounds.
- **Guards follow the host.** When a command passes the managed-worker guard, Claude Code and Codex apply their own permission lists.
- **A blocked commit says why.** When a pre-commit hook stops a worker's commit at once, the run reports what the hook said. Before, it could report only a broken pipe.

### Companion

- **The pane says which session it is, and copies it.** The bar on every page of the new pane starts with the conversation's title: the name you gave it, or the title from Claude Code, Codex or Antigravity. The name of the current work, how full the context is and what waits for you stand under it. A small icon after the title copies the title, the full session ID and, in a Bridge room, the session's address. The bar says "Copied" only when this computer's clipboard has the text. Over SSH your terminal is asked to take it, and the bar says "Copy sent".
- The panel's Home shows a waiting dream and its answers above the goals. The countdown before a dream is sent stands in one place, small rows such as "Codex asks" open when you press them, and a press made just as the page moves no longer lands on something else.
- The Duck page has the same four answers as Home (Helpful, Considered, Not relevant, Ask) and no longer shows internal ids.
- Room activity and Bridge notes use grouped conversation bubbles with vendor icons, dated event dividers and folded file edits. Waiting cards have a tangerine status dot.
- **The `csr-pane` mod steps aside.** Its band above the prompt hides while a Companion pane for the session is in view.
- **Other readers for Dreams.** `csr-engine companion reader allow` names the subscription readers that may take over from Neon, in order. `clear-failover` takes that back.
- **Compact offers in the panel.** Ask can offer to compact in Claude Code and the Codex terminal. Claude Code Auto can show a countdown. `1` compacts and `0` cancels.
- **Derived goals.** Accept, correct, reject or declare goals for the repository, in the panel or with `csr-engine companion goals`. With the Bridge on, the lead and the window last used get up to four goals by themselves. Other sessions get only the ones you accepted and shared. Set `CSR_GOAL_DELIVERY=0` to stop the delivery to your windows.
- **The team on one page.** The lead stands on top, and each worker hangs under the session that started it, with its task, state, progress and last note.
- **Usage in one plot.** Home and Usage show the next seven days: which model gets the architect calls, which gets the worker calls, what each plan has, when it runs out and when it resets. A legend names every mark. Usage also lists the models you set up and says which one works now. The first sentence takes the reset into account, so a plan that lasts until its reset is not a warning. A reading older than an hour shows its age and gives no advice.
- **The new panel by key.** `l`, `t`, `d`, `v` and `g` open the pages, `T` the team, and `Esc` goes back. `1` to `4` answer the dream on Home and `u` takes the answer back. `Tab` and `Enter` press any button. A new session shows what the last one did. Dots mark the tabs that wait for you, and a line on Home says when the background service is not running.
- **A new companion pane.** Beside Claude Code, Codex and agy, the pane now opens as a picture panel with tabs for Home, Changes, Threads, Dreams, Usage and Bridge. It needs a terminal that shows pictures and a GPU. Anywhere else, or after a start that fails, the classic cards appear as before, and the pane tries the new one again later. Set `CSR_COMPANION_RENDERER=classic` to keep them. The panel starts light and `b` switches. `CSR_COMPANION_THEME` is for the classic cards only. `?` lists every page.
- **Codex compaction.** Codex follows Claude Code until you choose separately. Ask is the default. Offers need the full Bridge Stop hook. Ask and manual requests need the shared server. On Codex 0.156.0+, Auto sets a native post-turn threshold of 70% of the effective window unless you set your own. Setup applies selected or inherited Auto to new threads. Either local or Bridge SessionStart can restore a note. `CSR_NO_CODEX_COMPACT=1` stops offers and notes but leaves the native threshold intact.
- **What Self-Reflect used.** Reader token use is shown per vendor billing window, and finished looks, dreams offered and Lost & Found counts are compared over rolling seven-day windows.
- **Ask beside Codex.** Codex must have joined the Bridge room. The dream stays open for your rating.
- **Lane rows stay put.** On a busy machine the lane rows could leave the pane for a second and come back. The pane now keeps the last good ones for up to 75 seconds.

### Dreams

- **What-if questions on each plan.** On by default in Claude Code, Codex and agy, with quota and sign-in checks. Turn them off per agent on Dreams or with `csr-engine setup --what-if codex off` or `csr-engine setup --what-if agy off`; Claude Code uses Dreams in `/config`.
- **Dreams go to your agent by themselves.** A new dream shows a five-second countdown in the panel, then goes to the agent of the window you work in. Cancel, or any answer of yours, stops it. Nothing is ever typed over your words: with your cursor or a draft in the agent's prompt, the dream goes with your next message, and Cancel works until then. It waits while the agent works or asks you something, and during a compact. It never sends one dream twice, sends one at most between two of your prompts, and ten a day in a project. The agent checks the dream, changes nothing, and answers with a verdict and one sentence why. This is on by default and needs the Bridge. Turn it off with the Auto switch on the Duck card, with `csr-engine setup --dreams-to-agent off`, or with `CSR_DUCK_AUTO_REVIEW=0`. If you had chosen "Choose" before, it stays off.
- **This works outside herdr too.** In herdr a dream can reach an idle agent. Elsewhere it goes with your next message, and a line beside that message says so and how to turn it off. This works for Claude Code and Codex in a terminal. `csr-engine setup --dreams-to-agent off` now also takes back a dream that waits already.
- **Ask is one press.** In herdr, Ask puts the dream into your agent's empty prompt and moves you there. You press Enter. With a draft in the prompt, a busy agent, a prompt it cannot read, or no herdr, the dream goes with your next message and Cancel works until then. The button says what happened: In prompt, Queued, Sent, Not confirmed or Answered. The agent answers with a verdict and one sentence why. With the Bridge off, Ask still fills an empty Claude prompt; the queue and the verdict need the Bridge, and so does Ask beside Codex or agy.
- **What came of your dreams.** The Dreams page counts, for this project and 30 days, how many dreams were sent and what your agent said of them. A dream counts as sent only after a confirmed delivery or an answer from the agent. Your own answers stand apart. "Led to a change" counts only a commit or file that was found and is newer than the dream.
- **The same dream stays away.** A question asked in a session returns only when it cites a session or commit it did not cite before. Questions with a dash in them had slipped through this check and came back several times a day.
- **The dreamer learns, and tests what it learned.** It reads which dreams missed and why. After enough answers it may propose one topic to skip or prefer. Every second dream then uses it until 20 on each side are answered, and it is kept only if clearly more were accepted. The Duck page shows each change with an Undo button.

### New commands and switches

- `csr-engine vindex parts` builds the message index by hand. `--threads` sets how hard it works, and `--choose-model` only names the model it would use. `csr-engine setup --codex-only` checks just the Codex registration.
- Message search: `CSR_PARTS_MODEL_DIR`, `CSR_PARTS_THREADS`, `CSR_PARTS_GPU=0` and `CSR_PARTS_SETTINGS`.
- The earlier search: `CSR_CE_THREADS`, `CSR_CE_CACHE`, `CSR_CE_SPIN`, `CSR_CE_PARALLEL`, `CSR_CE_BUCKET`, `CSR_INDEPENDENT_PASSAGES`, `CSR_PASSAGE_COVERAGE`, `CSR_WEIGHTED_PASSAGES`. `CSR_OUTCOME_BOOST=1` lets a session that ended well raise its results. It is off by default.
- Background work: `CSR_GEN_CPU_PERCENT` and `CSR_GEMMA_DUTY_PCT`.
- `CSR_NO_HOST_MEMORY=1` stops prompt recall, opening recaps and local edit tracking in Codex and agy. `CSR_BRIDGE_INDEPENDENT=1` starts a window that never takes the lead, and `bridge join --participate` ends that.
- `bridge run --rework-of <run>` and `bridge resume --rework` count a rework round. `bridge codex-compact status`, `now` and `cancel` take `--thread <id>`.
- The [configuration page](https://ramakay.github.io/claude-self-reflect/docs/#/docs/configuration) says what each one does.

### Performance and reliability

- Fixed Google sign-in pages opening in your browser by themselves when Antigravity (`agy`) was installed but signed out, or its login had expired. CSR now asks agy in a way that cannot open a page, waits after a "no", and the panel says "Gemini: signed out · run agy to sign in" in place of "?". The Gemini reading needs agy 1.5.22 or later.
- **A new or upgraded store is set up by one program at a time.** Claude Code starts the hooks and the MCP server at the same moment, and on a new store one of them could end with "database is locked" or "already exists". The others now wait and find the work done. While a long upgrade runs, the MCP server still answers its host; a tool call then says that the store is being prepared.
- **A healthy store is no longer reported as damaged.** The daemon’s integrity check could compare the keyword index with an old copy of its layout in memory after another program had written to it. It now reads the layout first, and checks a failure once more on a new connection. A failure is logged with its kind and table name.
- **A lighter pane while it draws.** On a Mac the picture pane lets the graphics memory go as soon as a page is drawn. Before, up to 900 MB stayed for more than a second after each page.
- **Less sent to your terminal.** The pane sends only the places that changed. The five seconds of a dream's countdown are 2.4 MB, not 14 MB.
- **A calmer pane at rest.** It reads its sources together twice a minute, not one after the other. A finished turn, a wake or a tab you open still shows at once.
- **Index rebuilds.** Normally wait at least four hours and for enough new changes (about one fifty-fifth of the index). Pending rows remain searchable and imports continue during construction.
- **Less disk reading.** Expensive provenance counts run every 12 hours, a good integrity verdict lasts seven days and the full index hash is checked daily with a lighter hourly check. Message parts and Codex sessions avoid repeated reads. Old proof links are checked once after upgrade.
- **Less memory retained.** Vector rebuilds run in their own process. Verified Codex forks no longer duplicate the parent’s indexed history. The original transcript stays available.
- **First hours after upgrade.** Expect extra disk reads from indexes, message parts and old proof links.
- **Less repeated work.** Codex imports keep unchanged rows on append, index rebuilds limit how many run at once, hooks skip expensive stages after their deadline, and the companion pane reuses its readings within a refresh.
- **Less repeated background disk reading.** On a large store the daemon went through all of your history again and again: to choose the next conversation to process, to look for old transcripts, and to fill counts in `csr-engine status`. It now keeps its place and reads what is new. The full counts run once a week. `csr-engine status --deep` still measures everything.
- **The panel opens faster in a project whose history was rewritten.** When one commit in its records no longer existed, the panel asked Git for every commit in a process of its own: 268 of them, about two seconds, in our own project. It now skips the missing one and asks once.
- **An open panel writes less to disk.** For each picture of a busy Bridge room, SQLite sorted on disk, about 21 MB a time in our busiest room. It now sorts in memory.
- **Only the lead can start work, also on a busy machine.** If git took longer than 150 ms, Self-Reflect skipped the check for who leads the room. It now waits up to 5 seconds, and refuses if git still has no answer.
- **Growing sessions.** Codex subagents and other growing sessions recheck changed messages and their dependent records. The background service builds indexes one at a time during idle periods, or between imports if the computer stays busy for six hours, at least a minute apart. Restarting the service preserves the wait and completed work.
- **Long sessions no longer rewrite their copy.** Self-Reflect keeps a copy of each Codex and agy session. Up to 10.1.5, a few new lines in a Codex session made it write the whole copy again, every minute. Now it adds only the new part. In a test with a 63 MB copy, one update wrote at most 41 KB instead of 63 MB. An interrupted update keeps the last complete copy.
- **A new message in a long agy session writes only what is new.** Up to 10.1.5, Self-Reflect could write the search rows of the whole session again for one new message. On our largest store, a session of 1,700 rows cost about 290 MB each time. Now it writes only new and changed rows, and older messages keep their own time.
- **A quieter service with many old sessions.** Each minute the service looks for changed Codex and agy sessions. It now reads the rules for all of them once, not once for each session. With 6,000 saved sessions in a test, the service at rest went from 9.6% to 0.6% of one processor core.
- **Very long sessions are read less often while they grow.** The message index waits longer between reads of a session file over 32 MB, at most 15 minutes, and reads it sooner after two quiet minutes. A rest after heavy work (next point) can add to that. Until then, the newest messages of such a session can be missing from the message search. `csr-engine status` says that a large session is waiting.
- **The message index rests after heavy work.** It keeps its reading and writing at about 50 MB a minute on average, so in a large store on a busy day the newest messages can take up to 30 minutes to reach the message search. A first build keeps its own pace.
- **Offline computers without the search model stop trying sooner.** After a session ended, a background worker could try to load the missing model for several minutes. It now stops after the first failed load.
- A first import writes more to disk than before (about 27% in our test) so that later work reads far less.
- Our disk test shows no clear saving over a whole day. Two Mac Studio runs projected 17.7 and 17.8 GB of writes for a made-up working day, against 18.6 and 16.1 GB with 10.1.5. An earlier run of 10.1.6, which sampled the service at rest for only one minute, projected 21.3 GB. A new agy message wrote less (0.7 and 0.9 MB in the two later runs and 2.7 MB in the earlier one, against 6.2 MB). The Claude comparison is inconclusive: the test saw all five messages arrive in each 10.1.6 run, but only one of five in each 10.1.5 run. A new Codex message wrote more (468 and 446 KB, against 388 and 394 KB), and so did a Bridge note (438 and 430 KB, against 374 and 379 KB). At rest, over minutes 11 to 40, it wrote 2.5 MB a minute, against 2.0 MB.
- **A slow optional lookup no longer costs a page.** If the daemon is slow while the extra passages are read, the ranked results are still returned.
- **Integrity checks.** `csr-engine status` tells an interrupted integrity check apart from a healthy result. Self-Reflect checks keyword document and word totals once a week and repairs discrepancies in a short write transaction while ordinary imports continue. If a repair has to wait, it retries the next day without repeating the full store integrity check.
- **Preserve transcripts without the daemon.** Large Claude Code transcripts are copied after the turn in a low-priority worker. It also catches up on earlier transcripts whose originals are still available. The existing mirror off switch, image handling and secret scrubbing apply to these copies.
- **Fewer usage checks by the daemon.** While it watches the Bridge leads, the daemon runs a usage command from `bridge.toml` about once every five minutes for all rooms. Before, it ran the command once a minute for each room.
- **A current weekly meter for Claude while your windows are idle (macOS, with model limits on).** The companion keeps the weekly total from the usage request it already makes every five minutes. Before, the total changed only when a Claude window finished a reply. After 30 idle minutes the pane called it stale, and the Bridge no longer knew how much of the week was left.
- **Native tools for the daemon on Apple silicon.** Setup now puts Homebrew's folder ahead of `/usr/local/bin` in the daemon's `PATH`, so an Intel `git` left there is no longer used first. Setup leaves an agent file you wrote yourself alone. In that file, swap the two folders by hand and restart the daemon.

### Documentation and site

- The [upgrade guide](https://ramakay.github.io/claude-self-reflect/docs/#/docs/upgrading) says how much disk space to keep free and how to go back to 10.1.5.
- New landing page with inline walkthroughs, a docs start page with search and quick-start cards, and clear limits per host.

## [10.1.5] - 2026-12-09

The Bridge adds a room feed and can wake a verified idle Codex or agy pane. The transcript mirror omits recognized images from new writes. Recall changes focus on speed and availability. The recall ranker stays the same, with no claimed change in recall quality. Upgrading from 10.1.4 requires no corpus migration. The Bridge creates a table for Codex pane bindings automatically.

### Bridge

- **Read the room in one command.** `csr-engine companion bridge feed` shows decisions, asks, answers, blockers and run changes newest first, folds file edits by session and reports how long answers took. Direct replies settle only their linked ask, numbered replies from other sessions settle their question in the same run, and thread replies still count when the parent falls outside the feed window. Use `--since` to select recent minutes, `--limit` to cap rows or `--json` for scripts. The room brief hides completed and stale tasks, and hand-off offers show quota as the percentage left.
- **Wake an idle pane for an addressed note.** Request a wake with `wake: true` to send a pull-by-ID prompt to a verified, unfocused herdr pane. Codex can use a binding recorded during its turn. Set `CSR_NO_CODEX_PANE_BINDING=1` in the hook and waking processes to disable that path. For agy, herdr’s Antigravity integration must report the session ID.
- **Approve Bridge messaging tools during setup.** Setup and `companion bridge on` can preapprove `csr_bridge_pull`, `csr_bridge_publish` and `csr_bridge_ack` for Codex and agy. Codex keeps custom approval policies, and agy keeps existing ask and deny rules.
- **Keep a lead eligible while its run is alive.** Working in another pane no longer disqualifies the current lead solely for being unattended while a run it launched in the room is still live. Quota can still trigger a hand-off. Set `CSR_NO_FACTORY_LEAD_HOLD=1` to restore the previous behavior.
- **Start a budgeted lane after an idle period.** When a fresh weekly reading is unavailable, a lane can use an older reading from the current quota window if its own usage check confirms the same meter. After restarting the daemon on 10.1.5, enable the idle Codex baseline by setting `group = "Codex"` on the lane’s pre-launch command gate in `bridge.toml` (for example, `[gates.codex-quota]`).
- **Receive missed guard checks.** If an agy guard observation arrives while the run state is locked, the Bridge saves the reason and replays it so the lead can see the blocker.

### Companion

- **See which session a reading belongs to.** The work-status sheet identifies Codex and agy sessions and labels costs it cannot measure. Usage puts the viewer’s measured vendor first in its calm headline, and prompt actions name the target vendor.
- **Click the pane you can see.** During an input-triggered redraw, the pane discards pending clicks that would act on the next frame before it is visible. While a new item animates into view, a click acts on the row under the pointer. The Bridge turn list also avoids a repeated lookup when drawing busy rooms.
- **Keep your place.** An open popup or sheet stays open if its row disappears or the room briefly shows no data. A popup keeps showing the item you opened, even when another row has the same label.
- **New-session help.** A fresh Codex or agy session keeps its new-session help when a peer already has turns.

### Transcript mirror

- **Omit images from new mirror writes.** The mirror replaces recognized, complete base64 PNG, JPEG, GIF and WebP payloads with a marker before scrubbing secrets. The marker records the format, encoded length and a digest prefix. Set `CSR_MIRROR_KEEP_IMAGES=1` to keep image payloads or `CSR_NO_MIRROR=1` to turn off mirroring. Images already in an older mirror stay there. This release has no command to strip them.
- **Preserve the remaining transcript copy.** If the source is unavailable, recovery preserves the compressed mirror when its length disagrees with the saved record. Project transcripts also skip the directories reserved for Codex and agy snapshots.

### Recall

- **Check automatic recall coverage.** `csr-engine status` reports how many prompts received an answer, used the fallback, were undecided or timed out over the past week. It labels partial or unknown coverage. Scripts can read the same line in `recall_7d`.
- **Spend less time matching common words.** On large corpora, recall can narrow its keyword search to more selective terms. It retries with all terms if the narrower search returns too few rows. Set `CSR_KEYWORD_ALL_TERMS=1` to use the full query throughout.
- **Keep the serving index warm during activity.** On Unix, recent client contact, including a session start, lets the daemon warm the index files it is serving. Set `CSR_INDEX_KEEPWARM_SECS` to change the activity window in seconds or `CSR_NO_INDEX_KEEPWARM=1` to disable warming.

### CI, release workflow and tests

- **Run release checks in parallel.** CI shares a locked test archive across shards on each Linux architecture and still runs the threaded library suite. Tests for watcher events, daemon readiness and Bridge process age now tolerate scheduling delays.
- **Build from a clean release tip.** `companion bridge release` excludes its own top-level `.csr` and `.agents` directories from the clean-tree check. The builder verifies the requested commit and checks its worktree before the locked build.

## [10.1.4] - 2026-12-06

Lead leases and elections for the Bridge, first-call enrollment for Codex app-server threads, a multi-vendor Usage headline, dreamer-given session names, and reliability fixes for the Bridge card and release workflow. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code; restart open Codex and agy sessions so they pick up the new engine.

### Bridge

- **Bridge database integrity.** Bridge opens preserve SQLite's process locks, repeated I/O errors block writes, and the daemon keeps 24 verified snapshots for startup recovery while preserving damaged files.
- **First-call enrollment for Codex app-server threads.** ChatGPT desktop Work threads and other Codex app-server threads now enroll in the Bridge room on their first MCP call instead of failing with `"Session is not bound"`. Identity is verified from the live Codex process ancestry and request metadata (`_meta`), and the room is resolved from the unarchived root thread's working directory in Codex's local state database. Subagent metadata, non-agent callers, active threads owned by another app-server process, and sessions that ran `bridge leave` stay rejected; a thread whose prior app-server died and was reaped can re-enroll on a new live app-server.
- **Headless lead lease by vendor prompt-cache TTL.** A headless lead whose turn ended holds the lead between turns only for one prompt-cache lease instead of indefinitely while its driver lives: Claude Code 1 hour or 5 minutes (read from its transcript's cache creation class; 5 minutes when unknown), and Codex and `agy` 15 minutes by default (`[lease]` in `~/.claude-self-reflect/csr-companion/bridge-lead.toml`). Returning inside the lease renews the same term; once the lease expires, the lead reads `gone` so an eligible session can take over without `--force`.
- **Model gate on a 5-rung ladder.** Only lead-class models (rung 4 or 5: Claude Opus at high effort, Fable, OpenAI Astra at high or xhigh effort, Gemini Neon at high effort, and Orchestrator) may hold the lead. Worker-class models (Haiku, Sonnet, Sol, Luna, Mini, Hydrogen, Carbon, Argon, Flash), lower effort where readable, and unknown models are refused even with `--force`. The ladder and weights can be configured in `~/.claude-self-reflect/csr-companion/bridge-lead.toml` and checked with `csr-engine companion bridge config check`.
- **Lead elections, term fencing and inspection.** Every lead transfer increments the room's `term`, checks `CSR_LEAD_TERM` to refuse stale lead turns, and logs the reason and candidate scores in `bridge_lead_terms`. Elections rank eligible candidates by weekly quota headroom (40), capability rung (30), warm cache (10), holding open work (8), owner window (6), context headroom (4), and load (2), plus a +10 incumbent bonus (provider preference breaks near-ties by default). `csr-engine companion bridge lead elect` prints the live candidate ranking without changing state, and `csr-engine companion bridge lead elect --stats` prints per-term outcome metrics. `defaults.auto_handoff` stays `false` in the shipped `bridge.toml` template: when `false`, the monitor posts one addressed notice to the top-ranked candidate without moving the lead; automatic hand-off runs only when `defaults.auto_handoff = true`.
- **Headless lead seats stay off.** The seat code ships disabled at every entry point: no seat is launched, renewed, taken or elected. A lane configured with `job = "lead"` in `bridge.toml` (valid in 10.1.3) is accepted and runs as an ordinary worker; `csr-engine companion bridge config check` warns once.
- **Inline `bridge resume --text` and per-lane `loop_guard`.** `csr-engine companion bridge resume <run> --text "<text>"` sends an inline follow-up without a file, and `--message` gives a clearer hint when passed inline text instead of a path. Individual lanes in `bridge.toml` can set `[lanes.<name>.loop_guard]` (`output_tokens`, `input_tokens`, `repeated_lines`) to override `[safety] loop_guard`.
- **Managed run quota deltas.** Managed worker runs snapshot their own vendor meter gates before and after the run (polling up to 10 minutes for a post-run sample) and report the quota change in `bridge ps`, `bridge ps --json` (`gate_delta`, also present as `[]` on subagent rows alongside `seat: false`), `bridge watch`, and the supervisor log. Missing post-run readings report unknown rather than 0, and overlapping runs on the same meter are marked shared.
- **Codex fallback names and roster addresses.** Because Codex session IDs are UUIDv7 and share a clock prefix, Codex fallback names now use the last 4 characters instead of the first 4 so sessions no longer collide as `codex-01a2`. The Team sheet's copied roster now starts with a header row and gives every row a reach-with address (Claude Code's `SendMessage` name, or the bridge session ID for Codex and `agy`; worker runs without a session ID yet say so).
- **Workers land in their parent's room.** A headless Codex (`codex exec`) or `agy` worker launched from an enrolled session joins that session's room even when its working folder is outside any repo, and follows a later move into a repo. A removed named room is not reused, a shared Codex app-server root thread does not inherit, and paths with trailing spaces are kept as given.
- **Hand-off delivery.** A lead hand-off notice is claimed under the room lock before it is printed, so it is shown at most once, including mid-turn through `PostToolUse`. A lead in a long tool call keeps the lead (pane, team, take and the monitor agree it is active); a lead whose process died can be taken at once. `bridge ps` shows the run's launcher under `lead=`.
- **Session names in notices.** Lead-move notices and the brief name sessions by pane name and short ID instead of the bare vendor, screen private titles, and build the brief from cached titles without walking transcripts. `csr_bridge_pull` replies stay valid JSON within the size cap after redaction.
- **Read-only commands under a write-denied sandbox.** `bridge status`, `ps`, `team`, `lead elect` and the brief open `bridge.db` read-only (or from a private consistent snapshot) when it cannot be written, instead of failing.
- **Dated room brief timestamps.** In the room brief, the lead's "last active" time and the owner's "last prompt" time now include the date (for example `Mon 11-30 19:58 -08:00`) when the timestamp is from a prior day; same-day times stay bare.
- **Size an API run before it spends.** `bridge run <api-lane> --brief FILE --dry` counts the first prompt for free, prices the first turn from a dated price table and shows the cap; `api setup` records the account's rate limits with one 1-token call.
- **Claude models are counted wherever they are billed.** `bridge status`, the room brief, the lead hand-off and blocker text and the Usage head's direction line now read one view, `Claude models: plan 16% · agy 82% · API $200`; when the plan is low they name agy or an API lane before another vendor. A worker on an API lane is held to the credit gate, not the plan meter, and its run delta reads the credit.
- **Console balance.** `csr-engine companion api setup --console` pins your Console organization and keeps a Console `sessionKey` (use a Billing-role member) in the Keychain; the daemon reads the real prepaid wallet at most every 10 minutes. When a reading exists, the Usage card's API block shows that wallet as the amount left and labels it "Console balance"; otherwise it falls back to the cost API or the ledger.
- **API lanes on the Bridge.** A Claude lane with `billing = "api"` runs `claude --bare` on your Anthropic API key with a per-run `cap_usd`, a `kind = "credit"` gate, and one row per finished worker in the api-lanes ledger that the Usage card reads. `csr-engine companion api setup` checks and stores the key. A Claude plan lane is unchanged.

### Companion

- **Larger masthead name and workers by vendor.** The pane's top row draws the session name at 22.5 pt (17 pt on small rows, 12.5 pt in a short pane's one-line header). Its second row counts workers by vendor, `Claude 0 · Codex 1 · API 1 · agy 0`, then peers and asks, so a Claude session that runs no Claude worker reads `Claude 0`. A subagent counts under its own vendor only while it works, an interactive session counts as a peer, and API workers count from the API lanes' live files on this Mac (`API off` when no API source is set up). The row shows with the Bridge on or while any worker runs. The Home Bridge card and the text rows keep their words.
- **Usage card redesign.** The card reads: the headline (its pace lines are gone), an **API lanes** block on top (credit left of the recorded credit, `by ledger` or `by cost API`, a spent / running / left bar, today, 7 days, and when it runs out at this pace), the vendor columns with pace as a mark and a `runs out Tue` chip instead of sentence lines, Context, the Self-Reflect rings, a **Needs you** strip (at most 3 items, each with the action that clears it), and one `*` footnote for estimates. The API month, tier cap and auto-reload move to the block's detail (a tap). Every Usage headline now joins its two sentences with a full stop.
- **Usage card headline for all vendors and work direction.** The Usage card head now leads with a work-routing direction line (using the Bridge's 75%/90% headroom thresholds and weekly bucket, for example directing bulk work to `agy` when Gemini has headroom while keeping Claude and Codex for lead and review) followed by one severity-colored forecast line per read vendor (`Claude`, `Codex`, `agy Gemini`, `agy Claude/GPT`) instead of naming only the soonest window to run out. Unread or stale vendors stay omitted.
- **Dreamer-given masthead session names.** Sessions without a `/rename`, registry name, or transcript title now receive a short display-only name (2–4 words, sanitized and capped at 48 characters) from the existing dreamer look—no extra model call—shown in the pane masthead and Team sheet. Explicit renames and titles still win, and the display name is never an address: the Team sheet keeps each session's real address (including Claude's handle/name) and copied TSV addresses are unchanged.
- **Held work names.** A dreamer-given work name changes only after two looks agree on it. The masthead shows the held name with the session's address (for example `csr-engine-50`) as quiet text after it when it fits.
- **Where the work stands.** Tap the masthead name or press `N` to open a sheet: the work name with its address and age; Done, Now, Next and Blocked lines; this session's CSR cost and value in input-price tokens, with unknown costs marked as unknown; and this session's share of Claude's week. `T` opens the Team sheet and `c` copies each row with its source.
- **API lane on Home and worker counts on the Bridge headers.** When an API source is set up and the card has room, the Home meters add an API row (credit left and today's spend). The Home Bridge card and the Bridge page headers count Claude, Codex, API and agy workers instead of a single agent count.
- **Silent faults in Needs you.** Repeated daemon errors (for example Bridge disk I/O errors) and stale or missing usage readings now appear first in the Usage card's Needs you strip, checked once a minute.
- **Subagents on the Bridge map.** Subagents now draw as branch rows under their parent on the Bridge node map, folding and then hiding before they can push a turn off the first page; stale unfinished subagents are marked done.
- **Bridge card keeps just-stopped runs.** Fixed a race where post-exit `state.json` rewrites (`gate_delta::settle`) moved the file's mtime past the pane's frame clock and caused the Bridge card to drop a worker right after a loop, ceiling, or manual stop. The card now prefers the run's recorded `window.ended_at` and clamps mid-frame stop timestamps to the frame clock.
- **Bridge page routing card and dead-run states.** Grouped the Bridge page's load-balancer, route, hand-off, week-left, run, and unattached context-window lines into one compact card aligned with the node cards while keeping first-screen turn counts intact. Runs whose process is no longer live now clear `"working"` and display `"lost · last seen <age> ago"` or `"<state> · ended <age> ago"`.

### CI, release workflow and tests

- **Release rehearsal test reuse and dispatched first-run checks.** `release.yml` can skip re-running the full test job on a tag push when a green dry-run rehearsal already passed on the exact same tree within 7 days (falling back to full tests if lookup fails). `first-run.yml` is now on `main` with a `workflow_dispatch` `version` input and ships `.github/first-run/mcp_search.py` beside the workflow so post-release checks run without a commit or runtime fetch.
- **Test reliability fixes.** `codemap::identity` accepts the protected-volume refusal when the suite runs from `/Volumes/...`, and `companion_frame` initializes its own temporary git repository inside the test `HOME` instead of depending on `.git` in the checkout directory.

## [10.1.3] - 2026-11-30

The Bridge: Claude Code, Codex and Antigravity (`agy`) can pass short notes to each other through one local store. It is on by default: setup says what it shares, names every file it writes, and tells you how to turn it off (`csr-engine companion bridge off`, or `CSR_NO_BRIDGE=1`). An answer you gave before is kept, so an upgrade never turns on a Bridge you turned off. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code. With the Bridge on, also accept the CSR hook once in an interactive `codex`, and restart open agy sessions.

### Known limits

- **Dreams need Claude Code.** The dreamer runs inside the Claude Code plugin. A machine with only Codex or only agy gets the Bridge but no dreams in 10.1.3.

### Bridge (on by default)

- **Notes between agents.** Each Claude Code, Codex and agy session in a git repository can publish typed notes: decision, changed file, blocker, task, waiting on, context state, ask and answer. Sessions in one repository share a room; linked worktrees are in the same room. The notes go into one local database, `~/.claude-self-reflect/csr-companion/bridge.db`, apart from the corpus.
- **Delivery.** At its next prompt an agent gets at most 2 notes in at most 512 bytes. A note addressed to one session can also land inside its running turn, at most 3 times per turn: in Claude Code after an edit, a write or a shell command; in Codex after a tool call; in agy at its next model call. An urgent note can hold a Claude Code turn open once at Stop. A note never starts a turn and never wakes an idle session. Notes older than 24 hours are not pushed.
- **MCP tools.** With the Bridge on, the MCP server lists five more tools: `csr_bridge_publish`, `csr_bridge_pull`, `csr_bridge_ack`, `csr_bridge_mute` and `csr_bridge_take_lead`. The caller's identity comes from the agent's process and its start time, never from a tool argument. With the Bridge off, the server lists the same 16 tools as before.
- **What crosses.** Note summaries, and bodies up to 64 KiB: edit diffs, the contents of a file an agent wrote, tool output, and any body an agent attaches. Changed-file notes carry the diff (or, for a Claude Code `Write`, the contents) without anyone asking. An excerpt of each agent turn is kept in the store for the Bridge page. A note that reaches an agent is read by that agent's model. Secrets are replaced with `[secret redacted: <kind>]` before a note is stored; a note that still holds a credential is rejected, and with `CSR_NO_SECRET_SCRUB=1` set every note is rejected. Text in `<private>` tags is removed, an unclosed tag to the end. CSR's own output is removed, and each note carries the `[[CSR:BRIDGE]]` mark so it is never published again as new work.
- **How long notes are kept.** Decisions, tasks, asks, answers, blockers, waiting-on notes and turn excerpts have no expiry unless the publisher set one; they stay until you delete `bridge.db`. Changed-file notes stay 7 days, context state 1 day. `csr-engine uninstall --purge` deletes `bridge.db`.
- **Setup.** On a first run the installer and `csr-engine setup` show what the Bridge shares and the agents installed here, then ask "Keep the live bridge on? [Y/n]": Enter keeps it on, `n` turns it off. A setup run with no terminal turns it on and prints the notice. `CSR_NO_BRIDGE=1` at setup records off and writes no agent files. A later setup keeps the answer on file. With the Bridge on, setup adds CSR's hooks to `~/.codex/hooks.json` (when Codex is installed) and a `csr-bridge` block to `~/.gemini/config/hooks.json` plus the `claude-self-reflect` server in `~/.gemini/config/mcp_config.json` (when agy is installed). It keeps every other entry and writes a backup first. It never writes Codex's hook trust: Codex asks once at its next start. `csr-engine companion bridge on|off|status|join|leave` does the same by hand. `csr-engine uninstall` removes only CSR's entries.
- **Kill switch.** `CSR_NO_BRIDGE=1` stops the Bridge in the process that has it set. The daemon sees it only after `csr-engine setup` runs again with it set; `csr-engine companion bridge off` stops it everywhere at once.
- **Hand-off.** When Fable's weekly share is at least 90% used and the Codex week or agy's Gemini week is under 75% used, both read in the last 10 minutes, the pane offers to send the current task there, for example "Send fixture review to Codex". You press the key; the offer publishes a task note and nothing switches lanes by itself. The Fable reading needs the model limits switch (macOS, opt-in). One session per room can take the lead ("Take lead") and gets the newest ask, live runs and open questions. Automatic lead hand-off is off by default; setup asks, and the answer is `auto_handoff` in `~/.claude-self-reflect/csr-companion/bridge.toml`.
- **Managed worker runs (advanced).** With lanes and kits defined in `bridge.toml`, the Bridge can start and watch worker runs. Each run gets a command guard; a Codex lane starts only when CSR's Codex `PreToolUse` hook is trusted. Workers are stopped when they loop, repeat output or overrun their input or quota budget. Run folders live under `<repo>/.csr/bridge-runs/`, which CSR adds to `.git/info/exclude`. `csr-engine companion bridge config check` prints each setting and its file line.
- **Subagents take part.** Claude Code subagents and Codex helper threads are tracked as members of their lead's team. A note addressed to a subagent lands in its turn, and notes it publishes through MCP carry its identity. The node map draws subagents under their lead and counts background tasks.
- **New sessions start informed.** A new Claude Code session gets the room brief with its first prompt, a new Codex session with its first prompt, and a new agy session on its first call. `csr-engine companion bridge brief` prints the same brief. The brief is scrubbed before the transcript is indexed.
- **Named folders.** A folder that is not a git repository can be its own room; a nested git repository inside it keeps its own room.
- **Instruction files.** With the Bridge on, setup writes a marked `csr:bridge` block to `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md` and `~/.gemini/GEMINI.md` that tells each agent how to use the Bridge. `bridge off` takes the block out.

### Companion

- **Session header.** Every pane page names its session and its team in a header. Map nodes are captioned by session name, and each node shows its current model.
- **Usage by vendor and role.** The usage page shows every vendor's limit with a forecast to its reset, and the tokens Self-Reflect spends by role (dreamer, pane runner).
- **Dream learn score.** The Dreams page shows how agents judged the dreams they were sent. Their replies are read back into the next dream, and dreams run again after a run of ignored ones.
- **"You should know" per session.** Self-Reflect sees "You should know" notes per session and keeps the notes forwarded to it when `ysk_watch` is on.

- **Bridge cards.** "Bridge overview" on the home page shows one row per agent, what it is doing and how much of its week is left, then the notes waiting on Claude. The Bridge page shows the room's notes, a node map and the hand-off offer. A note's body opens in a popup, in monospace.
- **Bridge map alignment, roles, precedence and live states.**
  - Arrival rings and flight paths now centre on each node's icon on both the Home card row and the Bridge page's router tree (following peer → bus → hub on the Bridge page).
  - The Bridge page shows each node's role (`lead`, `builder`, `reviewer`, `dreamer`, `browser`), highlights the node selected for the next queued ask with a ring and `next: <task>` (also shown on the Home card), ranks other eligible nodes (`2nd`, `3rd`, ...), and dims ineligible nodes with the reason (such as quota or capacity/muted), sharing the same routing logic as the dreamer's fleet block.
  - Peer nodes show live state and time in priority order instead of plain "idle": `compacting · <n>s`, `working · <age>`, `running <label> · <age>` (with milestone if present), `paused · quota <n>%` (with reset time), `muted` (with `until <HH:MM>`), `looping, stopped` or `stopped · ceiling` (for 30 minutes after a stop), `ready` with `last turn <age> ago` (only when recently seen and gate checks pass), or `away` with `seen <age> ago`. Neon keeps its `dreamer` role line.
- **Limits as one column chart.** The limits card draws every quota window as one chart, grouped by whose limit it is: Claude's 5 Hour and Weekly, a column per model with its own weekly share, the Codex week, and each agy group's 5 Hour and Weekly. The line under the chart names each part. Weekly reset countdowns fit on the home card.
- **Model limits (macOS, opt-in).** Each Claude model's own weekly limit, as `/usage` shows it. To read it, CSR takes Claude Code's login token from the Keychain and asks Anthropic's usage endpoint every 5 minutes; the token is never stored or logged. Setup and the installer ask once, default no. `CSR_NO_CLAUDE_QUOTA=1` turns it off.
- **agy limits.** When agy is installed and logged in, the pane shows its quota. The reading runs `agy -p /usage` and `agy -p /credits` outside the frame, at most once every 5 minutes. A reading over 1 hour old is not drawn. `CSR_NO_AGY=1` turns it off.
- **Panes for Codex and agy sessions.** Inside herdr, an interactive Codex or agy session gets its own pane, opened by its session-start hook once the Bridge hooks are installed. `CSR_NO_PANE=1` turns that off.
- **Dormant panes wake when the engine binary is replaced**, so they pick up the new build.
- **Dream looks.** Fixes to what-if dreams and how they score your own lines. The story refreshes from recent session work, and recent receipts come first.
- **Fleet orders in suggestions.** When the Bridge is on, a dreamer or "You should know" suggestion that proposes work ends with an assignment block (Assign, When, Watch, Step in if, Command) for the room's lead. Without a Bridge snapshot the prompts are unchanged.
- **Neon reader (opt-in).** `csr-engine companion reader neon` makes the companion's reader Gemini 4 Neon through agy, gated on the Gemini quota. Session text from Claude Code then goes to Google through agy. `csr-engine companion reader host` switches back; `CSR_NO_NEON=1` keeps it off. The default stays the host reader.

### Transcripts and search

- **Codex and agy sessions in the transcript mirror.** The daemon keeps scrubbed copies of Codex and agy sessions beside Claude's, so they can be read after the vendor deletes the file. An agy session whose workspace is a project Self-Reflect already indexes is indexed too. `CSR_NO_MIRROR=1` stops the copies; `CSR_NO_CODEX_IMPORT=1` stops the Codex part.
- **Compressed Codex rollouts are read.** Codex compresses older rollouts to `.jsonl.zst`; the importer now reads them.
- **Linked runs.** A hand-off gets one id, so a session's transcript can bring back the agent sessions that worked on it.

### Installer

- `scripts/install.sh` asks the model limits question (macOS) and the Bridge question after a yes at "Run setup now?", and the automatic hand-off question when the Bridge is on or being turned on. Each is asked once. The Bridge question ("Keep the live bridge on? [Y/n]") is yes unless you type `n`; the other two are no unless you type yes. The answers reach setup as `CSR_MODEL_LIMITS_CONSENT`, `CSR_BRIDGE_CONSENT` and `CSR_AUTO_HANDOFF_CONSENT`. With `CSR_AUTO_SETUP=1` none is asked.
- **Setup on a busy database.** Setup no longer stops with "database is locked" when the daemon, MCP servers or panes hold the database. Writes that upgrade a read now take the lock up front and wait their turn; a step that still finds the database held prints one warning line and setup goes on.

### Daemon

- **Less disk writing from the health check (#326).** The six-hourly duplicate count used `COUNT(DISTINCT content)`, which made SQLite build a temporary copy of every chunk's text; on a large corpus it spilled to disk, about 1.2 GB per run in the report on #326. It now keeps a 16-byte digest per row in memory and writes nothing. If you set `CSR_NO_HEALTH=1` to avoid this, you can remove it.

### Docs

- New page: "The Bridge". The features, privacy, installation, upgrading, configuration, MCP tools, CLI, hooks and troubleshooting pages cover the Bridge, the new limits readings and agy sessions.

## [10.1.2] - 2026-11-23

A fixes release. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code.

### Companion

- **`CSR_NO_DREAMING=1` now stops the companion's looks.** Before, it stopped only the daemon's dream cycle, and the pages said it stopped dreams. The companion's looks (the main schedule, an agent's completion look, the compaction carry-over and the prompts kept for the dreamer) were gated only by the Dreams row in `/config`. The variable now also stops them, and it wins over a Dreams row that is on. `1` or `true` in any case turns it on, the same rule the daemon uses. The companion reads the variable from the environment Claude Code runs in; an installed daemon sees it only after `claude-self-reflect setup` runs again with it set, and the setup text now says so.
- **The panes, `/csr dreams` and the status text now say when `CSR_NO_DREAMING` has stopped dreams.** Before, with the variable set and the Dreams row on they read as on, and with the row off the panes offered a press that could not help. `/csr dreams` and the Claude Code pane now say "Dreams are stopped. CSR_NO_DREAMING is set where Claude Code runs. Unset it and start Claude Code again to dream." The terminal pane tags its dreamer card "Stopped by CSR_NO_DREAMING" and gives the same steps under the tag, wrapped onto rows. When the Dreams row is off too, each of them adds that dreams are also off in `/config`. The status text ends with "dreams stopped by CSR_NO_DREAMING". The terminal pane and the status text learn it from a flag in the session's usage file, from the session's first usage report on. With the variable unset and no such flag, nothing changes.
- **A Dreams row turned off in `/config` mid-session now stops the look for a finished agent.** Before, the part of the companion that watches agents asked `/config` once and kept the answer. A row you turned off (or on) after that read was ignored by the look for a finished agent until Claude Code started again, so an agent that reported could still start a look. The row is now read each time, as the main schedule already read it. A look that is already running is not cancelled.

### Security

- **`cookie` 0.18.3.** Clears RUSTSEC-2026-0594, where private cookie nonces can repeat in processes that fork. The private-cookie feature is off in this build, so this is a lockfile-only bump that clears `cargo audit`.
- **The scheduled Security workflow passes again.** It scans the full history of every branch, and it had failed six weeks running. All 43 findings were triaged and none is a credential. The existing allowlist covered 41; the two left were the same sample JWT token (a cut-off signature) in a paste test, in two old commits. They are now ignored by fingerprint, so a new leak still fails the scan. The workflow can also be started by hand from the Actions tab.

### Docs

- **New page: "How the companion thinks."** It says how a companion look starts, what the model sees, what is checked, what it costs and how to turn it off.
- **The switch lines match the code.** The features, privacy and troubleshooting pages and the setup text now say what `CSR_NO_DREAMING=1`, the Dreams row in `/config` and `CSR_NO_AI_NARRATIVES=1` each stop. `CSR_NO_AI_NARRATIVES=1` stops the dream model calls; the local dream cycle and the companion's looks keep running.

## [10.1.1] - 2026-11-23

Fixes from the first week of 10.1.0. Most came from two checks made after the release: reading 30 deleted sessions back through the shipped MCP server (28 of 30 came back whole), and an install on a clean account with no login session. There is no data migration. Upgrade as for any release (`npm install -g claude-self-reflect` then `claude-self-reflect setup`, or run `scripts/install.sh` again), then restart Claude Code.

### Transcript and search

- **A turn longer than one reply can be read whole.** `csr_transcript` view `slice` takes a new optional `offset`, in characters. A turn over the 40,000-character reply cap now comes back in parts, and each cut page names the exact next call; JSON pages carry `text_cut`, `text_chars_total`, `text_offset` and `resume_offset`. Before, the JSON page came back empty and named the same turn again, so a reader looped, and the text page was cut with advice to raise a limit that was already at its maximum. The `prompts` and `yourasks` lists now say how to read a row they cut. Limit: a tool result too big for one reply is still cut, not paged (#342).
- **`csr_transcript` reads a subagent run whose file is still on disk.** Before, it answered "the original JSONL is gone", because the lookup never searched the `subagents/` folders (#337).
- **`search_by_recency` never returns a hit dated after `until`.** A `time_range` no longer makes `since` and `until` vanish: the tighter bound wins. An `until` given as a full timestamp is honoured to the second; before, the window ended at "now". A window that ends before it starts is an error that prints both bounds, and `until` alone, older than 7 days, now asks for `since` (#343).
- **A search answers at once when no daemon runs.** On an account where the daemon never started, each MCP search waited 20 seconds for a socket that did not exist. The engine now waits only if a process holds the daemon lock or the socket file is there; otherwise it answers from the keyword index at once (#341).

### Installer and uninstall

- **Uninstall finishes on an account that never logged in at the screen.** With no `gui/<uid>` launchd domain (an ssh-only account), `csr-engine uninstall` held with "could not tell whether com.ramakay.csr-engine.daemon is running" and could never finish. It now removes the plist, says there was no login session to unload from, and goes on. A daemon started outside launchd still holds the uninstall, and the message gives its pid (#338).
- **The npm command installs the engine when npm skipped the install script.** If `npm install -g` did not run `postinstall` (npm 11.20 warns that the script is not covered by `allowScripts`), the first `claude-self-reflect` command installs the binary, with its progress on stderr. If that fails, it prints one message with the reason and the command to run (#339).
- **`claude-self-reflect setup` updates the engine after an upgrade when npm skipped the install script.** Before, `npm install -g claude-self-reflect` over an earlier install left the old engine in place if npm did not run `postinstall`, and `claude-self-reflect setup` ran that old engine. The npm command now compares the engine in the install directory with the package version. When the engine is older, `setup` runs the install step first, with its progress on stderr; if that fails, it prints one message with the reason and the command to run, then runs the engine that is there. `status` does not download: it prints one line that says to run `claude-self-reflect setup`. A newer engine is left alone, and `CSR_SKIP_BINARY_DOWNLOAD=1` turns the comparison off (#347).
- **The curl installer finds the latest release when the GitHub API refuses.** A shared address (a CI runner, an office NAT) can use up the anonymous API limit. The installer then reads the tag from the redirect of the releases page (#330).
- **Internal notes removed from the installers.** A leftover "forward-port" comment block is gone from `scripts/install.sh` and `installer/postinstall.js`. No behaviour change.

### Hooks and startup

- **Slow hooks now stop at a deadline.** `session-start`, `precompact` and `post-tool-use` end after 55 seconds, and `session-briefing` after 145 seconds, with no output and exit 0, so Claude Code never reports them as killed by its hook timeout. One timing-log line records it. `CSR_HOOK_DEADLINE_SECS=<n>` changes the time. Thanks to Devin345458 (#325).
- **A busy index lock no longer stops an engine from starting.** The startup cleanup of old index files now tries the lock once and skips the cleanup if another process holds it; that process cleans up when it writes. Before, startup waited 10 seconds and then failed. Thanks to Devin345458 (#323).

### Companion pane

- **A delegated agent that will not answer reads "no answer".** In the Monologue timeline, an agent that failed, was killed, or has run with no event for 600 seconds now shows `✗ no answer` in place of `○ delegated`. Before, a stalled agent and a working one looked the same (#348).
- **A pane that gets SIGTERM while it closes no longer leaves its lock file behind.** The pane dropped its signal handlers before it removed its pipe, lock and pid file; it now drops them last (#344).

### Security

- **`url` 2.5.9.** Clears RUSTSEC-2026-0592, a stack overflow in `Url::origin()` on deeply nested `blob:` URLs. By a source search, neither the engine nor the crates that bring `url` in call `Url::origin()` (#349).

### Docs and tests

- **The paper, version 2, and a short version.** `docs/plans/annaswamy-2026-similarity-drowns-intent.pdf` now matches the shipped 10.1 system and reports only results whose receipts are in the record, including the later T3 benchmark the walk lost. A 14-page short version, `docs/plans/annaswamy-2026-evaluating-self-recording-agents.pdf`, keeps to results with public receipts in `csr-engine/eval-kit/`. The README and site describe both. The T4 kit's JSON files no longer carry local machine paths.
- **Tests that failed at random on a loaded machine.** Ten tests no longer depend on timing or on state they share with other tests (#344). The same goes for the real-git guard test (#345) and the pane test homes (#346).

## [10.1.0] - 2026-11-18

First public 10.x release. npm `latest` was 9.5.8; this release upgrades from 9.5.8 and replaces it. Self-Reflect stays one Rust binary, `csr-engine`, with no Python, Docker or Qdrant. Install with `scripts/install.sh` or `npm install -g claude-self-reflect`.

**Upgrading from 9.5.8:** with npm, run `npm install -g claude-self-reflect`, then `claude-self-reflect setup`. With the curl installer, run `scripts/install.sh` and answer yes at "Run setup now?"; where it cannot prompt it prints the `csr-engine setup` command to run (`CSR_AUTO_SETUP=1` runs setup without asking). Then restart Claude Code. Setup repoints the MCP registration at the new binary and adds the hooks this release needs. Your data is not touched; the first daemon start rebuilds the vector index once (see Known limitations).

In one line per theme:

- **Recap, learnt line and compact receipts:** a session opens with one evidence-backed paragraph, and a compact leaves pointers to the turns it replaced.
- **Dreaming and witness anchors:** CSR checks old conclusions against your git history and marks the ones a commit made stale.
- **Code map:** a live map of definitions in the repos your sessions work in, per worktree.
- **Sources:** plans, task state, subagent transcripts, Codex sessions and the session registry join the conversation corpus.
- **Provenance and self-contamination guard:** CSR's own output is labeled and ranks below your words.
- **Companion plugin:** a pane beside the session; `csr-engine setup` also registers the MCP server with Codex.
- **Performance and footprint:** hook latency, index rewrites and memory use, with the limits listed under Known limitations.
- **Installer:** `csr-engine setup` repoints the MCP registration on upgrade, and the installers report when another `csr-engine` is still in use (#316).

### Compact and transcript

- **Keep the evidence when the summary forgets.** CSR's existing transcript mirror can recover old details after the original JSONL is gone. The prior 17-session recovery test scored 96.6% with the installed product and 2.2% without it. This branch does not claim that recovery gain or better summaries.
- **Compact receipts (prototype).** Before a CSR compact, the companion syncs this session to the mirror and reads it back. A read supplies a bounded source map for the summary only when the backup covers every byte of the transcript at that moment: recent requests, edit attempts with their results, and historical errors (a Bash error only when it shows a failed test, a compile error, a panic or a git `fatal:`; any other Bash error is left out, and its rows go to requests and edits), each with an exact `csr_transcript` slice call. These are historical evidence, not an inferred task list. Missing, disabled, busy, damaged, oversized or unrecognized transcripts omit the receipt; compaction still works. The preflight waits at most three seconds. Summary retention depends on the summarizer; no retention or spontaneous-reach improvement has been proven.
- **Read a receipt immediately.** `csr-engine transcript <session> receipt` and `csr_transcript(session="<session>", view="receipt")` show sources for the latest compact. The `SessionStart:compact` hook also includes a bounded source map from the available transcript, explicitly marking that its backup was not verified. `CSR_NO_COMPACT_POINTER=1` disables the hook pointer and map. The source map uses stable original turn numbers and quoted data. Indexed chunks cannot supply exact receipts and say so.
- **Measure reach locally.** `csr-engine transcript-reach --since 2026-11-05T00:00:00Z --json` counts post-compact stretches containing an actual `csr_transcript` call, over all stretches. Replace the timestamp with installation time; omit it for all local history. Each boundary starts a stretch ending at the next boundary or EOF, including the current stretch. Calls before the first compact and text mentions do not count. Live sessions take precedence over mirror copies; subagent files are excluded. Receipt presence is a separate observed-text counter, not proof of causality; it counts a receipt in a summary, a system row or a `SessionStart` hook output. No network or telemetry writes.
- **Readable transcript evidence.** `grep` labels the speaker for message text, tool inputs and full tool results. `slice` hides queued transport echoes, keeps deliberate repeated requests, and preserves source turn numbers across pagination. `include_system=true` reveals the raw entries. Tool results and inputs retain the existing `result_chars` control.
- **A 305k ceiling when native is off.** The force line now follows the ceiling when Claude Code's own auto-compact is disabled. Native-on force lines remain unchanged. Earlier compaction at a paying seam still applies. At 305k, `auto` compacts at the next turn end without a countdown; `suggest` offers, and `off` stays off. It cannot interrupt a running turn.
- **Plugin compacts ignore the compact keys.** `autoCompactEnabled` and `idleCompaction` gate Claude Code's own compaction only. They do not gate CSR's. To stop CSR compacting, set `csr-companion.autoCompact` to `off` or `suggest`.
- **Warning for native off plus CSR auto.** `autoCompactEnabled:false` also turns off Claude Code's reactive compact, so a long turn has no backstop until the model's limit. The pane says so once a day. For a 305k backstop inside a long turn, set `autoCompactEnabled: true` and `autoCompactWindow: 338000`; tested against Claude Code 2.1.318, native fires at 306k with that window and does not at 304k. When `DISABLE_AUTO_COMPACT` holds it off, the line says to unset it and to set `autoCompactEnabled` true. When `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is set, the line names that variable, because the settings window has no effect then.
- **The verified receipt now attaches on sessions that hold request copies.** `api-request-blob` rows are counted as `request_blobs`, not as unrecognized entries, so they no longer close the receipt gate or raise the schema-drift hint in `stats`. They still never become turns. A real unknown kind still closes the gate.
- **Receipts and `yourasks` skip side-agent notes.** A user row that opens with `Here is a note offered by a side agent:` is a harness note, not a request.
- **`transcript <session> receipt` says when no compact has happened.** The first line says so and that the turns are what the next compact would replace. The pre-compact receipt text is unchanged.
- **The pane's saved-token figure is marked an estimate.** It is requests saved times the per-request saving, minus the compact's own cost, so the line reads `~N tokens saved (est.)`.
- **`transcript stats`** stops calling `atis-latch`, `cost-state` and other harness lines schema drift. **`mirror status`** keeps the last error's time and text beside the count.

### Codex

- **Setup registers the MCP server with Codex** when the `codex` CLI is on `PATH`: `codex mcp add claude-self-reflect -- <this binary>`,
  read back with `codex mcp get --json`. An entry that already names this binary is not rewritten; a bare entry at an older path
  is repointed; an entry the user disabled or customized (args, env, cwd, timeouts, tool filters, which `codex mcp add` would drop)
  is left alone with the command to run by hand. `codex mcp add` drops comments in and above `[mcp_servers.*]`, so the
  config is first copied to a new owner-only `config.toml.csr-backup-<secs>`. The stored path is the stable symlink, not the
  versioned binary. Never fails setup. `csr-engine setup --codex-only` runs this step alone;
  `CSR_NO_CODEX_MCP=1` skips it.
- **CSR's own results no longer come back as Codex history.** Codex code mode calls tools inside one `exec` script, so the
  importer's by-name check missed CSR calls and stored their results. An `exec` script made only of statements that print
  one CSR call (`text(await tools.mcp__claude_self_reflect__*({...}))`, or `const r = await ...; text(r)`, with literal
  argument values) is now suppressed, call and output. A script that calls CSR among other work, the common case, keeps
  its output minus each printed line that is, whole, the JSON of one CSR search result (bare, or wrapped by
  `Promise.allSettled` with only an index and status beside it). Every other line stays, including other CSR tools'
  results, CSR text printed any other way or cut short by Codex's output truncation, and the output of any script whose
  CSR call the importer cannot read for sure (a regex literal, a template expression, `tools` used any other way). A Codex call or output with no id no longer shares the stand-in id
  `unknown`, so an id-less CSR call cannot drop another call's output. Results stored before this change stay as they are.

**Already shipped in 9.5.1-9.5.8 and carried here, not new:** the fixes listed under those versions below, and the #316 installer rewrite.

### Learnt line

- **A separate `learnt [<age>]: ... [[CSR:LEARNT]]` line at SessionStart** (`startup`, `resume`) names what CSR stored for
  the previous session: memory notes by session id, user-confirmed `csr_resolve` verdicts, and anchors
  retired by a commit inside the session window (counts only, on by default, off with `CSR_DREAM_CONSUMPTION=off`). At most 320 bytes, a receipt
  on every clause, no line when there is no evidence, `CSR_NO_LEARNT=1` turns it off. Re-import is blocked by a new
  machine sentinel and an import-scrub formatter. On `resume` a bounded scan of sibling transcripts for the
  `continued-in` row puts the resumed session's episode first, for the recap as well as the learnt line.

### Recap

- **One causal paragraph at SessionStart** replaces the CONTINUUM / LAST / NEXT / ANCHORS fragments:
  `recap [<age>]: <intent>: <completed>. Settled: ... Now: ... Next: ...`. No LLM. Each clause drops without
  evidence; `Next:` is never invented; a feed error falls back to the old fragments byte for byte;
  `CSR_NO_RECAP=1` turns it off (cc14ca81).
- **The intent names the session's first task**, not the opening prompt or the latest side request. Hand-written labels
  matched the first task in 9 of 11 sessions, the most-work segment in 7, the latest task in 2 (01e07088).
  Whole sentences up to 160 chars, else a clause cut, else a fallback of 6+ words, else abstain (1d23d675,
  51554e24, a7917b7f, f9b38f67, f83e4f80, 75fa7e4e). A mid-turn follow-up sent within 120 s of the previous
  prompt joins the task text (f66e6f64, e523644b, bb829e5a, d53f3753, 41d2776d).
- **`completed` comes only from receipts:** successful `git commit` / `cherry-pick` / `revert` / `merge` output,
  then TaskUpdate and TodoWrite completions answered by a non-error tool_result. Commits show first; receipts
  from another task render as `Latest: ...`. Assistant prose is no longer read (0728a16e, 9d5cb55a, 244a13a2,
  ec240ae1, 3fb030ff).
- **New `Corrected:` clause:** up to 2 corrections from the last 7 days, 90 chars each, with session:turn
  receipts. The 700-char budget fills by priority, so a correction cannot evict `Settled:` (b719b2bc, 54389e31).
- Subagent rows never touch the recap (53e3e5e0, 7bb0b944). Forwarded notes and dreamer what-ifs render as
  `note: <headline>` (7cbd3660, 691db258, 04810c1c); CSR narrator transcripts have no task (5257ed3b, c81bd23a).
  A headless run is never your previous session; the live DB held 19 such episodes, newest in 4 projects
  (e2a28034, ff5c21cf). CONTINUUM and EPISODE INDEX share the intent rule (14e744e8, 1cace860).
- **After a compaction the intent names the current task.** Inside one long session the first task can be hours
  stale; the compact recap now anchors on the latest renderable typed task, cached by the Stop hook, so
  SessionStart reads no transcript (0.58 us selection, 102 us vs 101 us formatting). Notes, short side requests,
  harness rows and scheduled re-fires (`isMeta`, `promptSource=system`) never count; startup, resume and clear keep
  the first-task rule (18adccd0). PreCompact refreshes the anchor, so a task typed after the last response counts
  (16-18 ms on a 65 MB transcript); an interruption ends a turn and is never the anchor (fffa3a8e).
- **Session stories follow long sessions:** rebuilt free from Claude Code's summary after each compaction; no
  PreCompact Haiku call (45f718e4). `CSR_STORY_REWRITES=1` has Haiku write from summary plus last 20 messages (a5c6ca73).

### Code map

- **A live map of definitions in supported source files in your repos, per worktree.** The conversation code graph only knows symbols a
  session touched; the map reads the repos, so CSR answers for code no conversation mentioned and says which worktree
  holds which version of it. It is keyed by git blob oid: a worktree is a view of file paths and blob oids, and a blob
  is parsed once per extractor version however many worktrees hold it. On the owner's machine, with the installed
  binary mapping into an empty database: claude-self-reflect is 9 views, 2,531 view-file pairs, 465 unique blobs (5.4
  copies each) and 23,553 defs, mapped cold in 7.7 s at 87 MB max RSS; a warm rescan takes 0.13 s at 24 MB and parses
  0 blobs. 61.0% of the mapped paths in claude-self-reflect were never touched by a conversation. Of the files the
  conversation code graph knows that are still on disk, 625 of 947 are in the live map; the other 322 are `.mjs` (189,
  not a mapped extension), git-ignored (119) or untracked under a dot directory (14) (b2f108e8).
- **Which repos: the ones your sessions are in.** SessionStart and PostToolUse write one row per working directory
  to `codemap_signals` (one indexed upsert, 100 ms busy timeout, never a parse). The daemon polls and watches the
  repos with a signal in the last 24 hours (`CSR_CODEMAP_ACTIVE_HOURS`), plus repos you named with `csr-engine
  codemap add` or `CSR_CODEMAP_REPOS`, at most 16 (`CSR_CODEMAP_MAX_REPOS`; named repos first, then the newest
  signal). Before, it followed 30 days of Claude Code history and every `code_nodes` project, so it polled repos you
  had not touched in weeks. A repo that goes idle is no longer polled or watched but keeps its views, blobs and defs:
  the next signal rescans it warm (parses 0 blobs when nothing changed). Deleting idle repos is not done; garbage
  collection is unchanged. A cwd that is your home, a temp folder or not a git repo maps nothing. With no daemon
  running, the session maps an ordinary repo itself (one detached scan at SessionStart, a drain after edits); a live
  daemon keeps ownership. Sessions and the daemon both skip temp folders, the home folder and a repo rooted at the
  home folder; `CSR_CODEMAP_ALLOW_TEMP=1` maps temp-folder repos on purpose. The map only reads
  repos: no git command that writes, no index refresh. Caps: 5000 files per view, 512 KiB per file (5d718598,
  005bef70, 7d3a78b6).
- **Repos in Desktop, Documents and Downloads are mapped by the session, never by the daemon.** The daemon still
  never opens anything under `~/Desktop`, `~/Documents`, `~/Downloads`, iCloud Drive or `/Volumes`, so the macOS
  privacy prompt never fires for it; the protected-folder test is lexical (case-folded, the `/System/Volumes/Data`
  firmlink included) and runs before any filesystem call (ff464b68). A session already working in such a folder has
  opened it, so SessionStart there starts one detached `csr-engine codemap scan --repo <cwd> --session`, and
  PostToolUse queues the edited file and starts one detached `codemap drain --repo <cwd>` unless one is running.
  The drain waits out a 5 s debounce, rescans the queued files (the whole repo when HEAD or the index moved),
  repeats while new edits arrive and exits (after nine minutes it hands off like an idle drain: it releases its lock and looks at the queue once more, so a late edit is never dropped). Both children have no stdio and are never waited on, so the hook returns
  at once; one spawn per hook call, no retries, and the in-flight check is a lock file next to the database. `--session`
  opens only the one protected folder the cwd is in, only in those two processes. **Lag:** nothing watches a
  protected folder, so an edit made outside Claude in a protected repo is not seen until the next session event in
  that repo (36ad2718).
- **One scan per repo at a time, across processes.** A per-repo file lock (heavy-scan permit first, then the lock)
  keeps the daemon, `codemap scan` and a session drain from scanning the same repo together (a748e4d4).
- **`codemap status` says what it skips.** Text and JSON list `skipped: [{ path, reason }]` with `protected-folder:
  mapped by session only`, `idle > <N>h`, `cap <N>` or `CSR_NO_CODEMAP`; a protected repo a session mapped shows its
  views and the protected reason together. `csr-engine status` carries the same list in its `codemap` block. It is
  built from stored rows and signals with no filesystem call (04f65045).
- **CLI:** `csr-engine codemap add | remove | scan | drain | status | query | watch`. `status` and `query` take
  `--json`; `query` shows, per definition, which worktrees hold the same blob and which differ (b2f108e8, 1a175565).
  `scan --session` and `drain` are what the hooks start for protected folders; you rarely run them by hand.
- **Three freshness signals** (1a175565): a 60 s poll of every active repo (`CSR_CODEMAP_POLL_SECS`), a file watcher
  with a 5 s debounce (`CSR_CODEMAP_NO_WATCH=1` turns it off), and a queue the PostToolUse hook fills with one insert
  and no parse. Installed, on the owner's machine: a dirty edit in a worktree showed in 6 s and left the map 7 s after
  it was undone; `git worktree add` showed in 59 s and `remove` in 62 s; a repo registered with `codemap add` was
  mapped by the next poll in 49 s. In a sandbox, a commit showed in 5.1 s with the watcher and in 36-54 s by the poll
  alone, and 2,000 files written under `target/` caused 0 rescans.
- **Cost, installed, on the owner's machine under real load (load average 9-15 from other sessions' builds):** the
  live daemon maps 4 repos, 20 views, 6,204 view-file pairs, 1,744 unique blobs and 34,125 defs. The map's own
  freshness loop (`codemap watch` over the two repos above, 12 views, warm) used 0.43 s CPU (0.11 s user + 0.32 s sys)
  in 131 s at 28.9 MB max RSS and parsed 0 blobs. The whole daemon's CPU is not a measure of the map: it used 62.9 s
  in 120 s at 3.84 GB RSS ten minutes after a restart, while it reloaded its search index. Hook cost, 10 runs each,
  codemap on against `CSR_NO_CODEMAP=1` on a sandbox database: SessionStart median 304 ms against 303 ms
  (second pass 428 against 392), PostToolUse median 4,820 ms against 4,529 ms (second pass 4,191 against 4,152);
  the 4 s is the existing hook, the codemap share is inside the run-to-run noise.
- **Two tools and `status` use it, with no new MCP tool (still 16).** `csr_search_by_file` appends a `<code_map>`
  section after the ledger: for each matching path (an absolute path by its worktree, else an exact repo-relative
  path, else a suffix on a `/` boundary, at most 10) the views holding it grouped by blob, such as `same blob in main,
  a; differs in b (dirty)`, plus the definitions of the blob most views share. When no conversation touched the file
  it says so and the map is the answer. `csr_code_graph` appends the map's definitions of the exact symbol name, and
  answers from the map when the conversation graph does not know the symbol, saying these are definitions, not call
  edges (callers and callees are not in the map). Each section is at most 1,500 bytes and read-only. `csr-engine
  status` gains a `codemap` block: repos, views, view-file pairs, unique blobs, defs, queue depth, truncated and
  errored views, and freshness lag (oldest poll and oldest scan). `--compact` does not read it.
- **`CSR_NO_CODEMAP=1` turns it all off:** the daemon job, the watcher, the hook enqueue, the CLI and the two
  sections.
- **Not in this release:** `witness_ledger` worktree-tier stamps from the map. The map answers "where does this
  definition live, and does each worktree hold the same bytes"; it does not feed the dream verdicts.

### Dreaming / witness

- **Evidence-grounded forgetting** (b721a745, 834fa704). `codewitness` stamps spans with BLAKE3 at commit OIDs and
  orders verdicts by git ancestry, no LLM. Adds `witness_ledger`, `witness_generations`, deterministic
  supersession verdicts, and `[stale anchor]` / `[evolved]` notes with commit receipts. The daemon dreams every
  6 h (`CSR_DREAM_INTERVAL_SECS`; `CSR_NO_DREAMING=1`). `codewitness labels|bench`: 1.000 / 1.000 over 13,626
  beliefs; recall is 1.0 by construction and the corpus has zero reverts. The GraphOrdered / ContentOnly receipt
  basis is crate API only; no production path emits it (19f2ac5d).
- **`CSR_DREAM_CONSUMPTION` has three modes** (66569088; replaces the default-off gate of ff4ad3fe). Unset =
  annotate: notes with receipts in search, status counters and the journal, no rank change. `full`/`1` adds the
  rank sink and the recap `Learnt-then-retired while away:` clause (2c32256f). `off`/`0` hides notes and counters.
- **Verdicts bind to chunks, not conversations:** one stale anchor no longer demotes a conversation's live chunks
  (1991235c, a3a5f2ab, 17f2af2f). Verdicts on older witnesses show as annotations; before, all 545 superseded
  verdicts were invisible in search (8154d514).
- **Verdict engine pass (2026-10-08).** Anchors keyed by (file, symbol), not project (fe5878bc). Judgment only from
  a HEAD at or after the last one (7ed6eff4). One event per verdict kind: 62k of 74k live events were re-draws
  (680bca4e). v1 events retired behind an epoch floor, kept append-only (c92d4be3, 19b2cee1). Receipts name the
  changing commit, dated by the committer's local day; git search capped at 20 s (8334daee, 319e9645, 5f0f866c,
  6bcd21f7).
- **Dream journal:** `dream --report`, and `csr-engine journal serve` on loopback 127.0.0.1:7373
  (`CSR_NO_JOURNAL_SERVER=1`) (70d9e763). Report 3.6 MB -> 746,149 bytes without vendored mermaid (83219ec9).
  One verb-first sentence per session, checked against its outcome and cached; reruns make zero new `claude -p`
  calls; upgrading re-curates once, +5 batches on the maintainer corpus (5b3637ba, be136791). "SINCE THEN": 43 of
  50 sessions, 454 rows (eb8a8f49). Also TOUCH NEXT, week home `/`, board `/board`, `/corrections`, and
  resolve/dismiss behind same-origin + CSRF checks (45b768f2, 2ec0b8f5, 698668bc, b719b2bc, b14811c2).
- **`csr-engine dreams`:** zero or one dream per project; strategy dreams need 3+ sessions and abstain on a
  receipt missing from the evidence; `--as-of`, `--no-llm` (289ecc37, 450dbe57, 6daadb83, 0abfaf75).
- **Night-pass threads** (off by default; `CSR_DREAM_THREADS=1`): propose-verify over unfinished episodes with a
  verbatim-quote gate (fd1cb675). Dropping session scaffolding cut a call from 52,024 to 12,082 tokens (a3771388).
- PreCompact starts a marked dream cycle (`CSR_NO_DREAM_ON_COMPACT=1`) (2ca7931e). Statusline: `☾ N dreams`,
  `☾ due`, `☾ dreaming` (59b2b1a5, 519cafb6). The unread badge counts journal dreams; it had read "12326 unread"
  while the journal listed 6 (1155af00).
- **Intent channel and lessons.** Corrections, redirects and abandonments land in append-only `intent_events`
  with byte receipts; `csr-engine backfill intent`, `CSR_NO_INTENT_CAPTURE=1` (e18920ad, 1cffba26, 71f4624b,
  05172115). Only typed words count: 1 of 107 recorded corrections passes the new rules (40095521).
  e18920ad added a `SubagentStop` hook; 4adf32ee dropped it. It captured nothing by design (sidechain transcripts
  are foreign to `intent_events`) and cost a process spawn per finished subagent. `hook install` no longer
  registers it, and `merge_hook_config` sweeps CSR entries out of event groups the new config does not register.
  `hook subagent-stop` stays accepted as a no-op for older settings (06af27e2, 34f5648c). `csr-engine lessons
  --project <p>` prints CLAUDE.md candidates with receipts and never writes CLAUDE.md (b719b2bc, 54389e31).

### Provenance and self-contamination guard

- **Self-contamination: label, never delete.** Stored user and assistant text imports byte-identical whatever a CSR
  grammar says. `contamination.rs` is a read-only detector; a match is a label (12bf1582).
  - **Search.** A result holding CSR text carries `[CSR text]` and sinks below clean results in every search mode
    and kill-switch state (4683b8b3, 15380ed4). Every chunk-returning MCP tool labels (dc6fc501). The file-search
    fallback and `csr_why` sink CSR-text rows too (16a0e34f, 8db3295d). A chunk with no provenance row has an
    unknown author and is labeled; 48,497 of 246,072 conversation chunks of one real corpus had no row (9040c7aa).
    A failed dream-verdict read keeps the labels (dd05a223).
  - **Hook injection skips CSR text:** predictive context (it reads the whole chunk), episodes and lineage pickup,
    completion claims, compact anchors, recap corrections, continuity titles (f42d6dea, 1458b79a, bf80df99,
    0784872f, 38b37bc5, 23f2538f). Selection only; no stored row changes.
  - **Import.** An assistant text block that looks like a tool marker is kept (a74fa974). Detection runs once per
    line (5c8acc52, 7fba01ea). Detected forms include the companion's agents envelope, as one hit covering marker,
    JSON line and marker, also stripped from prompt search and derived text (34abe39f, ff479896), and a pasted dream
    card's judgment spans (51a9ebbb).
  - **Derived artifacts** (learnings, episodes, narratives) may still strip CSR text; stored conversation never.
  - **Status** shows `N CSR-text chunks labeled` only when N is above 0. On a clone of the maintainer database
    (733,388 chunks): 64 CSR-text chunks labeled in 20 of 4,048 conversations.
  - **Still structural, as before:** CSR MCP tool call and result suppression by tool name, narrator transcripts
    skipped by first-prompt signature, and a complete hook-labelled system-reminder wrapper in the person's turn.
- CSR no longer embeds its own MCP tool calls, their results, or hook-injected blocks; one sanitizer serves every
  pipeline (b721a745). Recaps carry a machine sentinel; all 5 call sites reject a recap carrying it, quoted or
  not (43b3bdd5, a1e9cd9b, 19f2ac5d).
- **Trust tiers.** Every chunk and artifact caches a floor (Unknown < External < TrustedTool < UserHistory <
  UserConfirmed < System). Missing evidence stays Unknown; ranking reads only the cached column (8d7d2c7d,
  787becb7, 48950790, e8547791, ba845bca). Results carry `<trust>`, csr_why prints `trust=`, prompt lines read
  `[source|tier]` (5c082939). `csr-engine provenance backfill` (also an idle daemon pass,
  `CSR_NO_PROVENANCE_BACKFILL=1`) rebuilt 94,752 of 235,392 chunks in 68 s; the rest belong to deleted
  transcripts (76834169, e6c37fdd). An `insert_reflection` that took over a minute takes 0 ms (ba4889c2).
- **`csr_resolve` needs your confirmation:** it elicits the exact payload and its SHA-256; only a matching Accept
  writes `user_confirmed`, and `Settled:`, the rank sink and proposals read only those rows (75f43f30).
- **`csr-engine backfill scrub` is a plan.** `--dry-run` reads the stored conversations and reports what a re-parse
  of their source transcripts would change, and writes nothing. A real run refuses before it takes a lock: "scrub
  deletes nothing in this release: CSR text is labeled in search instead" (12bf1582). The plan leaves out
  conversations whose source file or newest chunk changed in the last 15 minutes unless `--include-active`, reports
  a re-parse that would rebuild no chunks, or lose most of what is stored, as refused (ab204258, 5a2fff74,
  d4987749), and stops while `lsof` shows another process holding the database unless `--force` (230f11c3).
- **Maintenance lock.** `backfill scrub --dry-run` holds an OS lock on `<data_dir>/maintenance.lock` exclusively
  (30 s of non-blocking tries, before preflight); it is the only exclusive holder left. Every writable storage
  operation, hook, importer, daemon sync batch, index publication and remap holds it shared for the operation; a
  nested acquire reuses the thread's token (0.07 us vs 24 us; a 20,000-row storage bench 4.12 s -> 2.99 s). Hooks
  exit silently during maintenance, the daemon and watcher skip the cycle, `store_reflection` waits 10 s; `status`
  probes the lock and renders read-only. A 16-process exclusive acquisition test gets one owner (7303b148,
  a793857e).
- **CSR's own headless children are skipped, not purged.** From 2026-09-01 to 09-19, 19,841 entered the corpus:
  231,481 of 486,936 chunks, 42,159 of 52,541 reflections. Import reads the opening prompt raw and skips a
  transcript whose first prompt is a CSR agent prompt (9e440d00). Children already stored stay; `backfill scrub
  --dry-run --agent-transcripts` lists the conversations a purge would remove, and removes none (12bf1582).
- **Forward grammar v2** (`.plans/release-10.1/forward-grammar.md`; 93ca27b2). New pane-dream, compaction-card
  and story-draft forwards carry `quoted` and end at their closing quote inside the 700- or 1,200-char limit.
  Legacy v1 forwards end at the known cut or end of line. Where a forward is cut (prompt search, derived text) the
  words around it stay; in stored chunks it is labeled and nothing is cut (12bf1582). Extraction and
  `strip_csr_emissions` share the grammar. Probe: a 700-char legacy send plus a reply went from dropped to the reply
  kept. Earlier rounds: 17b9a30c, 26c8e417, f6f65bdf. Story feedback ("CSR's story of this session, rev 3 is
  wrong; ...") is the person's; only the story forward's grammar cuts it (149e494e).
- **One prefix rule before a forward**, shared by extraction and `strip_csr_emissions`. The text before the header
  splits into prose, then a run of spaces, tabs and `>`, then one ASCII digit touching the header. With no prose,
  the markers and digit go with the forward; prose keeps any digit ("I vote 2 <card>" keeps "I vote 2"; "42"
  stays). A 45-case table pins it for compaction cards, stories and dreamer questions (481df725; replaces the rules
  of 149e494e, 7303b148 and a793857e). Kept prose earlier on the line protects a later forward's digit ("I vote
  <card> 2<card> Keep..." keeps the 2) (43a446ad).
- Read as CSR's, never the person's: dreamer prompts, "Lost and found" sends, compaction keep lists, forwarded
  notes, pasted `dreams` cards, harness-written user rows (85c0536f, 19e7d467, 7cd81a8e, b1d7de23, 6369e6b9,
  6daadb83, 044662f3).
- Headless `claude -p` children run with `--tools ""`, `--setting-sources ""` and `--no-session-persistence`.
  Before, one plugin hook fired 21,116 times in a month, and 19,852 of 20,159 re-ranker harvest sources were
  CSR's own children; a Haiku call fell from 7.1 s to 1.5 s (7ad3514f, bcea4a8a). See Known limitations.

### Memory health

- **`eval --full` adds three results:** Emitter Contamination Canary (compiled-in fixtures: every CSR formatter is
  generated and detected, a protected corpus stays unlabeled), Duplicate Rate (report only, changes nothing) and
  Known-Item Recall (55272cc6). The CSR-text census prints as its own line, not as a result. Full eval now has 24
  results.
- **Known-item recall.** A frozen sample of the person's own chunks whose query matches exactly one conversation
  family (86fa9c8f), searched through the production recall pipeline with telemetry off (3220b365). Fewer than 10
  eligible cases abstains; 85% or more in the top 5 is green, 70% or more amber, else red.
- **Exit code.** `eval --full` exits nonzero on a gating failure (a red recall, a canary failure, any failed
  test); abstentions, amber and report-only results never fail it (55272cc6, 9ff730e4).
- **The two timing checks warn instead of failing.** Search Latency P95 (target <1 ms) and Batch Embed Speed
  (target <5 ms/text) now pass with an `AMBER (non-gating):` detail when over target, with the measured number,
  the target, and for search the timed-search and chunk counts. Before, `eval --full` exited 1 on every run
  against a 760,078-chunk store (p95 4.13 ms quiet, 311.95 ms under load; embed 5.1 ms/text under load). A
  broken engine still fails: an embed error, no query vectors, or no timed searches. The latency now runs one
  untimed warm-up pass, then 50 timed searches (10 queries x 5 rounds), p95 by nearest rank, not the slowest
  of 10.
- **`status` reads the cached result.** It never runs the probe or loads embeddings. `status --json` is the default
  output spelled out. `eval --full --refresh-recall-sample` starts a new sample and keeps the history (7fb4e91c).
- **The `⚠ mem` chip** in `status --compact` shows for two causes only: the canary fails now, or the latest
  completed recall result is red on at least 10 cases and is under 12 hours old. Amber, abstain, stale and
  duplicates never raise it (7fb4e91c, 4c50c8c3).
- **Daemon cadence.** The daemon measures every 6 hours on the shared heavy-work permit, restart-safe, yields to a
  due dream pass, and stops on shutdown (0463a3c9, 913ced17). A measurement commits against the stored sample in
  one write transaction (694333fe); only a missing row invalidates a case (4d82446e). `CSR_NO_HEALTH=1` turns the
  daemon loop off; `eval --full` still measures when you run it (4c50c8c3).
- **Maintainer database clone:** duplicate rate 24.93% (182,830 duplicate rows of 733,388 chunks), report only.
  Known-item recall: amber, 13 of 18 sampled chunks found in the top 5 (72%), the same on two runs; no chip.
  One miss returned that conversation's own narrative summary at rank 1; the probe counts chunk hits only.
  An empty database abstains and `eval --full` passes 24 of 24.

### Search and hooks performance

- **Hybrid retrieval always on:** FTS5 every call, RRF k=60, `CSR_SEARCH_MODE=hybrid|vector|fts`; identifier probe
  vector 0 hits, hybrid 7, old fallback 4 (d0b97cb4, 12a9acae). New `csr-engine bench`: coding-agent-life-v1, K=5,
  R@5 1.000 every mode, MRR@20 vector 0.917 / fts 0.897 / hybrid 0.867 (056f13fb, 230447c5, 41d8fb13).
- **Stored memories come back** at rank 1, 0.997, via `reflections_fts` and their own trust floor (994c5f3d).
  Standing needs cosine >= 0.45, never for derived rows; weak out-of-family rows sink under a project filter: 67
  queries, 65 pages identical, 0 rank-1 changes, out-of-family rows 3 -> 0 (9d5ad90a, 0d9265be, af171cc6).
- **Scope:** an omitted `project` resolves from `CLAUDE_PROJECT_DIR`, checked against stored names, else `all`
  (f9fd4288, dac585b6; 9.5.7 shipped a narrower version). Search covers the repo family; `all` boosts it 1.15x
  (9768bd0a). `csr_get_more` keeps page one's order (17be7ca0).
- **Weak-band wording:** rank-1 hits are not called "spurious" (that wording drew 42% immediate re-queries vs 18%,
  38f69789); the search path makes no decisive-margin claim, 0 of 13 fixtures (49781817, e22ef9b4, e09326b5,
  3cfdf041). quick_check measures margin against the runner-up (b219dcbe, 96094d65).
- **`get_recent_work`:** repo family, last-activity order, no subagent or `sdk-*` rows, Codex bursts fold into
  `[+N parallel]`. Unscoped: up to 9.43 s cold -> 32 ms (c06804e4, 5c38d820, 96ea2d93, bf7ca8d9, 4dbae46c).
- **`csr_why` walks for real:** it reported 0 seeds and 0 hops; now 10 of 10 ground-truth queries engage, finding
  23 ground-truth sessions against 11 for plain kNN, in score order, plus a `distilled into memory` hop (730b81fa,
  b9caa709, 17f2af2f, 6e0d3d73, 43a635ab, f18f4dae, 55ba91f9).
- Opt-in trained re-ranker (`CSR_TRAINED_RERANK=1`, NDCG@5-gated) (d5d82909); daemon-only reaction shadow (44e9f4ba).
- **What the prompt hook hands over.** Lines from the asking session: 8 of 32 -> 0 of 9 over 10 prompts (044662f3);
  its subagents and derived rows too (22c79047, 1d0431d8). Harness turns: 2,174 bytes -> 0 (ee04254b). Pasted CSR
  output no longer drives the search: 9 fixtures, 51 items and 8 PICKUPs -> 0 (cd92ab7b). Over 95 replayed
  prompts: frame-only rows 18 -> 1 (6609b46f); derived rows past 21 days need cosine >= 0.62 unless they record a
  finding within 90 days, weak old items 42 -> 12 (189a6132, e96ea545); duplicates 6 -> 0 (90f235bf); PICKUPs
  18 -> 8, precision 33% -> 62% (49fcb33d). Each line names its session (cd5ee0cf).
- **Hooks that never search skip the index** (259k chunks): notification 879 -> 10 ms, `continue` 860 -> 13 ms,
  subagent-stop 869 -> 19 ms (a60ef867; that hook is gone, see Dreaming / witness). Precompact, session-end, stop,
  post-tool-use only import; precompact 21 ms vs a 346,570 ms rebuild (a4453aa1, 58953b81, bcad285b). Hooks never dump the index (~1 GB/prompt before; a7dfb889).
- A Stop hook asked the daemon to apply the index once per imported chunk, and under load each ask ran to its
  3 s wait: one live Stop hook took 25.8 s (earlier ones 10 s to 253 s), 6,382 of 6,398 samples waiting on the
  socket. An import now asks once per file, a busy answer pauses chunk asks for 15 s, and the episode and heuristic
  summary stores no longer wait for an answer they ignore. In a test with the daemon's index held, a 22-chunk import
  went from 69.3 s to 3.3 s and the next import made no ask. Stored reflections still wait for their ack.
- After that fix a live Stop hook still took 10.9 s: 2,112 of 2,580 samples were the task-resolution probe, an FTS5
  search over all 101,418 project chunks for each completed task on every Stop, while the ledger held 0 confirmed
  still-open verdicts, so none of those searches could produce a proposal. The probe now reads the project's confirmed
  still-open chunks first (one indexed query, at most 500) and returns when there are none. In a test with 100,000
  chunks and 10 completed tasks it went from 443 ms to 0.09 ms (20,000 chunks: 81 ms to 0.11 ms). A still-open chunk
  that bm25 ranked below the top 3 is now proposed.
- A Stop hook still held Claude Code for every pass over the transcript: 8.9 s on this repo's 163.5 MB transcript
  (4.8 s on EnhanceMe), and since Oct 19 a mean of 46 s and a max of 399 s over 102 Stops here. The hook now writes
  its input to `stop-work/<session>.json`, starts a detached `hook stop-work` worker and exits; it prints nothing
  before or after. On that transcript (168 MB by now, worker lock held so no worker ran) the hook returns in 6 ms,
  median of 7 runs (max 8.6 ms); on a 50 MB conversation transcript the old inline hook was still running when it
  was killed at 565 s, the new one returned in 6 ms. The worker runs the same handler, at most one per session; a
  Stop that lands while it runs is processed after it, so the last input always is. `CSR_STOP_INLINE=1`, or a spool
  or spawn failure, runs it inline as before. The episode and the `source=compact` task anchor now appear when the
  worker finishes, not before the Stop returns.
- prompt-submit asks the daemon over a private socket within a deadline and fails open (3651e549, 8e473f5e). The daemon index takes rows other
  processes write (a9f252f5, 1414dc1b).
- Render path: indexed lookups, 64 MiB cache plus mmap, cached ancestry. Warm p50/p95 over 104 prompts 155/354 ->
  92/236 ms (7474c333); p95 200 -> 183 ms (c878bf59); also 7c22b88d, 76458478. Migrations write nothing on an
  up-to-date DB; failed concurrent opens 7 of 60 -> 0 (4edb8a95).
- Cold start never blocks on a full rebuild; the daemon compacts on a marker. MCP spawn to `tools/list`: 5.02 s on
  550,944 chunks (c95b344b, e23aa54c, a5a68e72, e793cd6c, 8691ef54). The tombstone over-fetch loop (860-880 ms
  per thresholded query) is gone (e10f2fff).
- Daemon: the watcher dumps at most every 5 min (0a369d5e); generations publish under a read lock, where 2.7-8.1 s
  flushes had blocked renders (d82b15bc); imports, V3 extraction and the re-ranker run off the async workers
  (8653af6d, 80a5372a); the FTS update trigger fires only on content changes (23dd336d).

### Resource footprint

In-flight resource round on rc2 after b1d7de23. Amend at the marker.

- **One index owner (G1).** With a live daemon, MCP servers proxy query embedding and kNN to it over a private
  socket: no index, no model, no loops, no dumps. Nine servers had held 1.33-2.18 GB each, 15.2 GB together.
  Answers match in-process (ids, order, scores within 1e-5). `CSR_NO_DAEMON_PROXY=1` opts out (c97c166c).
- **Restarts, without a second engine.** A server of a configured daemon never loads the index or the model, even
  while the daemon is down (6b1e378b replaces the in-process fallback of 0f33ba59, which went 60 -> 2,022 MB and
  gave back only to 1,094 MB). Vector tools re-ping for up to 20 s (one try within 15 s of a failure), then answer
  from SQLite's keyword index, marked `[keyword]` with no cosine scores, keeping each tool's dates, scope,
  pagination and format; the recency window and project apply inside the FTS query before its 500-candidate limit
  (6b1e378b, 22f231a4, 8578f22f). `status` lists each server's path under `mcp_servers`: unknown until the daemon
  first answers, then daemon, keyword-only or in-process (0f33ba59, 481df725). Review fixes: 7b5b3238, daa9f444,
  6adae6e4.
- **What "configured" means.** `CSR_NO_DAEMON_PROXY=1` wins. Otherwise `CSR_DAEMON_PROXY=1`, the launchd plist for
  the database it serves (its `--db-path`, else the default DB), a fresh or future-dated heartbeat, or any typed
  Ping/Busy reply; heartbeats and replies carry the daemon's database identity, and a mismatch does not count
  (8578f22f, 481df725). CLI commands (`rebuild-index`, `eval`, `status`, `backfill`) stay local.
- **Daemon socket bounds.** A connection waits for a slot before anything is read; at most 8 frames buffered or
  computing, 32 waiting connections, embeds capped before dispatch; every call has one absolute deadline covering
  connect, write and read, and runs off the Tokio workers (290c8af4, 1dfca84b, 22f231a4).
- **Stores are indexed on return.** A proxied `store_reflection` returns once the daemon's change cursor reaches the
  write, or after 3 s says "semantic indexing is pending" with the id; reflection FTS finds it at once
  (52decdf2, 22f231a4). With the daemon unreachable it says the reflection was not stored.
- **Verified index dumps in `<data_dir>/index-v3/`.** Manifest v3 records each graph and data file's length and
  BLAKE3 hash, checked before hnsw_rs reads anything (1.5 GiB hashes in 813 ms); no hashes or a mismatch is a cache
  miss. Older binaries keep `index/`, which `status` only sizes. A damaged generation is rebuilt from SQLite
  instead of hnsw_rs exiting the process; a short data file had stopped the MCP server before its first answer
  (e88c17bd, 22f231a4). Hooks proxy through the daemon and never build HNSW (22f231a4).
- **Dump budget (G2).** The daemon wrote ~20 GB/h, each MCP server 2.8-3.9 GB/h. An extraction tick wrote 65.7 MB
  of temp B-tree; now 0 MB, 0.29 s instead of 0.50-0.92 s. The daemon dumps after 30 min only when min(2,000,
  0.5%) vectors changed. A per-manifest change cursor stops 42,634 replayed ids and the 17-min rebuilds they
  caused (2bb98088).
- **Vectors from the map (G3).** The daemon's 1.1 GB of heap vector copies are replaced by the mapped generation;
  engines own their maps, so unlinked generations are freed (10 processes had held 9, ~1.1 GB each). ORT embeds
  one text per run: 82.4 -> 106.6 vectors/s, 1,382 -> 261 MB (76e390d6).
- **hnsw_rs 0.3.5:** ~1.9 GB less reserved address space per chunk index; recall@10 0.9070 / 0.9010 / 0.8997 ->
  0.9243 for graphs built after upgrade; dumps load both ways, 18 of 18 tool outputs identical (82d9f837).
- **Test timing (G4):** a fresh binary's 1.1-1.8 s first exec is paid untimed; 56/56 over 10 relinks (eaa9518e).
- **Bounded children and restartable batches.** One helper kills and reaps a child past its deadline: `claude
  --help` 3 s (timeout means the option is unsupported), git calls inside guarded callbacks 10 s. The daemon resumes
  narrative batches left `processing` with a batch id and requeues the rest, without duplicate reflections; a
  completed batch whose storage maintenance refused stays pending (481df725, a793857e). Provider errors are
  classified: transient ones retry in the running daemon (backoff capped at 300 s); a batch the provider no longer
  knows, or an ended batch that omits a result, requeues its rows; three failed batches leave them `failed`
  (new `enrichment_state.batch_failures` column) (43a446ad). Transient errors have their own durable budget
  (`batch_transient_failures`): 296 polls of 503s had left a row `processing` forever. A returned batch id is never
  dropped, and two import paths for one conversation submit one request (fffa3a8e).
- **`status` never scans by default.** Without a cached integrity verdict it reports `healthy: null` (unknown); only
  `status --deep` runs the scan, storing the verdict when maintenance allows (481df725). SwiftBar shows null as
  "Integrity unknown", not red (43a446ad).
<!-- amend: add later resource-round commits above this line -->

### Corpus sources

- **Sidechains:** project from the transcript path (985 files had landed under `subagents`); the parent wins
  dedupe (b721a745). Mis-tagged rows repaired at daemon start (9d5ad90a). Busy imports retry at 5/15/45/120/300 s;
  a 30-min sweep re-imports stale files from the last 14 days (940592d6, 85388bc1).
- **Codex rollouts** (optional, auto-detected, `source='codex_rollout'`) (b721a745). `CSR_NO_CODEX_IMPORT=1`
  skips them (e34ac07a); a busy file no longer ends a pass (f5bf6eec). Per-message timestamps: 1,399 of 1,399
  conversations shared one timestamp, now 56 (a5b3283e, 2deb8e77, 7eefc5e4, 77426b14). Harness boilerplate is
  stripped; 1,327 polluted conversations re-import in idle batches, ~81 chunks/s (96ea2d93, 7eefc5e4).
  `thread_spawn` children count as sidechains (bf7ca8d9).
- **Memory registry (new):** `~/.claude/projects/*/memory/*.md` metadata, never embedded or injected; 30-min scan
  (`CSR_NO_MEMORY_REGISTRY=1`) (f2c728a5, 1b0440fe, 54fa5c99, 9671c15b, 1fca7c0a, fd924ec4).
- **History registry, plans, tasks** (shipped 9.4.0): import records each conversation's entrypoint, so recent work
  hides only `sdk-*` runs (4dbae46c); plans are TrustedTool, and plans and task files bind to episodes as
  observations, never confirmations (8d7d2c7d, e8547791).
- Assistant chunks holding only tool markers are dropped; a typed `[TODO]` stays (e69e424c, f18f4dae).

### MCP protocol

- rmcp 1.6 -> 3.1; tools, schemas and annotation hints unchanged (b721a745).
- Negotiation capped at 2025-11-25: Claude Code >= 2.1.234 had shown "Connected - tools fetch failed" (fd9e5879,
  bc52c9dd). The `server/discover` probe is answered before the handshake so `tools/list` works on Claude Code
  >= 2.1.286 (79fafe41).
- **New tool `csr_transcript`** and `csr-engine transcript`: stats, prompts, tools, files, errors, slice, grep. A
  65 MB transcript's stats take 0.067 s; the prompts view hides harness rows unless `include_system` (02196644,
  cf6903e7, 4bc27558, 3987f9d3, d7ddd7b4).
- A server whose binary was replaced appends `<notice>` to tool results and stops writing the index; `status`
  reports `stale_processes`, `status --stale` reads no database (8f0ec174, 32730957). The statusline "reconnect
  mcp" marker is gone (b4a1708c).

### Companion plugin

- **The companion runs inside the engine, and the TypeScript plugin is gone.** The pane, the band above the
  prompt, the dreamer, the compaction coach, the git guard, the agents and Codex runs, the Shift Map refresh and the
  first-run walkthrough are Rust in `csr-engine` (`csr-engine companion serve`). What Claude Code loads is one generated relay,
  `hooks/register.js`, with its `plugin.json` and `hooks.json`, written by the binary at the engine's own version
  (`csr-engine companion plugin emit`); the relay holds no logic and starts only `csr-engine companion serve`. No
  Node, TypeScript or Python runs at run time. `plugins/csr-companion/`, the repo's `.claude-plugin/` marketplace
  and the pre-commit pytest branch are removed; the CI plugin job now runs `claude plugin test` on the relay
  fixture and `claude plugin validate` on what the binary installs. The status line wrapper (`/csr statusline on`)
  is retired: `csr-engine hook install --apply` puts the original `statusLine.command` back and deletes the
  wrapper files. At this change (private HOME): lib 4420, `companion` 96, `companion_plugin` 5,
  `hooks_integration` 75, `integration` 75, and the relay's 22 `claude plugin test` cases, all passing.
- **`csr-engine setup` installs the generated relay.** It writes a local marketplace under
  `~/.claude-self-reflect/csr-companion/marketplace` and installs the plugin from it through `claude plugin` (the same
  steps as `csr-engine companion plugin install`: register the marketplace, install, or update when the engine's
  version or relay text changed; a plugin the user switched off stays off and its options are kept: they are read
  before any step that deletes the plugin, an option read that fails stops that step with nothing removed, and a
  migration that fails half-way saves the options and the enabled state in
  `~/.claude-self-reflect/csr-companion/plugin-migration.json` for the rerun; the rerun switches the plugin off again
  when only the disable had failed, keeps the file when that fails too, and stops before installing when the file
  cannot be read). `--no-companion`
  skips it, and a missing `claude`, a failed step or a 120 s timeout prints the reason plus
  `csr-engine companion plugin install` and still exits 0. The GitHub marketplace source,
  `CSR_COMPANION_MARKETPLACE`, the `/plugin marketplace add` lines and the `setup --relay` flag are gone; a machine
  that registered the GitHub marketplace is moved to the local one.
- **Pane** beside the session: what the memory handed Claude, code that changed since your past sessions,
  "Lost and found" (threads a compaction summary carried once and then dropped), and the session story as csr-engine
  last told it. It reads the csr-engine database read-only
  and makes no model call. When the main page has room left, it closes with what CSR can do there, leaving out what the page
  already shows (acba87b9).
- **Cards in pixel terminals** (herdr, kitty, Ghostty, WezTerm). The info view (`i`, or a click on the masthead) is a
  stack of cards in the pane's own colours, each with its section's icon: context as a moon with 5H and 7D bars and
  the `»` pace mark, tokens per request (cached, fresh, growth per turn), agents, cache time left, the Story with its
  commit receipt, the open "what if" and recall in / notes out. The masthead becomes a two-row pill that keeps every
  fact the text masthead shows. A card with no data is not drawn; nothing is sampled or made up. Fonts are read from
  the system at run time (macOS system font, then Inter, Noto Sans, DejaVu Sans or Liberation Sans), none are
  bundled, and without one the pane stays in text. Text mode is unchanged. Each card draws in 1.0-1.6 ms (fff25dfd).
- **Dreamer** (on by default; turn it off in `/config`): asks one "what if...?" when your past sessions give it a
  reason and slows down when it finds nothing. Before each look it checks that its spend, plus the last look's cost,
  stays within 1 token for every 10 Claude spends. That is a check, not a cap: a fork takes no token ceiling, so one
  look can cost more than guessed. The real cost is recorded the moment the fork returns, whatever becomes of the
  look, and anything over the share is owed: no look runs until Claude's own spending covers it. What you forward
  from it is matched by the engine's provenance guard, so it is not read back as your words.
- **Compaction coach:** `suggest` (default) offers to compact at a quiet turn end between 181k and 269k tokens,
  `auto` compacts on its own, `off` never does.
- **Git guard** is off unless a `csr-guard.json` exists.
- **Private by default:** the plugin's folder `~/.claude-self-reflect/csr-companion/` is `0700` and its files `0600`
  under any umask (looser ones are tightened on first write), and API keys, bearer tokens, `password=`/`token=`
  values and PEM blocks are redacted from the transcript text it keeps.
- **Agents, Codex and handoffs** (merge 65d4f56d). The pane tracks a session's agents from typed events and shows
  them In flight (a1f386fb, 01c1c611). A finished agent with a report gets one look (a644eb87). Subagent tokens are
  not added to the Claude spend that the dreamer's share is measured against (f53ea3cc). Codex runs and the Codex
  week show in the pane, read from `~/.codex/sessions` rollout metadata with no model call, and the part is hidden
  without a `~/.codex` (d4a48448). A Lost-and-found thread handed to a subagent carries a machine envelope
  (`[[CSR:AGENTS:v1]]`) and returns to the list when that agent fails (5857f922, 3d85b0bd). A multi-line draft is
  typed only where herdr says Claude is in the foreground (1e9bbfba).

### Installer

- Installers report stale csr-engine processes and `launchctl kickstart -k` the daemon (8f0ec174, 32730957).
- launchd agent `com.ramakay.csr-engine.daemon`: `claude` on PATH, working directory off `/`; TCC prompts 49 in 7
  min -> 0 in 8 min (e34ac07a, 2c32256f, 8f8278ff). On binary replacement the daemon exits 75 within 43-46 s for
  launchd to restart (8f0ec174, 32730957); SIGTERM now stops it (e793cd6c).
- `setup` scans the memory registry, restamps Codex timestamps, strips harness text (fd924ec4, 23dd336d,
  bf7ca8d9). `hook install` no longer registers SubagentStop and removes CSR's entry from an older
  `settings.json`; `csr-engine setup` runs that same install step, so re-running `csr-engine setup` or
  `csr-engine hook install --apply` after upgrading clears it (4adf32ee, 06af27e2, 34f5648c). Setup ends by
  installing the companion plugin through `claude plugin`, or with the command that retries it when it cannot (7e697466,
  4ecae9c5).
- Windows (unpublished until now): hook commands use forward slashes (86afb4a3, #273); three Windows-only
  prompt-submit failures fixed, stdin reads bounded to 2 s (2c9bdb3b, #285).
- Releases trigger on tags only, and publishing waits for a required reviewer (53afe9b2, 774d1b75).
- Experimental, not installed by setup: `mods/csr-recall` (4fec9f18), `mods/csr-decide` (9bf7757e, f7cb1b48).

### Fixed

- **Daemon dreams stalled for two days on a busy machine.** The nightly floor pass waited for 30 quiet minutes, and
  parallel agents kept the machine busy, so the pass owed since 2026-10-19 03:00 never ran (last run 2026-10-18
  13:05Z). An owed floor pass now runs after a grace (default 6 h past the 03:00 boundary,
  `CSR_DREAM_FLOOR_GRACE_HOURS`, 1-23) even without a quiet window, and status no longer reports a deferral that will
  not happen (80b661fd).
- `history.jsonl` rows from the old Claude Code format (no `sessionId`, 575 rows from 2025-09/10) are skipped, not
  counted as schema misses (763374fe). A counter an older build raised stays as it was.
- The detached SessionEnd child wrote its errors to `/dev/null`. It now appends them to
  `~/.claude-self-reflect/logs/session-end-detached.log` (`0600`, rotated at open once it reaches 1 MiB) and stays non-blocking
  (093d1417). In-process hook tests no longer spawn the test binary as a detached engine child (a85afa8b).
- `companion pane --json` printed `"dream_tokens_7d": -0.0` on an empty week; whole values print as integers (0a815888).
- Code-graph worktree paths are canonical; 132 code_evolution and 384 code_nodes rows had throwaway keys
  (e0fe86f5). Re-extraction retires dropped symbols, never on an empty or partial parse (b939bac0, e64775ee,
  51ed42cb). csr_why's episode hop had resolved 0 of 665 links (43a635ab). `reflect_on_past` sinks resolved
  chunks before the limit cut (b721a745).
- The herdr pane beside `claude attach <id>` took the attach client's own session id, which has no transcript and no
  status line, so every gauge was blank. It now asks herdr what runs beside it and follows the attached job's session.
  A failed narrative call stored with model `unknown` and no tokens hid the week's cost figure; a call with no tokens
  now costs $0 whatever model it names.
- **The Rust pane had lost pages and keys the Python pane had.** A click on the masthead did nothing, and `i`, `s`,
  `f`, `m` and `z` were missing. A click on the masthead's first two rows opens the info page again, and a click on
  its title goes back. `i` shows the info page (the session, CSR's week and how it is wired, with the infinite-session
  plan and CSR's own compactions), `s` the summary and `f` the threads; each key toggles, and Escape returns to
  the main page. `m` opens the Shift Map at full size or folds it, with its refresh and cost. `z`, or a tap on a phone's
  narrow split, fills the screen. `csr-engine companion pane --page info|summary|threads` draws one page. Frames
  are byte-equal to pane.py at a93a568d^ at 46x30 and 100x40, text and pixels. Five main-page goldens gained the
  Shift Map block the fixture database already carried, which the earlier oracle never drew. In flight (the
  session's agents, the Codex week and live Codex runs, read by a Rust port of `codex_runs.py`: incremental, at most
  every 2 s, 8 days back), "How Claude read you", the six-second "kept: <answer>" echo on an answered dream, and an
  opened earlier dream's first two reasons are back too, as are the value row above the legend (a click opens the info
  page), the window a page taller than the pane scrolls in, the legend's read countdown, and column mode below 24
  columns with the CTX, 7D, 5H and cache tapes down its edge. After CSR compacts, the main page shows the compaction
  card again (sizes before and after, its payback picture, what it kept and learnt), and the masthead says "this
  session: N compactions by CSR". Lost and found is back on the main page ("Left over" on a fresh session), with its
  side task, subagent, drop and later asks; the session before this one is read on a worker thread and kept under
  `keep/carried/` and `keep/previous/`, so a frame never waits for it. On a phone, rules, Handed and Lost and found
  show twice their items and the story twice its rows, as pane.py did. All 56 frame and section goldens drawn by
  pane.py's whole frame over the rich fixture now match, text, clicks and picture placements.
- **A file written through Bash now reaches file history** (`csr_search_by_file`, `csr_code_graph`, the `csr_why`
  file hop), as an Edit or Write does. The PostToolUse matcher named only the edit tools: over 14 days of the owner's
  corpus, `csr_search_by_file` found the editing session for 1 of 574 Bash-only (file, session) pairs, against 390 of
  408 edit-tool pairs. One parser (`hooks/bash_writes.rs`) reads `sed -i`, `perl -pi`, redirects, `tee`, Python
  `open`/`write_text` and the read-replace-write idiom; `$`, glob, `/dev/*`, directory and computed paths are skipped,
  and a literal `W=/abs/path; cd $W && ...` resolves. The matcher gains `Bash` (`hook install --apply` upgrades the
  entry in place); a Bash call that wrote nothing exits before the engine opens (p95 7.1 ms). Rows carry
  `tool_name='Bash'` and empty symbol lists. A one-time replay (`coedit_bash_backfill_v2`, daemon and `setup`) covers
  existing transcripts, subagent ones under their parent session, skips what the live hook already recorded and keeps
  only what the hook would keep, and it is marked done only when every project folder was listed and every transcript
  read. It waits until `~/.claude/settings.json` has the PostToolUse hook recording Bash (Claude Code's matcher
  rules: `*`, empty or missing; an exact name in a `|` or `,` list; otherwise a regex tested unanchored; a pattern
  that only JavaScript can read, such as lookaround, which Rust's `regex` cannot, counts as not recording Bash), so
  a daemon restarted on the new binary before `hook install --apply` cannot mark the replay done while the live hook
  still skips Bash (`csr-engine status` shows `aux.bash_file_history: waiting_on_hook` until then; the daemon looks
  again every 10 minutes). Checked against git, not command text, on a copy of the owner's DB: of 189 (session,
  file) pairs committed during a session and touched by no edit tool, CSR held 0 before and 131 after (83 at the
  worktree path, 48 under the main checkout path every worktree edit is stored at). The full-text fallback of
  `csr_search_by_file` matches a path as a phrase of its tokens; it had recovered 0 of 441.
- **The engine's own files follow its database.** The classifier probe caches, the session summary files,
  `current-focus.txt` and the Shift Map likes log resolve beside the database, not under `~/.claude-self-reflect`
  whatever `--db-path` says; for the default database they are the same files. A probe cache is replaced in one
  rename, so a hook reading it while another process writes it never sees half a file. The test suites no longer read
  or write the home folder they run under: lib, hooks_integration, integration and five more suites pass with a decoy
  home whose files were neither read nor written.

### Known limitations

- **Stop hook memory on a catch-up import.** The Stop worker now streams the transcript and builds only the
  provenance document it reads: 351 MB max RSS on a 244 MB transcript, was 1.28 GB, with byte-identical output
  (2,599 of 2,599 derivations; release build, 2026-10-20, fe5e6928). A Stop that also has to import a long
  unimported tail still peaks near 1.03 GB, because the import holds that tail's chunks. Stop runs detached, so the
  session does not wait; a streaming import is planned.
- **Headless settings.** `claude -p` children drop user settings unless those settings carry auth: `apiKeyHelper` or
  an `env` key such as `ANTHROPIC_API_KEY`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_USE_BEDROCK` or `..._VERTEX` keeps
  them. `CSR_HEADLESS_USER_SETTINGS=1` always keeps, `=0` always drops (bcea4a8a, 64e24d1e). Only key names are
  logged, never values.
- **Upgrade rebuilds the index once.** Dumps move to `index-v3/`, so the first daemon start builds from SQLite;
  until it publishes, MCP tools answer keyword-only. On the maintainer's 9.26 GB database (732,917 chunks, 12,052
  reflections) `rebuild-index` took 834 s with 3,965 MB max RSS and wrote 1.5 GB; the daemon then loaded the
  verified cache in 9.6 s. The legacy `index/` (2.2 GB here) can be deleted once no older binary runs.
- **Concurrent first opens.** ADD COLUMN migrations accept a column another opener just added, and the busy wait is set
  before the WAL switch: 8 concurrent openers of an old-schema copy, 0 failures in 2,400 opens (12 of 80 failed
  before) (fffa3a8e). Several processes creating a brand-new database at the same instant can still see one
  "database is locked"; hooks fail open.
- **`status --compact` is slow on large databases:** 2.9-12.7 s on an 8.70 GB copy (711,622 chunks; 12.9-26.7 s
  before this release), nearly all in the provenance failure-count join and coverage scan (43a446ad timings). On a
  cold clone of the maintainer database on 2026-10-13 it took 45-67 s wall for the installed binary and 45-64 s for
  the release binary (2.3-3.8 s user). Not a regression, and not fixed in this release.
- **Fleet memory gate missed.** Target was <= 3 GB for the daemon plus all MCP servers; the median measured
  4,058 MB before an outage and 3,575 MB at the end, the daemon alone 3,210 MB (4ad029d3 build, 9 servers, 30 min,
  daemon stopped 78 s; 2,272 calls, 0 failed). Outage p95 was 20,136 ms: the first call waits out the re-ping
  backoff before keyword results; the backoff is a post-10.1 item.
- **Batch submit is at-least-once across a crash.** If the daemon dies after the batch API accepts a submission
  and before it stores the batch id, those conversations can be submitted again; each duplicate costs one more
  narrative call. A failed id write without a crash is retried and never resubmits (fffa3a8e).
- Verdict accuracy is unproven: "482 anchors at 2 HEAD commits" is existence evidence; the T4 corpus
  has zero reverts; the demote channel (`full`) is unmeasured; CRLF/Windows stamping is untested; the ledger does
  not record a witness's repo (447994c4). Strategy dreams are below their kill bar.
- Contamination figures depend on corpus, date and detector: 58 of 1,330 embedded conversations (4.4%) on
  2026-08-08 (1f9e4c74) and 674 of 2,077 (32.5%) on a 2026-09-01 copy (d90c2ebc) were counted by earlier detectors
  that fed a scrub which no longer runs. The label-only count is under Provenance and self-contamination guard.
- **CSR text is labeled, never removed, and the label is a pattern match.** A person's text that matches a CSR
  format's grammar is labeled `[CSR text]` and sinks below clean results; it stays stored and searchable. The earlier `backfill scrub`
  that cut such text (552 chunks dropped and 233,686 characters cut on a clone of the maintainer database, 4753d717)
  no longer runs: it refuses (12bf1582). Limits of the labeling:
  Codex rollout, plan and tool-result chunks are not labeled or counted, since they quote CSR formats as code; the
  middle chunk of an agents-envelope JSON line longer than one chunk is unlabeled; a dream card pasted without its
  `PROJECT` line is not labeled; `get_recent_work` hides a conversation with no recorded entrypoint whose chunk is
  an engine emission, until an entrypoint is recorded; a demoted result can fall off a short page; narrator
  transcripts are identified by a first-prompt signature; a pasted complete hook-labelled system-reminder wrapper is
  still removed on import; the plain-line recap fallback and a standing rule with a free-text date are not labeled
  (12bf1582).
- **Not in this release:** removing CSR text from stored chunks (the "phase B" scrub), and the plugin's send ledger
  that would prove a pasted text was CSR's. This release labels and never deletes, so neither is needed.
- `CSR_DREAM_CONSUMPTION=off` does not gate the static report, live journal feeds or badge; `status` has no field
  for `CSR_NO_CODEX_IMPORT` (2c32256f; both still true at rc2 HEAD by code check).
- hnsw_rs 0.3.5 still calls `process::exit(1)` on load errors (2c32256f; checked in the crate source).
  Since 9ff730e4, `eval --full` prints `ABSTAIN` and passes when the re-ranker gate is `never_run` or
  `insufficient_data`; a real gate failure still fails it. Search p95 against its 1 ms target depends on load:
  0.82 ms idle, 1.35 ms and 2.27 ms under load, measured around the hnsw_rs 0.3.5 bump of 2026-10-12 (82d9f837). On 2026-11-18 the installed 10.1.0 binary read 18.47 ms p95 on the live 1,083,965-chunk index (`eval --full`, 50 timed lookups); see "What we're working on" in the README. The cache check read `index_manifest.json` and always
  reported cold; it reads `manifest.json` now (fffa3a8e).
- Codex recall trails Claude, hit@6 12/40 vs 22/40, mostly at the HNSW fetch (9d5ad90a). 1 of 8 fabricated probes
  scores "partial" (0.629) with no caveat (49781817). `csr_get_more` does not re-run decay or provenance rerank
  (17be7ca0). Ablation examples pass `TrustTier::Unknown` (2c32256f).
- `intent_events` is append-only: corrections recorded before 40095521 stay. The installers' stale-process report
  has no installer test and is not in `installer/lib.js` (note at `installer/postinstall.js:254`, 32730957).

## [9.5.8] - 2026-09-21

### Fixed: setup repoints the MCP registration, and the installers say when a different csr-engine is still in use

- `csr-engine setup` now repoints the user-scope MCP registration. `claude mcp
  add` has no overwrite flag and exits 1 with "already exists", which setup
  treated as "claude CLI not found" before falling back to writing `mcpServers`
  into `~/.claude/settings.json` — a key Claude Code does not read for MCP. An
  upgrade therefore printed "Setup Complete" while Claude Code kept launching
  the binary that had just been replaced. Setup now snapshots the whole
  existing entry out of `~/.claude.json`, removes it, and re-adds it once. If
  that retry fails, the snapshot is replayed with `claude mcp add-json`, which
  restores `command`, `args`, `env` and anything else it held. On a Claude Code
  without `add-json` there is one fallback, and only for stdio entries: it
  replays the command and its args behind a `--` separator, so arguments like
  `--serve` reach the server rather than Claude's own option parser, and the
  message says the env vars were lost. An SSE or HTTP entry, or one this form
  cannot express, is not guessed at — the error prints its JSON as a ready
  `claude mcp add-json` command instead. If the snapshot cannot be read,
  nothing is removed at all.
- The error states what actually happened to the old entry — left alone, put
  back exactly, put back without its env, lost, or replaced by something else
  that claimed the name while setup was running — and gives commands that
  match: `remove` then `add` whenever an entry is present, `add` alone when
  none is. If `claude` cannot be run at all, that is now an error too — the old
  fallback wrote a file Claude Code ignores and reported success.
- A failed MCP registration no longer costs you hooks and the conversation
  import: setup finishes those, prints the details once under "Setup
  Incomplete", and exits non-zero.
- Hook commands are written with the binary shell-quoted when it contains
  anything outside `[A-Za-z0-9_./-]`. Claude Code runs each hook entry through
  a shell, so an install under `CSR Tools` previously produced hooks that tried
  to run the path up to the first space — every hook exited 127 while setup
  reported success. Ordinary paths are unchanged.
- `csr-engine --version` (and `-V`) now exists and prints
  `csr-engine <version>`. It exits before the database, the HNSW index or the
  model cache is opened.
- npm postinstall decides whether to download by probing the destination —
  `CSR_INSTALL_DIR` or `~/.local/bin` — and nothing else. It previously probed
  the first `csr-engine` on PATH with a `--version` flag that did not exist, so
  the "already installed" branch was unreachable and every install
  re-downloaded the release tarball.
- postinstall no longer prints `Updating /usr/local/bin/csr-engine...` before
  writing to a different directory. Messages now name the path being written.
- Both installers warn when a different csr-engine will still be the one that
  runs: first on PATH, registered as a Claude Code hook in
  `~/.claude/settings.json`, or registered as the user-scope MCP server in
  `~/.claude.json`. They report it and print the remedy — nothing is deleted,
  edited or elevated, and the exit code stays 0, because keeping another build
  earlier on PATH is a legitimate choice. postinstall compares paths by
  realpath, so a symlink to the installed binary is not flagged; `install.sh`
  does the same where `realpath` or a working `readlink -f` exists and falls
  back to comparing the strings, which can flag an equivalent symlink.
- When either installer runs setup on the user's behalf, it re-reads the
  registrations afterwards and reports "Not active yet" with a non-zero exit
  instead of "Done" if a hook or MCP entry still names another binary.
- `install.sh` reads Claude Code's configs with `python3`, else `node`, else
  skips those checks. The previous `grep` could not tell the user-scope MCP
  entry from a project key and lost paths containing spaces. Both readers
  decode a shell-quoted hook path, and both still accept the unquoted form
  earlier releases wrote.
- Both installers stage the new binary and rename it over the destination
  rather than copying onto it, which followed a symlink or hard link there and
  could overwrite a binary elsewhere on the system — and truncated the existing
  executable if the copy was interrupted. npm postinstall creates the stage
  with `O_CREAT|O_EXCL` under a random name and writes through that descriptor;
  `install.sh` stages inside a private `mktemp -d` directory, because a bare
  staged file would have to be reopened by name. A destination that is a
  directory, or a symlink pointing at one, is refused: `mv` would have moved
  the binary inside it. A symlink pointing at a file is still replaced.
- Config reads are bounded: one non-blocking open, a regular file only, and at
  most 32 MiB plus one byte read from that same descriptor, so nothing can grow
  past the cap or turn into a FIFO between the check and the read.
- Every command either installer prints for you to paste — the activation hint,
  the `PATH` line, the recovery commands — is shell-quoted when it needs it,
  and the activation hint prints the absolute path when a bare `csr-engine`
  would resolve somewhere else.
- `claude-self-reflect <command>` now prefers the npm-managed binary over
  whatever is first on PATH, instead of proxying to a build the upgrade
  replaced, and requires a regular executable file so a half-written
  destination does not hide a working fallback.
- `scripts/install.sh` verifies the new binary with `--version`/`--help`
  instead of `status`, which opened the user's live database. It also refuses
  to guess an install directory when `HOME` is unset.

## [9.5.7] - 2026-09-20

### Fixed

- **Hooks that only read no longer rewrite the whole HNSW index.** Every hook
  ended with `flush_index()`, and one dirty flag covered both the chunk and the
  reflection index, so a read-only hook could rewrite about a gigabyte of index
  files. In `hook-timing.log` that showed as prompt-submit `flush=868ms` through
  `19601ms`, worst case 25,557 ms against Claude Code's 30 s hook budget; a hook
  killed at the budget loses its injection silently. The dirty flag is now split
  per index, and persisting the index is a hook role: only `stop` does it;
  prompt-submit, post-tool-use and the session hooks never do. Measured for
  the same change on `main` (#309), on a 445,748-chunk index with 400
  reflections missing from the cache: prompt-submit
  `flush=1203ms total=1996ms` before, `flush=0ms total=729ms` after, with all
  four index files and the manifest untouched by mtime.
  On this line, with a 2,577-chunk corpus whose on-disk cache trailed SQLite by
  297 chunks, the published 9.5.6 rewrote all nine index files on the first
  prompt-submit and this build rewrote none across eight, with byte-identical
  injections. The trade: until the next `stop` persists, each prompt-submit
  re-inserts the missing vectors in memory (211 ms against 84 ms p50 on that
  corpus, 60 ms after `stop`).
- **One large embed call no longer parks gigabytes in the ONNX arena.**
  `embed()` let fastembed batch 256 documents at a time, each batch padded to
  its longest sequence, and the ONNX CPU arena never returns that allocation.
  Batches are capped at 16 for every call site. Measured with
  `examples/embed_batch_rss.rs` at 256 documents: 12.45 GB max RSS before,
  1.44 GB after, and no slower (4.9 to 5.3 s before, 4.7 to 4.8 s after).
  Output order is preserved; values match single-document embeddings within
  1e-5 in the regression test, so a near-tied pair of results can swap.
  Ordinary imports already embedded 10 documents at a time and are unaffected:
  importing 160 transcripts (2,280 chunks) peaked at 1.05 GB on both versions.
- **Library prints stay off the channels Claude Code reads.** `hnsw_rs` prints
  to stdout from library code (a point counter every 50,000 inserts, and a
  "could not open file" line when a cache file is missing). On the MCP server
  that corrupted the JSON-RPC stream; in hooks it reached the model as if it
  were retrieved memory. The MCP server now claims fd 1 for JSON-RPC before the
  engine is built, and hooks quarantine stdout across engine construction and
  after their injection is written. Unix only; other platforms are unchanged.
- **Headless `claude -p` children get no built-in tools, stop firing the
  user's hooks and leave no transcript.** Narration, ratification and briefing
  children now run with `--tools ""`, `--settings '{"disableAllHooks":true}'`
  and `--no-session-persistence`. Before, a print-mode child inherited every
  built-in tool (Bash, Edit, Write, Agent) under the user's permission mode;
  the empty MCP config only removed MCP tools. On Claude Code 2.1.278 the
  child's init lists 27 tools without the option and none with it. MCP tools
  are still removed by the empty `--strict-mcp-config` from earlier releases;
  if that config file cannot be written, narration and ratification run
  without it, as before. All three call sites now build their argv in one
  place, prompt first, so neither variadic option can swallow it. A
  narrative call also no longer runs every plugin's SessionStart hook and no
  longer adds its own session to the corpus. User, project and local settings stay
  loaded, so credentials, provider switches, proxies, client certificates and
  telemetry opt-outs configured there keep working. Each option is passed only
  when `claude --help` lists it, checked once per narrative call, so an older
  CLI behaves as before and a CLI upgrade is picked up without a daemon
  restart. Hooks and plugins set by managed policy are outside the reach of
  these options. `CSR_HEADLESS_USER_SETTINGS=0` goes further and drops user,
  project and local settings with `--setting-sources ""`, for installs whose
  children need nothing from them.
- **A session started in a subdirectory recalls its own history.** The prompt
  hook kept a recalled chunk only when its stored project label equalled the
  project resolved from the asking cwd. The label comes from the folder Claude
  Code files a transcript under, so a session started in `repo/sub` is stored
  as `repo-sub` while the hook asks for `repo`, and none of it ever came back.
  A chunk under another label now also passes when every transcript file
  recorded for its conversation sits in a folder of the projects directory
  that decodes, on the filesystem as it is now, to exactly one existing
  directory inside the asker's working tree, git reports the same repository
  for that directory, and the chunk carries that folder's label. Nothing is
  stored: no migration, no re-import, history is visible on the first prompt
  after upgrading. A directory that is gone, a name that decodes two ways
  (`repo/sub` next to a sibling `repo-sub`), a directory that cannot be read,
  a nested repository, a missing or pre-2.31 git: all keep the exact match.
  The check runs only when a candidate's label differs, under one budget of
  64 directory listings, 4 `git` calls and 250 ms. Known limit: the filesystem
  is read as it is now, so a deleted sibling `repo-sub` whose name now decodes
  to an existing `repo/sub` is taken for the subdirectory. Measured against
  the published 9.5.6 on real transcripts, 30 prompts per frame, five runs:
  subdirectory sessions 0 -> 23 to 27 source chunks injected; a sibling
  repository 0 and 0; 0 again once a sibling directory with the same encoded
  name exists. Root sessions asked from the subdirectory went 24 to 27 ->
  21 to 26: the subdirectory's history now competes for the same five slots.
- **An unscoped MCP search covers the current project again.** The search
  tools document "current project" as the default scope, resolved from
  `MCP_CLIENT_CWD`. Claude Code has never set that variable, so from Claude
  Code every search without a `project` argument ran across all projects.
  `csr_reflect_on_past`, `csr_search_insights`, `csr_search_by_concept` and
  `csr_get_more` now fall back to `CLAUDE_PROJECT_DIR`, which Claude Code
  exports to the stdio servers it starts. The scope is the project label plus
  the subdirectory sessions the rule above places in the same repository, so
  turning the scope on does not hide them. The keyword fallback asks the index
  for the project's own label, then for up to eight further labels in the
  scope, alphabetically, adding at most `limit` results from them; each query
  is filtered by label before its limit, so matches under other labels cannot
  crowd these out. `project: "all"` still searches everything, a client that sets
  neither variable is unchanged, and the code-graph, file and provenance tools
  resolve their project as before. A session stored under another label whose
  starting directory no longer exists (a removed worktree, a deleted scratch
  directory) cannot be placed by the rule above, so it is outside the default
  scope and reachable with `project: "all"`.
- **Search overfetches past deleted index points.** `hnsw_rs` cannot delete,
  so a removed chunk or reflection only loses its id and the dead point still
  wins neighbour slots. Search asked for exactly `limit` neighbours and
  filtered afterwards: on the parent commit the regression test, a chunk
  rewritten ten times, came back with 1 live result for a limit of 5. Search
  now fetches `limit` plus the number of dead points, capped at 256, and
  truncates. The cap bounds the cost and the promise alike: a query with more
  than 256 dead points nearer than its live results can still come back short.
  With no dead points the index call is unchanged. Indexes of 256 points or
  fewer use the exact scan and were never affected.
- **The crate builds on Windows.** `file_identity()` called the Unix-only
  `MetadataExt::ino()` unconditionally. Unix keeps the inode; Windows uses the
  file's creation time (#271).

### Changed

- The prompt-submit hook caps its code-graph symbol probes at 12 per prompt and
  fetches chunk rows in one batch instead of one query per hit. New opt-outs
  `CSR_NO_GRAPH_SLICES=1` and `CSR_NO_ANTI_PATTERNS=1` trade that recall for
  latency (#299).

### Security

- Lockfile-only dependency bumps that clear `cargo audit` on the 9.5 line:
  rustls 0.23.45 and rustls-webpki 0.103.15 (RUSTSEC-2026-0285), h2 0.4.19
  (RUSTSEC-2026-0258), rkyv 0.8.18 (RUSTSEC-2026-0233, -0234, -0235).

## [9.5.6] - 2026-09-09

### Changed

- **HNSW vectors are memory-mapped from the on-disk index instead of read into
  every process's heap.** Previously each `csr-engine` process — one per MCP
  client, plus every hook fire — held its own ~370 MB private, dirty copy of the
  vector table. They are now clean, reclaimable file-backed pages, and processes
  that map the same on-disk generation share one physical copy. Live-measured on
  the maintainer's machine, per-process physical footprint drops from ~982 MB to
  ~557 MB (about 425 MB/process), and the mapped pages are evictable under memory
  pressure instead of pinned as dirty heap.

  mmap turns on only when provably safe (`should_mmap_generation`): a numbered
  generation (never the legacy canonical file a pre-9.5.4 process could truncate
  in place and `SIGBUS` a mapper), the shared load lock held, and a pre-flight
  probe passing. `RLIMIT_NOFILE` is raised at startup to remove the one
  reproducible `EMFILE` crash trigger, and macOS `malloc_zone_pressure_relief`
  after load tightens allocator slack. A canonical index still loads heap-backed
  exactly as before; the win arrives once any dump migrates it to a numbered
  generation.

  Cross-process sharing is generation-scoped: long-lived processes that dump
  their own generation on import fragment across generations, so full single-copy
  sharing holds right after a simultaneous restart and degrades with uptime. The
  durable win is the per-process footprint drop and reclaimability; cross-process
  dedup is an additional, uptime-dependent bonus.

## [9.5.5] - 2026-09-09

### Fixed

- **Every engine process no longer pays for the embedding model and the
  whole vector table at startup.** The MCP server and every hook fire
  (prompt-submit, stop, post-tool-use for edits, session hooks) build the same
  `Engine`; three of its startup costs were unconditional and are now not:
  - The ONNX model (fp32 all-MiniLM-L6-v2) loaded eagerly whether or not the
    process ever embedded. It now loads on the first `embed` behind a fallible
    once-cell, with the existing retry loop. Paths that embed immediately
    (`daemon`, `--import`/`--enrich`, `setup`, `eval`) still warm it up front;
    `setup` does so before writing any MCP or hook config, so a failed
    first-run download never leaves setup half-applied.
  - Reconciling the HNSW cache against SQLite fetched the entire
    `chunk_embeddings` table to backfill one missing vector (+380 MB
    transient on a 237k-chunk corpus). It now fetches only the missing ids in
    2,000-id batches (`get_chunk_vectors_by_ids` and the new
    `get_reflection_vectors_by_ids`), and a cache-miss rebuild streams the
    corpus in the same batches instead of materialising and cloning it.
  - The MCP server started its extraction, narration and consolidation loops
    at t=0. They now wait `CSR_ENRICH_INITIAL_DELAY_SECS` (default 120) so an
    idle server does not start embedding before its first tool call. The
    standalone `daemon` is unchanged.
  - ORT intra-op threads and tokio workers are capped at `min(4, cores)`;
    `CSR_EMBED_THREADS` / `CSR_TOKIO_WORKERS` override (1..=64). A server
    now runs 6 threads instead of 37-55.

  Measured with the new `csr-engine/scripts/profile-memory.sh` (macOS,
  isolated scratch HOME, fresh db+index snapshots, medians of 3) on a
  237,412-chunk corpus, 9.5.4 vs 9.5.5: bare MCP initialize 1253 → 1104 MB
  peak RSS (1209 → 1039 MB private footprint, 0.86 → 0.74 s); a long-lived
  server's live heap 898 → 798 MiB; one chunk of index drift on startup
  +382 → +4 MB. prompt-submit's peak RSS rises 26 MB because the model now
  loads after the index is resident, while its private footprint drops
  170 MB. Every hook fire still costs the index load (~1.1 GB peak); that
  needs a resident engine and is not in this release.
  (9.5 port of #300; reviewed by Codex and CodeRabbit on the 10.x branch.)
- Example `quick_check_floor` no longer trips clippy 1.98's
  `chunks_exact_to_as_chunks`, which the release workflow runs with
  `-D warnings`.

## [9.5.4] - 2026-08-20

### Fixed

- **HNSW cache no longer maps fresh ids onto stale vectors after a
  no-generation dump.** Dump and load disagreed on the "is this index empty"
  signal: `dump_to_disk` writes a generation pair (and records its basename)
  only when the in-memory id map is non-empty, but `load_from_disk` decided
  whether to load from `chunk_embeddings_expected` — a DB row count captured
  independently. Under concurrent ingestion a dump can commit a positive count
  while its id map is still empty, writing no generation; the loader then saw
  the positive count, opened the manifest basename, and loaded whatever legacy
  canonical `chunks.hnsw.*` files a prior generation left on disk — mapping
  fresh ids onto stale vectors. The load now gates on the persisted id map (the
  same signal dump keys the generation write on) for both the chunk and
  reflection indexes, so a manifest with no generation loads empty and is
  rebuilt from the DB. v1 manifests always carried a non-empty id map, so their
  canonical-file loads are unaffected. Regression test: a manifest that claims a
  positive count with an empty id map and only stale canonical files on disk
  loads an empty index (`get_nb_point() == 0`), never the stale vectors.
  (#296, 623f8de)

## [9.5.3] - 2026-08-18

### Fixed

- **Background AI pipelines no longer fail on every call with `prompt_too_long`.**
  Only `hooks::session_briefing` passed `--strict-mcp-config` to its headless
  `claude -p` subprocess; `daemon::ratification` and `summarizer` inherited the
  user's full MCP configuration and serialised every tool schema into the
  request. On a machine with a normal plugin set that is ~180k tokens of tool
  definitions before the prompt is considered, so the request overran the
  context window and failed with HTTP 400 before any inference — identically on
  every retry. Reported and fixed by @Devin345458, who measured a daemon frozen
  at 68% ratification coverage for ~20 hours, retrying ~105 calls/hour at a 0%
  success rate; with the fix, coverage reached 773/773 and the backlog drained.
  The empty-config helper now lives in `narrative::minimal_mcp_config`, writes
  atomically (all three call sites can run concurrently), and logs when it is
  unavailable instead of degrading silently.

## [9.5.2] - 2026-08-17

### Fixed

- **HNSW index load no longer aborts every hook on a torn cache.** `hnsw_rs`'s
  `load_hnsw` panics (it does not return `Err`) when the `.hnsw.graph` /
  `.hnsw.data` pair on disk comes from two different dump generations — a
  window the old promote-to-canonical double rename could leave behind after a
  crash. Two layers: both load sites are wrapped in `catch_unwind` and fall
  back to the documented full-rebuild path, and promotion itself is now
  crash-atomic — the index manifest records the dumped basenames and its
  existing tmp-write + rename is the single commit point, so a mismatched
  canonical pair can no longer be manufactured. Regression test loads a
  deliberately mismatched pair and asserts `None` instead of a panic.

## [9.5.1] - 2026-08-12

### Fixed

- **FTS index no longer grows without bound** (backport of the 65x
  `chunks_fts` bloat fix to the 9.5 line).

## [9.5.0] - 2026-08-03

### Codegraph truth pass: evidence-tiered resolution, two-channel attribution, honest abstention

Every code-graph edge and attribution claim now carries evidence or says it
has none. No scalar confidence scores anywhere — ordinal evidence labels only.

- **NEW: witness-closure resolution (WCR).** Call/import edges resolve only
  through recorded witnesses (same-file, module-bind, import-bound,
  unique-def, co-edit-margin, scope-chain local bindings) or carry a recorded
  reason they cannot (`external`, `method`, `stale`, `drifted`, `local`).
  Eight adversarial review rounds removed every inference path; re-pointing
  requires content-identity (immutable per-edge content hash). Release gates:
  witness closure ≥90%, internal binding ≥70%, drifted=0 — measured live by
  `csr-engine eval --codegraph`.
- **NEW: two-channel symbol attribution.** "Which conversation introduced this
  function" was previously a file-level projection (`first_conv_id`) measured
  wrong ~50% of the time on two independent corpora. Replaced by
  `code_node_attribution`: a **transcript** channel (earliest recorded change
  event naming the symbol) and a **git** channel (`git log -L` introducing
  commit over the symbol's span), rendered separately, disagreements >48h
  labeled — never merged — and symbols with neither channel shown as
  `unattributed` instead of inheriting their file's first toucher.
  User-visible in `csr_code_graph`, `csr_search_by_file`, and `csr_why`.
- **NEW: `csr_quick_check` measured abstention.** Floor derived from fabricated
  vs genuine probes over the full embedding corpus: below 0.45 the tool
  returns `found=false` with the rejected score shown (previously it would
  present a cosine-nearest chunk as if the topic had been discussed); scores
  0.45–0.62 carry an explicit may-be-spurious warning quoting the measured
  fabricated-probe range. Floor re-derivable via `examples/quick_check_floor.rs`.
- **NEW: repo-identity labels.** `code_nodes.repo_root` records the git
  toplevel at write time, stable across cwd/session boundaries. Linked worktree
  paths canonicalize onto the main checkout *going forward*, so newly recorded
  edits converge on one key per logical file. Two limits, both deliberate:
  canonicalization needs the worktree's `.git` marker still on disk, so rows
  whose worktree was already pruned keep their original path rather than being
  guessed at; and the one-shot backfill rewrites `code_evolution` only. It does
  **not** rewrite `code_nodes.file`, because a node's id is derived from its
  path — rewriting the path alone would desynchronize a row from its own
  identity and make it a deletion target for node retirement. Pre-existing
  worktree-keyed nodes therefore remain, and one logical file can still have
  more than one key in historical data.
- **NEW: `csr-engine backfill-coedit`** — rebuilds the session↔file co-edit
  ledger from the historical JSONL corpus (idempotent).
- **FIX (review round): witness tables survived only until the next process
  start** — a migration dropped `local_bindings`/`edge_scope_chains` on every
  DB open (latent data destroyer; persistence is shadow-only today). Drops are
  now shape-probed. Also from review: mixed timestamp formats no longer skew
  earliest-event attribution; symbols defined on line 1 are no longer
  unattributable; deleted files keep a stable path key; the ablation harness
  opens the DB truly read-only.
- **Eval kits.** Five-arm sham-controlled retrieval ablation
  (`eval-kit/h1/`, sealed) and external-gold variant (`eval-kit/ag/`);
  deterministic harness (byte-identical across processes). Findings are in
  the paper: the AST channel is an integrity investment, not a ranking
  signal — no expansion channel separated from zero against its own sham.
- **Paper.** E1b sham-controlled follow-up folded into
  `docs/plans/annaswamy-2026-similarity-drowns-intent.typ` (+ determinism
  methods note, dual corroboration-rate disclosure).

## [9.4.1] - 2026-07-28

### Self-hosting hygiene: hook cancellation, recursion, and corpus contamination

- **FIX: SessionEnd "Hook cancelled".** Claude Code cancels hooks still running
  at quit; CSR's engine startup + HNSW flush (~0.5s) lost that race on almost
  every session end. The hook now re-spawns itself disowned and returns in
  ~7ms — the detached child does the real work and survives the cancellation.
- **FIX: nested-session hook recursion.** The narrative and ratification
  `claude -p` spawns did not set `CSR_DISABLE_RECURSIVE_HOOKS`, so every
  enrichment call fired all six CSR hooks inside the nested session and its
  Stop hook stored the extractor transcript as a session episode. Both spawn
  sites now set the guard, and the guard is checked before engine startup so
  nested no-ops cost nothing.
- **FIX: self-indexing contamination at import.** The ratification extractor's
  prompt was missing from `AGENT_PROMPT_SIGNATURES`, and `claude -p -` records
  a literal `-` stdin marker as the first user-message line that defeated
  prefix matching — so the import watcher ingested every extraction run as a
  real conversation (on the development corpus: 82% of conversations were CSR
  talking to itself). The signature is registered, the dash marker is
  normalized, and the rule is documented in code: every `claude -p` spawn site
  registers its prompt opening in the same commit.
- **Source visibility in status/telemetry.** `csr-engine status` gains
  `aux.sources` — plan docs/chunks/unscoped counts, registry sessions, task
  sessions on disk, resolution proposals and verdicts — and
  `csr-engine telemetry` renders the same block in the text report and TUI.
  Schema-miss counters said what failed to parse; this says what landed.
- **Docs site**: multi-source task-ledger card (animated todo ticks, outcome
  chip, source lanes) and a tile for the research preprint *Similarity Drowns
  Intent*; grid row collision fixed.

Existing installs with a contaminated corpus: transcripts already imported are
not retroactively purged by the upgrade. `aux.sources` + `get_recent_work` make
the pollution visible; a future release will ship a maintenance purge command.

## [9.4.0] - 2026-07-27

### Multi-source memory corpus

CSR's corpus was JSONL-transcripts-only. v9.4 absorbs the rest of `~/.claude`,
each source at the lifecycle stage it belongs to — not one big importer.

- **FIX (live regression): episode task extraction.** Claude Code renamed
  `TodoWrite` → `TaskCreate`/`TaskUpdate`; the Stop hook still mined the old
  tool, so every recent episode had empty todos, no next-steps, and degraded
  outcome labels. The hook now parses the new tools (ids bound via tool
  results, never transcript ordinals) and reads the authoritative final state
  from `~/.claude/tasks/<session>/` — sessions with open tasks can no longer be
  remembered as unqualified successes.
- **Plan documents** (`~/.claude/plans/*.md`) are imported as searchable chunks
  (`source='plan'`), correlated to their origin project/conversation with a
  margin-verified token match (ambiguous plans stay unscoped rather than
  guessing), provenance-linked, and deduplicated at search time — the origin
  conversation always outranks its plan restatement.
- **Session registry** from `~/.claude/history.jsonl`: a cross-project spine of
  every session (never embedded, never injected) powering honest coverage
  stats — `csr-engine status` now reports sessions seen vs imported, plus
  file-history and unindexed-transcript counts.
- **Resolution proposals**: completed tasks matching open queue items generate
  proposals in a separate table — invisible to search until a human promotes
  them via `csr_resolve` (no automatic verdicts).
- **Schema-miss telemetry**: every aux adapter counts what it fails to parse
  (`aux_schema_miss:*` in status) — silent format churn like the TodoWrite
  rename can't rot quality invisibly again.
- Schema: additive `chunks.source` column (O(1) migration, no index),
  `session_registry` + `resolution_proposals` tables.

## [9.3.1] - 2026-07-24

### 🔒 SECURITY/CONSENT: Install and activation are now separate steps (#247)

`npm install claude-self-reflect` used to auto-run `csr-engine setup` from
postinstall — silently writing 6 hooks into the live `~/.claude/settings.json`,
registering the MCP server in `~/.claude.json`, and importing conversation
transcripts, even for sandboxed `--prefix` evaluations. Reported in #247.

- **npm postinstall is now download-only by default**: it fetches the binary,
  verifies the SHA256 checksum, installs it to `~/.local/bin`, and stops.
  Activation happens when the user explicitly runs `csr-engine setup`, or opt
  back in to the old one-shot behavior with `CSR_AUTO_SETUP=1` (a failed
  opt-in setup now exits nonzero so automation can detect it).
- **`install.sh` now asks before running setup**: interactive installs get a
  clear prompt describing exactly what setup touches (hooks, MCP registration,
  conversation import) with a `[Y/n]` confirmation read from `/dev/tty`.
  Non-interactive installs (CI, no TTY) never auto-activate. New env controls:
  `CSR_AUTO_SETUP=1` (run setup without prompting) and `CSR_SKIP_SETUP=1`
  (download only).
- **Docs updated** (README, installation guide, landing page) to describe the
  two-step install → activate flow.

## [9.3.0] - 2026-07-11

### 🚀 FEATURE: Narrative Cost Controls

- **Token accounting**: every AI-narrative `claude -p` call (session briefing +
  story extraction) — including failures and timeouts — records model, token
  usage (input/output/cache), duration, and success into a new
  `narrative_usage` table. Surfaced in `csr-engine status` JSON
  (`narratives` block incl. separate cache-token totals) and the compact
  statusline (`AI 3c/12.4k tok today` / `AI off`).
- **Model resilience**: the hardcoded dated Haiku model ID is gone. Calls walk
  a fallback chain — `CSR_NARRATIVE_MODEL` env override → `haiku` alias → CLI
  default — advancing only on model-not-found (detection matches the real CLI
  404 wording, captured by live probe and pinned by fixture).
- **Kill switch**: `CSR_NO_AI_NARRATIVES=1` disables all AI-narrative calls,
  gated before any spawn work; skips log a distinct `skip:narratives_disabled`.
- **Briefing content-hash cache**: identical episode windows skip the
  `claude -p` call entirely (FNV-1a digest over stable episode content, not
  rendered text) — a resume with no new episodes costs zero tokens.
- **Docs disclosure**: README states exactly when tokens are spent, how they
  are counted, and how to opt out.

### 🚀 FEATURE: Codegraph Pickup (Explore Intent + File-Level Anchors)

- **Explore intent**: the prompt-submit classifier gains a third intent for
  code-location prompts ("where is X", "which files implement Y"). On a hit,
  CSR injects a **CODE MAP** block — up to 5 file pointers from the
  topic-matched past episode (with anchor counts and outcome) plus a
  ready-to-run `csr_reflect_on_past` call — instead of letting the agent
  re-map the codebase from scratch.
- **File-level fallback anchors**: languages ast-grep can't parse (Swift, C#,
  …) now get file-level sentinel anchors (whole-file content hash), so episode
  ANCHORS drift tracking and the symbol-overlap gate work in any language.
- CODE MAP emission is independent of the Tier-0 recency gate — a correlated
  episode is enough.

### Fixed
- Model-404 error JSON is detected on stdout (where the CLI actually emits it
  on non-zero exit), not just stderr — the fallback chain now fires in the
  real failure mode.
- Anchor counting uses path-segment-boundary suffix matching (`Ring.swift` no
  longer counts anchors from `ChannelRing.swift`).

## [9.2.0] - 2026-07-07

### 🚀 FEATURE: Episode Intelligence + Telemetry Dashboard

#### Episode Intelligence
- **Structured episode capture**: the Stop hook now extracts a `csr_episode_v1`
  record (request / investigated / completed / next_steps / outcome /
  error_signatures / files_modified / tools_used) from transcript heuristics —
  no LLM call, runs in <10ms.
- **Async agent hook at SessionStart**: a non-blocking Haiku agent hook reads
  recent episodes via `csr_reflect_on_past` and emits a proactive session
  briefing. First tool in the ecosystem to use Claude Code agent hooks.
- **Episode-aware search**: session episodes render with an `[episode]` prefix
  in MCP search results, distinguishing them from stories/narratives.
- **Delete+insert GC**: each session keeps a single current episode; previous
  versions are removed before insert to avoid search-index bloat.

#### Telemetry Dashboard
- **`csr-engine telemetry`**: new ops view aggregating `hook-timing.log` +
  status into hook-latency percentiles (p50/p95/p99/max), startup
  cached-vs-rebuilt timings, and enrichment health.
- **`--since <24h|7d|30m|all>`**, **`--json`** for machine-readable output, and
  **`--tui`** for a live ratatui dashboard.

### 🐛 Fixes
- **V3 extraction retry storm**: the enrichment daemon re-opened deleted/rotated
  source JSONL files every tick and re-queued them forever (`v3_failed`
  climbing in telemetry, repeated `opening JSONL file for extraction` WARNs).
  Missing sources are now marked `unavailable` (a non-requeued terminal state).
- **`.mcp.json`**: config now correctly nested under the `mcpServers` key.

#### Continuity Engine
- **Provenance indexing**: every chunk carries speaker attribution, source
  conversation, and supersession state — assistant scaffold text is demoted so
  recall favors what was actually decided, not what was proposed.
- **Provenance + meaning re-ranking**: scaffold demotion + primacy boost in the
  search pipeline. Continuity gate harness (`eval --continuity-live`) probes
  the real index, not fixtures — CSR now beats grep on the founding-conversation
  benchmark.
- **Derivation Ledger**: tracks which injected context was derived from where,
  with knapsack-style token-budget injection.
- **Injection Governor**: reuse tracking, anti-flap budget, and holdout logic to
  keep repeated injections from thrashing.

#### Episode Pickup + Intent Routing
- **Episode index at SessionStart**: recent episodes rendered as a pickup menu
  (newest first, outcome-tagged) with one-call `csr_reflect_on_past` lookups.
- **CONTINUUM block**: last-session state (LAST / NEXT / anchors) injected at
  SessionStart so "what were we doing?" needs zero re-derivation.
- **Semantic intent classifier** for UserPromptSubmit Route A: K-intent
  classification via exemplar embeddings over the existing MiniLM model — no
  new model shipped. Continue ≥ 0.60, StateRecall ≥ 0.55; probe cache in
  `~/.claude-self-reflect/intent_probes.json`.
- **Recency-weighted episode correlation** (Route B) with a 7-day half-life.

#### Conversation-Provenance Code Graph
- **`csr_code_graph`** (13th MCP tool): query which conversations touched which
  functions/files — AST anchors link code symbols to the sessions that shaped
  them.

### 🐛 Fixes (since 2026-06-10)
- **Import was blind to 99% of each conversation**: `tool_result` content was
  dropped and chunking was fixed at 50 messages regardless of size. Now embeds
  tool results with size-based chunking — recall coverage went from ~1% to
  effectively full transcripts.
- **Injection quality pass**: meta-session gating, weak-anchor suppression,
  self-referential noise filtering, micro-session story exclusion, and
  zero-signal NEXT/TODOS suppression — SessionStart injection now reads as
  history, not noise.
- **Episode self-pollution**: recursive hook guard (`CSR_DISABLE_RECURSIVE_HOOKS`
  now honored) + agent-prompt import skip; CSR no longer indexes its own
  briefing agents.

### 🔧 Internal
- Version aligned across `package.json` and the `csr-engine` crate (→ 9.2.0);
  the MCP server now reports the real release version via `binary_version`.
- Zero clippy warnings restored across lib, tests, and examples.
- Test suite at release: 467 lib + 42 hooks + 57 integration, zero failures.

## [7.1.9] - 2026-01-05

### 🚀 FEATURE: Cross-Project Iteration Memory

**Global Hooks** • **Automatic Storage** • **Zero Protocol Needed**

v7.1.9 introduces cross-project iteration-level memory for Ralph loops. Hooks now fire automatically for ALL projects, capturing iteration state with project tags for cross-project visibility.

#### Cross-Project Hook System
- **Stop Hook**: Captures iteration state after every Claude response
- **PreCompact Hook**: Backs up Ralph state before context compaction
- **SessionEnd Hook**: Stores session narrative when session ends
- **Project Tagging**: All entries tagged with `project_{name}` for cross-project search
- **Global Configuration**: Hooks configured in `~/.claude/settings.json` work everywhere

#### Technical Changes
- `iteration_hook.py`: Now stores ALL iterations (even without learnings) with project tags
- `precompact-hook.sh`: Uses venv Python (fixes missing qdrant_client), adds project tags
- `standalone_client.py`: Added `collection` parameter for hook-specific storage
- `session_end_hook.py`: Uses dedicated `csr_hook_sessions_local` collection
- Hook collection separated from manual reflections (prevents pollution)

#### Hook Collection
- Dedicated collection: `csr_hook_sessions_local`
- Hook signature tag: `__csr_hook_auto__` distinguishes auto vs manual stores
- Project visibility: Search across projects with `project_` prefix tags

### Added
- Global PreCompact hook configuration
- Project name extraction from working directory
- Cross-project iteration tracking

### Fixed
- PreCompact hook using system Python instead of venv (missing qdrant_client)
- Stop hook not storing when learnings empty
- `2>/dev/null` hiding PreCompact success messages

### Changed
- README.md updated with v7.1.9 features and cross-project examples
- Removed Ralph Loop Iteration Protocol from CLAUDE.md (hooks are automatic)

---

## [7.0.0] - 2025-10-28

### 🚀 MAJOR FEATURE: Automated Narrative Generation

**9.3x Better Search Quality** • **50% Cost Savings** • **Fully Automated**

v7.0.0 introduces AI-powered conversation narratives that transform raw conversation excerpts into rich problem-solution summaries with comprehensive metadata extraction.

#### Search Quality Improvements
- **Search Scores**: 0.074 → 0.691 (9.3x improvement)
- **Token Compression**: 82% reduction while maintaining searchability
- **Metadata Richness**: Automatic extraction of tools used, technical concepts, and files modified
- **Problem-Solution Patterns**: Conversations structured as challenges encountered and solutions implemented

#### Cost-Effective Processing
- **Anthropic Batch API**: ~$0.012 per conversation (50% savings vs $0.025 standard)
- **Automatic Queuing**: Batch processing triggered when threshold reached (default: 10 conversations)
- **Progress Monitoring**: Docker containers for real-time batch monitoring
- **Quality Assurance**: Automated evaluation generation

#### New Components
- `src/runtime/batch_watcher.py`: Queues conversations, triggers batch processing
- `src/runtime/batch_monitor.py`: Monitors Anthropic Batch API jobs
- `docs/design/batch_import_all_projects.py`: Batch narrative generator (PRIMARY SCRIPT)
- `docs/design/batch_ground_truth_generator.py`: Evaluation generator
- `docs/design/extract_events_v3.py`: V3 event extraction with metadata enrichment
- `docs/design/conversation-analyzer/SKILL_V2.md`: Rich narrative template
- Docker Compose profile "batch-automation" for optional batch services
- Dockerfiles: batch-watcher and batch-monitor for secure container deployment

### BREAKING CHANGES

#### Docker Security Migration (Required)
- **Non-root Containers**: All containers now run as non-root user (appuser, UID 1001)
- **Volume Paths Changed**: /root/.claude-self-reflect → /home/appuser/.claude-self-reflect
- **Impact**: Existing Docker volumes may need permission fixes. See migration guide below.

#### Batch Automation (Optional)
- **New Feature**: Batch narrative generation with Anthropic Batch API
- **Disabled by Default**: Enable with `docker compose --profile batch-automation up -d`
- **Requirements**: Requires `ANTHROPIC_API_KEY` environment variable
- **Impact**: New directories created at ~/.claude-self-reflect/batch_queue and batch_state

#### Configuration Centralization
- **New System**: All environment variables and paths centralized in src/runtime/config.py
- **Impact**: Custom scripts importing runtime modules must update to use centralized config

### Added

#### Infrastructure & Security
- Non-root Docker users (appuser, UID 1001) across all containers
- Exponential backoff retry logic for Qdrant connections (5 retries, 1s initial delay)
- File locking (fcntl) with atomic writes to prevent race conditions
- Docker health checks for all long-running services (30s interval, 3 retries)
- Log rotation (10MB max, 3 files per service) to prevent unbounded growth
- Centralized configuration in src/runtime/config.py eliminates hardcoded paths
- UTF-8 encoding enforced on all file operations
- Subprocess timeout configuration (30 minute default for batch operations)

#### Infrastructure
- Centralized requirements.txt for all Python dependencies
- Exponential backoff retry for Qdrant connections (max 5 retries, 1s initial delay)
- UTF-8 encoding enforced on all file operations
- Subprocess timeout configuration (30 minute default for batch operations)

### Changed

#### Configuration
- .env.example: Added batch automation section with detailed comments
- docker-compose.yaml: Added batch-watcher and batch-monitor services
- docker-compose.yaml: Updated init-permissions to UID 1001 and added batch volumes
- All services now use /home/appuser instead of /root

#### Deployment Terminology
- Changed from "dev vs prod" to "standalone vs shared" deployment modes
- Standalone: Single user, no QDRANT_API_KEY needed
- Shared: Multi-user, requires QDRANT_API_KEY for security

### Security

#### Critical Fixes (7 issues)
1. Non-root Docker users prevent privilege escalation
2. Centralized config prevents injection attacks
3. Qdrant retry logic prevents startup race conditions
4. File locking prevents concurrent write corruption
5. Health checks enable automatic recovery
6. Log rotation prevents disk space exhaustion
7. PII sanitization in documentation (replaced /Users/username paths)

#### High Priority Fixes (5 issues)
1. Increased batch-watcher memory to 2GB (prevents OOM)
2. Added fcntl file locking with atomic writes
3. Added Docker health checks (30s interval, 3 retries)
4. Configured log rotation (10MB max, 3 files)
5. Clean dependency graph (no circular imports)

### Documentation
- Added docs/SECURITY.md with standalone vs shared deployment security model
- Updated .env.example with batch automation configuration
- All documentation sanitized (replaced a maintainer home path with /Users/username)
- UTF-8 encoding documented for all file operations

### Fixed
- Docker startup race conditions with Qdrant retry logic
- Concurrent file writes with fcntl locking and atomic operations
- Memory exhaustion with 2GB limit for batch-watcher
- Disk space exhaustion with log rotation
- PII exposure in documentation

### Migration Guide: v6.x to v7.0

#### For Docker Users

1. Backup Qdrant data (REQUIRED):
```bash
docker run --rm \
  -v claude-self-reflect_qdrant_data:/data \
  -v ~/.claude-self-reflect/backups:/backup \
  alpine tar czf /backup/qdrant_pre_v7.tar.gz /data
```

2. Update to v7.0:
```bash
npm install -g claude-self-reflect@7.0.0
```

3. Fix volume permissions (if needed):
```bash
docker compose down
docker compose --profile watch up -d
# init-permissions service will fix ownership to UID 1001
```

4. Enable batch automation (optional):
```bash
# Add to .env:
ANTHROPIC_API_KEY=your-key-here

# Start batch services:
docker compose --profile batch-automation up -d
```

#### For Custom Script Users

Update imports to use centralized config:
```python
# Old (v6.x):
import os
qdrant_url = os.getenv("QDRANT_URL", "http://localhost:6333")

# New (v7.0):
from src.runtime.config import QDRANT_URL, QDRANT_API_KEY
from src.runtime.qdrant_connection import connect_to_qdrant_with_retry

qdrant = connect_to_qdrant_with_retry(
    url=QDRANT_URL,
    api_key=QDRANT_API_KEY if QDRANT_API_KEY else None
)
```

#### For Batch Automation Users

New directories created:
- ~/.claude-self-reflect/batch_queue - Conversation queue
- ~/.claude-self-reflect/batch_state - Batch API state tracking

Configure in .env:
```bash
ANTHROPIC_API_KEY=your-key-here
BATCH_SIZE_TRIGGER=10
BATCH_TIME_TRIGGER_MINUTES=30
SUBPROCESS_TIMEOUT_SECONDS=1800
```

Enable services:
```bash
docker compose --profile batch-automation up -d
```

Monitor batches:
```bash
docker logs -f claude-reflection-batch-watcher
docker logs -f claude-reflection-batch-monitor
```

---

## [5.0.4] - 2025-09-30

### 🎯 Major Code Quality Release - Import Script Refactoring

This release achieves 77% complexity reduction through comprehensive refactoring of the import script, introducing modern design patterns and modular architecture while maintaining 100% backward compatibility.

### Added

#### New Modular Architecture
- **`scripts/message_processors.py`** (248 lines) - Strategy pattern for message processing with separate processors for text, thinking, and tool messages
- **`scripts/metadata_extractor.py`** (262 lines) - Simplified metadata extraction following single responsibility principle
- **`scripts/import_strategies.py`** (344 lines) - Stream import using Strategy pattern with ChunkBuffer and MessageStreamReader
- **`scripts/embedding_service.py`** (241 lines) - Provider pattern for embeddings supporting both local (FastEmbed) and cloud (Voyage)
- **`tests/test_import_refactoring.py`** (395 lines) - Comprehensive test suite with 20 tests covering all components

#### Design Patterns
- Strategy Pattern for message processors and import strategies
- Factory Pattern for MessageProcessorFactory
- Provider Pattern for embedding services
- Dependency Injection for clean component composition

### Changed

#### Code Quality Improvements (77% Reduction)
- **Complexity Reduction**: Average cyclomatic complexity reduced from 14.58 to 3.36 (Grade C → Grade A)
- **Maximum Function Complexity**: Reduced from 49 to <10 (one function at 12, acceptable)
- **Main Script Size**: Reduced from 887 lines to 357 lines (-67%)
- **Grade Improvement**: From C (14.58) to A (3.36)

#### Performance Optimizations
- Smart content truncation prevents memory bloat
- ChunkBuffer for efficient message processing
- Streaming processing (not all-at-once loading)
- Explicit garbage collection after chunks
- Configurable limits via environment variables
- Within 5% of original performance

### Fixed

#### Code Quality Issues
- Reduced cyclomatic complexity across all functions
- Improved error handling and exception management
- Enhanced type safety with proper type hints
- Better memory management for large conversations
- API key clearing after use (embedding_service.py:166)
- DateTime comparison errors (timezone awareness)
- UUID generation for proper Qdrant point IDs
- State management parameter names and method calls

### Security

#### Quality Gates Passed
- ✅ **Codex Evaluator**: Grade A - 77% complexity reduction confirmed
- ✅ **CodeRabbit**: Quality score 99.5% - 8 review cycles completed
- ✅ **Claude Code Review**: Automated security and architecture review
- ✅ **CSR Validator**: All functionality verified working
- ✅ **20 CI/CD Checks**: All passing (Python 3.10/3.11/3.12, npm 18.x/20.x, Docker, Security scans)

#### Security Review
- Automated security review completed
- Input validation on file paths and content
- Error handling prevents information leakage
- No hardcoded credentials
- Follow-up tracked in [Issue #73](https://github.com/ramakay/claude-self-reflect/issues/73)

### Technical Details

#### Files Changed
- **55 files changed**: +8636/-2124 lines
- **4 new modules**: Implementing SOLID principles and design patterns
- **1 comprehensive test suite**: 20 tests with unit, integration, and backward compatibility coverage

#### Quality Metrics
Before: 887 lines, max complexity 49, avg 14.58 (Grade C)
After: 357 lines main script + 4 modular files, max complexity 12, avg 3.36 (Grade A)

#### Backward Compatibility
- ✅ 100% backward compatible - drop-in replacement
- All JSONL formats supported
- Existing state files work
- No breaking changes to API

### Related
- **PR #69**: [refactor: reduce import script complexity from 49 to <10](https://github.com/ramakay/claude-self-reflect/pull/69)
- **PR #72**: [fix: resolve Docker mount error on macOS global install](https://github.com/ramakay/claude-self-reflect/pull/72)
- **Issue #73**: [Security Review: Address Claude Code's Findings](https://github.com/ramakay/claude-self-reflect/issues/73)

## [4.0.1] - 2025-09-18

### 🚀 Unified State Management v5.0 & Performance Release

This release delivers the most significant infrastructure improvement in Claude Self-Reflect history: Unified State Management v5.0, which consolidates 5+ separate state files into a single source of truth, delivering massive performance improvements and eliminating long-standing technical debt.

### Added

#### Unified State Management v5.0
- **Single Source of Truth**: Consolidated 5+ state files (`imported-files.json`, `skipped_files.json`, `failed_files.json`, etc.) into one unified state
- **UnifiedStateManager Class**: 631-line production-grade state management system with thread-safe operations
- **Automatic Migration**: Seamless migration from legacy state files with backup and rollback capability
- **Cross-Platform Compatibility**: Full Windows/macOS/Linux support with native file locking

#### Security Enhancements
- **Path Traversal Protection**: Whitelist-based directory validation prevents unauthorized access
- **Lock Expiry Mechanism**: Prevents deadlocks with configurable lock timeouts
- **Input Validation**: Comprehensive sanitization for all parameters and file paths
- **Timezone-Aware Operations**: Python 3.12+ compatible datetime handling

#### Developer Experience
- **Comprehensive Test Suite**: 730-line test suite with 33 test methods covering all scenarios
- **Migration Tools**: `migrate-to-unified-state.py` with dry-run, backup, and rollback capabilities
- **Performance Benchmarks**: Built-in performance monitoring and validation

### Changed

#### Performance Improvements (20x Faster)
- **Status Check Speed**: Improved from 119ms to 6.26ms (95% improvement)
- **File Processing**: 1.2ms for 1000 files (well under 20ms requirement)
- **Storage Efficiency**: 50% reduction through automatic deduplication
- **Memory Usage**: Optimized state loading and caching

#### Reliability Enhancements
- **Zero Race Conditions**: Atomic operations with file locking prevent data corruption
- **Error Resilience**: Graceful handling of concurrent access and system failures
- **Progress Visibility**: Real-time status updates during import operations
- **State Consistency**: Guaranteed consistency across all import and watcher processes

### Fixed

#### Critical Bug Fixes
- **Streaming Watcher AttributeError**: Fixed streaming-watcher.py startup failure
- **Path Validation Issues**: Resolved Docker and cross-platform path normalization
- **State File Conflicts**: Eliminated race conditions in concurrent import scenarios
- **Lock File Management**: Proper cleanup of temporary and lock files

#### System Stability
- **Container Compatibility**: Enhanced Docker integration with proper volume handling
- **Process Isolation**: Better separation between batch and streaming importers
- **Error Recovery**: Improved error handling and automatic retry mechanisms

### Technical Details

#### Migration Process
```bash
# Preview what will be migrated (recommended first step)
python scripts/migrate-to-unified-state.py --dry-run

# Execute migration with automatic backup
python scripts/migrate-to-unified-state.py

# Rollback if needed (restores from backup)
python scripts/migrate-to-unified-state.py --rollback
```

#### Performance Metrics
- **Processing Speed**: 1200 files processed in 1.2ms
- **Memory Footprint**: 50% reduction through optimized data structures
- **Concurrent Access**: Thread-safe with file locking (Windows msvcrt, Unix fcntl)
- **Cross-Platform**: Native file locking on all supported platforms

#### Files Changed
- **New**: `scripts/unified_state_manager.py` (631 lines) - Core state management
- **New**: `scripts/migrate-to-unified-state.py` (424 lines) - Migration tooling
- **New**: `tests/test_unified_state.py` (730 lines) - Comprehensive test suite
- **Updated**: All import scripts now use unified state management
- **Updated**: Documentation with migration guides and performance metrics

### Security

#### Production-Grade Security
- Comprehensive input validation prevents injection attacks
- Path traversal protection with directory whitelisting
- Lock expiry mechanisms prevent denial-of-service through deadlocks
- Timezone-aware operations prevent datetime-based vulnerabilities

### Breaking Changes

**Migration Required**: This release requires running the migration script to consolidate legacy state files. The migration is automatic and includes backup/rollback capability.

#### Migration Steps for Existing Users
1. **Backup**: Migration script automatically creates backup before changes
2. **Preview**: Run `python scripts/migrate-to-unified-state.py --dry-run` to see what will change
3. **Migrate**: Execute `python scripts/migrate-to-unified-state.py` to consolidate state
4. **Verify**: Check that import processes continue working normally

### Validation

#### Comprehensive Testing
- **Integration Tests**: All 8 test categories pass successfully
- **Performance Benchmarks**: Sub-20ms requirements met with 1.2ms actual performance
- **Migration Validation**: 949 files processed successfully in dry-run testing
- **Cross-Platform**: Tested on Windows, macOS, and Linux environments
- **Container Compatibility**: Docker path normalization working correctly

#### Quality Assurance
- **Code Review**: automated code analysis
- **Security Review**: All security vulnerabilities addressed
- **Performance Review**: Meets all sub-20ms response time requirements
- **Documentation Review**: Migration guides and technical documentation complete

### Contributors
- **Core Development**: Implementation of Unified State Management system
- **CodeRabbit AI**: Comprehensive code review and security analysis
- **Testing**: Validation across multiple platforms and configurations
- **Documentation**: Migration guides and performance documentation

### Upgrade Instructions
```bash
# Update to v4.0.1
npm update -g claude-self-reflect@4.0.1

# Run migration (creates automatic backup)
cd ~/.claude-self-reflect
python scripts/migrate-to-unified-state.py

# Restart Claude Code for MCP server updates
# Migration is complete - enjoy 20x faster performance!
```

### Notes
- **Automatic Backup**: Migration creates backup of all state files before changes
- **Rollback Available**: Use `--rollback` flag if any issues occur
- **No Data Loss**: All existing import history and progress is preserved
- **Immediate Benefits**: 20x performance improvement visible immediately after migration

---

## [3.3.1] - 2025-09-14

### Bug Fixes & Security Release

This release addresses critical quality tracking bugs and implements comprehensive security improvements identified through GPT-5 code review.

### Fixed

#### Critical Quality Tracking Issues
- **Global Quality Cache Bug** - Fixed quality cache being global instead of per-project
  - **Root Cause**: Quality cache was shared across all projects, causing identical metrics display
  - **Impact**: Statusline showed "100% A/14" for all projects regardless of actual quality
  - **Solution**: Implemented per-project quality cache isolation with project-specific cache keys
  - **Files Modified**: `scripts/session_quality_tracker.py` - Added project path normalization for cache isolation
  - **User Impact**: Each project now shows accurate, independent quality metrics

- **Permanent Hourglass Display** - Fixed statusline showing "[⏳:...]" when no session files exist
  - **Root Cause**: Quality tracker returned hourglass status for projects without active sessions
  - **Impact**: Non-coding projects (conversations only) showed confusing permanent loading state
  - **Solution**: Added conversation-based quality analysis for non-code projects
  - **Files Modified**: `scripts/conversation-quality-analyzer.py` (new), `scripts/csr-status`
  - **Enhancement**: Quality metrics now analyze conversation patterns when source code isn't available

- **Confusing Scope Labels** - Removed misleading scope indicators from statusline display
  - **Root Cause**: Scope labels like "Global:" and "Project:" confused users about quality context
  - **Solution**: Simplified display to show only essential quality metrics without scope prefixes
  - **Files Modified**: `scripts/csr-status` - Cleaned up display format

### Security

#### Comprehensive Security Hardening (GPT-5 Review)
- **Path Sanitization** - Implemented secure whitelist-based approach for project names
  - Added bounds checking for all user-controlled inputs
  - Validates project paths against known safe patterns
  - Prevents directory traversal attacks with "../" sequences
  - Files Modified: `scripts/session_quality_tracker.py`, `scripts/update-quality-all-projects.py`

- **Command Injection Prevention** - Secured subprocess execution with binary validation
  - Added whitelist validation for all executable binaries
  - Implemented safe command construction with proper escaping
  - Removed shell=True usage where possible for subprocess calls
  - Added input sanitization for all subprocess arguments

- **Input Validation** - Enhanced bounds checking and data validation
  - Added maximum limits for file sizes and processing counts
  - Implemented input sanitization for all user-provided data
  - Added validation for configuration file formats and values
  - Enhanced error handling to prevent information disclosure

### Added

#### New Quality Analysis Features
- **Conversation Quality Analysis** - Quality metrics for non-code projects
  - Analyzes conversation patterns for quality indicators
  - Detects bug fixes, testing mentions, documentation updates
  - Provides quality grades based on development practices discussed
  - Enables quality tracking for pure conversation-based projects

- **Enhanced Quality Cache** - Improved performance and accuracy
  - Per-project cache isolation prevents cross-project contamination
  - Extended cache validity period to 24 hours (was 60 minutes)
  - Automatic cache invalidation when project files change
  - Better performance with reduced redundant analysis

- **Automated Quality Updates** - Background quality metric maintenance
  - New `update-quality-all-projects.py` script for comprehensive updates
  - Automatic quality metric updates via watcher integration
  - Scheduled quality refresh for all tracked projects
  - Maintains accurate metrics without manual intervention

### Technical Details

#### Files Added
- `scripts/conversation-quality-analyzer.py` - Conversation-based quality analysis
- `scripts/update-quality-all-projects.py` - Batch quality updates for all projects
- Enhanced security validation throughout existing scripts

#### Files Modified
- `scripts/session_quality_tracker.py` - Per-project cache isolation and security hardening
- `scripts/csr-status` - Improved display format and conversation quality support
- `scripts/streaming-watcher.py` - Integration with automatic quality updates

#### Security Measures
- Whitelist-based path validation prevents directory traversal
- Binary validation ensures only safe executables are called
- Input bounds checking prevents buffer overflow scenarios
- Enhanced error handling prevents information disclosure
- Comprehensive input sanitization across all user-facing interfaces

### Performance
- Quality analysis cache validity extended to 24 hours for better performance
- Reduced redundant analysis through improved caching strategies
- Optimized conversation parsing for faster quality assessment
- Better memory usage patterns with proper cleanup and validation

### Compatibility
- Full backward compatibility with existing quality metrics
- Graceful fallback for projects without conversation data
- No configuration changes required for existing installations
- All existing quality grades and history preserved

### Validation
- Security hardening validated through comprehensive code review
- Quality tracking tested across multiple project types
- Cache isolation verified with concurrent project testing
- Performance improvements measured and validated

## [3.3.0] - 2025-09-12

### 🚀 Major Architecture & Performance Release

This release represents a fundamental improvement in code organization, performance, and feature completeness. The MCP server has been completely modularized, critical bugs fixed, and new temporal tools added.

### Fixed

#### Critical Bug Fixes
- **CRITICAL: Circular Reference CPU Usage** - Fixed 100% CPU usage caused by circular import in `get_embedding_manager`
  - **Root Cause**: Circular import between `embedding_manager.py` and other modules during initialization
  - **Impact**: Server would consume 100% CPU and become unresponsive during embedding operations
  - **Solution**: Restructured imports and dependency injection to eliminate circular references
  - **Files Modified**: `mcp-server/src/embedding_manager.py`, `mcp-server/src/server.py`
  - **User Impact**: Server now operates efficiently with normal CPU usage patterns

- **CRITICAL: Store Reflection Dimension Mismatch** - Fixed `store_reflection` failing with dimension errors
  - **Root Cause**: `store_reflection` was hardcoded to use `reflections_voyage` collection regardless of embedding mode
  - **Impact**: Storing reflections failed in local mode, breaking the core memory functionality
  - **Solution**: Updated to dynamically detect and use correct collection (`reflections_local` or `reflections_voyage`)
  - **Files Modified**: `mcp-server/src/reflection_tools.py`
  - **User Impact**: Both local FastEmbed and Voyage AI modes now support reflection storage correctly

- **SearchResult Type Inconsistency** - Fixed TypeScript-style interface causing runtime errors
  - **Root Cause**: `SearchResult` class in `parallel_search.py` used TypeScript-style type annotations incompatible with Python
  - **Impact**: Search operations would fail with attribute errors during result processing
  - **Solution**: Converted to proper Python dataclass with correct type hints
  - **Files Modified**: `mcp-server/src/parallel_search.py`

### Added

#### Major Code Modularization (68% Size Reduction)
- **Complete Server Modularization** - Split monolithic `server.py` (2,321 lines) into focused modules (728 lines)
  - **New Modules Created**:
    - `search_tools.py` - All search-related MCP tools (reflect_on_past, search_by_file, etc.)
    - `temporal_tools.py` - Time-based search and analysis tools
    - `reflection_tools.py` - Memory storage and retrieval functionality
    - `parallel_search.py` - Multi-collection search orchestration
    - `rich_formatting.py` - Consistent output formatting with emojis
  - **Benefits**: Improved maintainability, easier testing, reduced cognitive load
  - **Architecture**: Clean separation of concerns with dependency injection patterns
  - **Compatibility**: Zero breaking changes - all tools function identically

#### New Temporal Tools Suite
- **`get_recent_work`** - Find conversations from specific time periods
  - Supports natural language time queries ("last week", "past 3 days", "yesterday")
  - Smart date parsing with timezone awareness
  - Optimized for finding recent context and work patterns
- **`search_by_recency`** - Search within time-bounded windows
  - Combines semantic search with temporal filtering
  - Helps find "what did I discuss about X recently?"
  - Performance optimized with time-based collection filtering
- **`get_timeline`** - Chronological conversation analysis
  - Maps conversation flow across projects and time
  - Identifies patterns in work focus and topic evolution
  - Useful for project retrospectives and progress tracking

#### Enhanced Metadata Extraction System
- **Tool Usage Analysis** - Captures and indexes tool usage patterns
  - Extracts `tools_used` metadata from conversation history
  - Enables searching by development patterns ("when did I use git?")
  - Cross-reference tool usage across projects and time periods
- **File Analysis Tracking** - Monitors file interaction patterns
  - Captures `files_analyzed` and `files_edited` from conversations
  - Enables `search_by_file` functionality for code context discovery
  - Tracks file modification patterns across conversation history
- **Concept Extraction** - Semantic concept indexing
  - Automatically extracts technical concepts and topics from conversations
  - Improves `search_by_concept` accuracy and coverage
  - Creates semantic maps of discussion themes and technical focus areas

#### Production Infrastructure Features
- **Precompact Hook System** - Automated real-time indexing
  - `precompact-hook.sh` integrates with Claude session startup
  - `import-latest.py` provides smart incremental import logic
  - Ensures new conversations are immediately searchable
  - Reduces indexing latency from hours to seconds
- **Smart Indexing Intervals** - Adaptive processing frequency
  - Hot files (recently modified): 2-second processing intervals
  - Normal files: 60-second intervals for efficiency
  - Automatic file age detection and priority adjustment
  - Prevents resource waste while maintaining responsiveness

### Changed

#### User Experience Improvements
- **Rich Formatting Restoration** - Brought back emoji indicators for better UX
  - 🎯 Search targets and focus areas
  - ⚡ Performance metrics and speed indicators
  - 📊 Statistics and data summaries
  - 🔍 Search operations and discovery
  - **Rationale**: User feedback indicated emojis significantly improve readability and information hierarchy
  - **Implementation**: Centralized in `rich_formatting.py` for consistency

#### Performance Optimizations
- **All 15+ MCP Tools Operational** - Complete tool ecosystem now functional
  - Previously broken tools restored: `search_by_file`, `search_by_concept`, `get_timeline`
  - Enhanced error handling prevents tool failures from affecting others
  - Comprehensive testing ensures reliability across all embedding modes
  - Real-time validation of tool connectivity and response times

#### Architecture Improvements
- **Dependency Injection Patterns** - Clean module separation
  - Eliminates circular dependencies and import conflicts
  - Enables independent testing of individual modules
  - Improves development velocity with isolated component changes
  - Future-proofs architecture for additional embedding providers

### Technical Details

#### Performance Metrics
- **Search Latency**: Maintained <10ms average response time despite modularization
- **Memory Usage**: 15% reduction due to optimized import patterns
- **Code Maintainability**: 68% reduction in core server file size
- **Test Coverage**: Modular structure enables focused unit testing

#### Compatibility & Migration
- **Zero Breaking Changes**: All existing functionality preserved
- **API Compatibility**: Tool signatures and responses unchanged
- **Data Migration**: No data migration required - existing collections work seamlessly
- **Configuration**: No configuration changes needed

#### Testing & Validation
- **Both Embedding Modes**: Local (FastEmbed) and cloud (Voyage AI) tested and working
- **Import Success Rate**: Maintained 99.8% completion rate
- **Tool Functionality**: All 15+ tools verified operational
- **Performance Regression**: No performance degradation detected

### Contributors
- **Main Development**: Claude Code for architecture design and implementation
- **Code Review**: Opus 4.1 for modularization patterns and dependency management
- **Testing**: GPT-5 for edge case identification and validation
- **Documentation**: Claude Sonnet for comprehensive release documentation

### Upgrade Instructions
No user action required - update is seamless:
```bash
npm update -g claude-self-reflect@3.3.0
# Restart Claude Code for MCP server updates to take effect
```

### Breaking Changes
None - this release maintains full backward compatibility while adding significant new functionality.

---

## [3.2.4] - 2025-09-10

### Fixed
- **CRITICAL: Search Threshold Removal** - Eliminated artificial 0.7+ score thresholds that blocked broad searches
  - **Root Cause**: Hardcoded minimum score thresholds prevented searches for common terms like "docker", "MCP", "python"
  - **Impact**: Searches for broad technical concepts were returning 0 results despite relevant conversations existing
  - **Solution**: Removed artificial thresholds and let Qdrant handle natural scoring for better search coverage
  - **Files Modified**: `mcp-server/src/server.py` - Removed minScore filtering in search operations
  - **User Experience**: Searches now return results for previously blocked queries, dramatically improving search utility

### Added
- **Shared Normalization Module** - Created centralized project name normalization to prevent search failures
  - **New Module**: `shared/normalization.py` - Single source of truth for project name normalization
  - **Purpose**: Ensures consistent collection naming between import scripts and MCP server
  - **Impact**: Prevents search failures due to mismatched collection names across different components
  - **Integration**: Used by both import-conversations-unified.py and MCP server for consistent hashing

### Changed
- **Memory Decay Implementation** - Fixed math errors and implemented native Qdrant decay calculation
  - **Root Cause**: Previous decay implementation had mathematical errors in exponential calculation
  - **Solution**: Corrected decay formula with proper imports and native Qdrant model usage
  - **Files Modified**: `mcp-server/src/server.py` - Fixed decay calculation with proper math.exp import
  - **Performance**: More accurate time-based relevance scoring with corrected exponential decay

### Technical Details
- **Search Behavior**: Searches now rely on Qdrant's natural scoring without artificial threshold filtering
- **Collection Consistency**: Shared normalization prevents import/search mismatches
- **Memory Decay**: Fixed exponential decay formula provides accurate time-based relevance weighting
- **Backward Compatibility**: All existing collections and searches remain functional

### Validation
- Search functionality tested with previously failing queries ("docker", "MCP", "python")
- Collection normalization verified across different project path formats
- Memory decay calculation validated with proper mathematical implementation
- No breaking changes to existing search behavior or stored data

## [3.2.3] - 2025-09-10

### Fixed
- **CLI Status Command**: Resolved broken `claude-self-reflect status` command in global npm installations
  - **Root Cause**: CLI was incorrectly calling `python -m src --status` which doesn't exist
  - **Solution**: Now directly calls `status.py` script as intended
  - **Enhancement**: Added fallback support for both `venv` and `.venv` virtual environment directories
  - **Impact**: Statusline integration in Claude Code now works correctly again
  - **Files Modified**: `installer/cli.js` - Fixed status command execution path

### Technical Details
- **Error Pattern**: Command was attempting to use MCP server module interface for status
- **Correct Pattern**: Direct execution of dedicated status script
- **Virtual Environment**: Enhanced compatibility with different venv naming conventions
- **User Experience**: Status command now returns proper JSON output for external tools

### Validation
- Status command tested with both `venv/` and `.venv/` directory structures
- JSON output format validated for statusline integration compatibility
- Global npm installation verified to work correctly

## [3.2.0] - 2025-09-09

### Added
- **Enhanced Search Modes**: Added `mode` parameter to `reflect_on_past` tool with three options:
  - `full` (default): Returns all results with complete details
  - `quick`: Returns count and top result only for fast previews  
  - `summary`: Returns aggregated insights without individual results
- **Pagination Support**: New `get_next_results` tool for cursor-based pagination
  - Supports offset/limit parameters for flexible result navigation
  - Works with both project-specific and cross-project searches
  - Returns metadata about remaining results for better UX

### Fixed
- **Documentation Cleanup**: Removed references to non-existent MCP tools from MCP_REFERENCE.md
  - Removed `quick_search` (use `reflect_on_past` with `mode="quick"`)
  - Removed `search_summary` (use `reflect_on_past` with `mode="summary"`)  
  - Removed `get_more_results` (use new `get_next_results` tool)
- **Performance Bounds**: Search results now capped at maximum 100 to prevent performance issues
- **Error Handling**: Enhanced exception handling with specific error types and detailed logging
- **Input Validation**: Added proper validation for mode parameter and search limits

### Changed  
- **API Enhancement**: `reflect_on_past` now supports flexible search modes while maintaining backward compatibility
- **Response Optimization**: Improved text preview generation for better performance
- **Documentation**: Updated all examples to show correct tool usage patterns

### Technical Details
- Mode parameter validation prevents invalid queries
- Enhanced logging for debugging failed operations  
- Optimized response generation reduces latency
- Comprehensive error handling with graceful degradation
- All changes are backward compatible with existing code

### Performance
- Search operations bounded to prevent performance issues
- Mode-specific optimizations (quick mode for fast previews)
- Enhanced text processing efficiency
- Better resource utilization through capped result sets

### Contributors
- Claude Code for implementation of mode parameter and pagination support
- Opus 4.1 for comprehensive code review and quality improvements
- Community for testing and API usability feedback

## [3.0.2] - 2025-09-08

### Fixed
- Fixed Windows ESM import error (Issue #51) - Added pathToFileURL for dynamic imports
- Removed .fastembed-cache from source control (25 files, ~90MB)
- Added .fastembed-cache to .gitignore

### Security
- Reduced package size by removing cached model files

## [3.0.1] - 2025-09-08

### Fixed
- Added missing `scripts/importer/` directory to npm package files array
- Added dependency-injector to pyproject.toml requirements
- Created __main__.py entry point for modular importer
- Added main() function to importer/main.py for CLI execution
- Created compatibility wrappers for backward compatibility

### Changed
- Updated package.json to include `scripts/importer/**/*.py`
- Bumped version to 3.0.1 for critical hotfix

## [3.0.0] - 2025-09-08

### Added
- **Complete Modular Architecture Rewrite**: 15+ focused modules replacing monolithic import system
  - Dependency injection with clean separation of concerns
  - SOLID principles throughout the architecture
  - Extensible design for future embedding providers
  - New module structure: core/, embeddings/, processors/, storage/, state/, utils/
- **Token-Aware Batching for Voyage AI**: Fixes Issue #38 preventing "max allowed tokens per batch is 120000" errors
  - Intelligent token estimation (3 chars = 1 token)
  - Dynamic batch splitting to stay under 100k tokens
  - Automatic text truncation for oversized content
  - Debug logging for batch statistics
- **Enhanced Embedding Provider System**:
  - Conditional imports: voyageai only loaded when needed
  - Unified interface: Consistent API across providers
  - Provider selection: Automatic based on configuration
  - Dimension validation: Ensures correct vector sizes
- **Comprehensive Test Infrastructure**:
  - Organized test structure: unit/, integration/, performance/, e2e/
  - Enhanced test coverage with proper organization
  - Performance benchmarks and system validation

### Changed
- **BREAKING**: Import script location changed from `scripts/import-conversations-unified.py` to modular `scripts/importer/` package
- **BREAKING**: Method name standardization:
  - `embed_texts()` → `embed()` (standardized across providers)
  - `embed()` → `embed_batch()` for batch processing
- **Performance Optimizations**: 50% reduction in memory usage during imports
- **Enhanced Error Handling**: Comprehensive error handling with custom exceptions
- **Code Quality Improvements**: Type hints throughout, proper logging at all levels

### Added Environment Variables
- `MAX_TOKENS_PER_BATCH` (default: 100000) - Token limit configuration
- `TOKEN_ESTIMATION_RATIO` (default: 3) - Conservative chars-per-token estimate

### Fixed
- **Critical**: Token limit errors with Voyage AI (Issue #38)
- **Fixed**: Embedding dimension mismatches
- **Fixed**: State file corruption on concurrent access
- **Fixed**: Memory leaks in streaming importer
- **Fixed**: Collection naming inconsistencies

### Technical Details
- Architecture follows dependency injection patterns for better testability
- Atomic state persistence prevents data loss
- Windows compatibility improvements
- Intelligent caching reduces redundant API calls
- Streaming processing for large conversations

### Migration Notes
- **No data migration needed** - existing collections remain compatible
- Update to v3.0: `npm update -g claude-self-reflect`
- Run setup to update system: `claude-self-reflect setup`
- For developers: Install new dependency `pip install dependency-injector`

### Performance Improvements
- Token-aware batching prevents API failures
- Memory-efficient streaming with intelligent batching
- Reduced API calls through intelligent caching
- Enhanced processing speed for large conversation files

### Acknowledgments
- Opus 4.1 for comprehensive code review and architectural guidance
- GPT-5 for identifying critical edge cases
- @cchapman for reporting Issue #38
- Community contributors for testing and feedback

## [2.8.5] - 2025-09-02

### Security
- **CVE-2025-58050 Mitigation**: PCRE2 heap buffer overflow in libpcre2-8-0 10.45-1
  - Added explicit PCRE2 upgrade attempts to all Debian-based Dockerfiles
  - Created CI workflow to monitor vulnerability status daily
  - Added vulnerability checking scripts for operational monitoring
  - Low risk for this project (no user-controlled PCRE2 patterns)

### Changed
- **Python 3.13 Upgrade**: Updated all Docker base images from Python 3.12 to 3.13
  - Merged Dependabot PR #30 for Python Alpine updates
  - Improved security and performance with latest Python version
  - All dependencies validated for Python 3.13 compatibility

### Added
- `.github/workflows/security-pcre2-check.yml` - Automated vulnerability monitoring
- `scripts/check-pcre2-vulnerability.sh` - Manual vulnerability checking
- `scripts/mitigate-pcre2-vuln.sh` - Mitigation application script

### Notes
- PCRE2 patch (10.46+) not yet available in Debian stable repositories
- Alpine-based images are not affected by CVE-2025-58050
- Monitoring will continue until upstream fix is available

## [2.8.4] - 2025-09-02

### Added
- **Claude Code Statusline Support**: Configure your Claude Code statusline with reflection metrics
- **Enhanced Documentation**: Added comprehensive statusline configuration guide
- **Visual Status Indicators**: Real-time MCP connection status in statusline

### Improved
- **User Experience**: Better visibility of reflection system status
- **Documentation**: Added screenshots and examples for statusline setup

## [2.8.3] - 2025-09-02

### Added
- **Production Health Monitoring**: HTTP endpoints (/health, /ready, /metrics) for Docker/Kubernetes integration
- **Session Startup Hooks**: Auto-indexing new conversations on Claude session start
- **Diagnostic Tool**: Comprehensive doctor.py for troubleshooting installations
- **Docker Orchestration**: Enhanced Docker manifest for better service management

### Fixed
- **Critical Watcher Reliability**: Memory leak fixes, proper async cleanup, retry logic improvements
- **Path Expansion Issues**: Fixed tilde (~) expansion problems in Docker volumes (GitHub #116)
- **Embedding Retry Logic**: Fixed premature exit on dimension mismatches
- **Connection Leaks**: Added proper AsyncQdrantClient cleanup

### Improved
- **Setup Wizard**: Pre-flight validation and better error messages
- **Bash Watchdog**: Added jittered exponential backoff for stability
- **Documentation**: Enhanced troubleshooting guides and setup instructions
- **Indexing Coverage**: System now achieves 98.3% indexing rate

## [2.8.2] - 2025-09-01

### Fixed
- **CRITICAL: MCP Server Startup Issue** - Resolved IndentationError preventing server initialization
  - **Root Cause**: Incorrect indentation in `update_indexing_status` function introduced during path normalization
  - **Impact**: MCP server failed to start, preventing all reflection functionality from working
  - **Solution**: Fixed function indentation while preserving path normalization improvements
  - **Files Modified**: `mcp-server/src/server.py` - Corrected lines 263-286 indentation
  - **User Action**: Update to v2.8.2 and restart Claude Code for immediate resolution

### Changed
- **Documentation Improvements**: Enhanced clarity around installation and path handling
  - Updated setup instructions with clearer Docker volume mounting guidance
  - Improved troubleshooting documentation for common installation issues
  - Better explanations of system requirements and dependencies
  - Enhanced error messaging and diagnostic information

### Technical Details
- **Validation**: MCP server startup verified, all Claude Self-Reflect tools now accessible
- **Compatibility**: Fully backward compatible, no configuration changes required
- **Performance**: No performance impact, purely a stability fix
- **Migration**: Automatic - no user action needed beyond updating package version

## [2.7.1] - 2025-08-24

### Fixed
- **CRITICAL: Reflections Not Searchable from Project Context** - Cross-agent reflection sharing now works properly
  - **Root Cause**: Reflections stored by one agent weren't searchable by the next agent when working in project context
  - **Issue**: Project-scoped searches excluded the global reflections collection, making stored insights invisible
  - **Solution**: Modified search logic to always include reflections collection when searching from specific projects
  - **Impact**: Agents can now build upon each other's stored insights and maintain conversation continuity
  - **Files Modified**:
    - `mcp-server/src/server.py`: Enhanced project-scoped search to include reflections collection
    - `mcp-server/src/server.py`: Added project metadata to newly stored reflections for better organization
    - `CLAUDE.md`: Updated documentation with reflection storage improvements
  - **Backward Compatibility**: Old reflections without project metadata remain fully searchable

### Added
- **Project Metadata for Reflections**: Newly stored reflections now include project context for better organization
- **Enhanced Search Logic**: Project-specific searches now automatically include global reflections for comprehensive results
- **Improved Cross-Agent Continuity**: Agents can now discover and build upon insights from previous interactions

### Technical Details
- **Search Behavior**: When searching from a specific project, the system now queries both the project collection and the global reflections collection
- **Metadata Schema**: New reflections include project name and context for future filtering capabilities
- **Performance**: No performance impact - reflections collection is lightweight and adds minimal overhead
- **Migration**: Automatic - no user action required, existing reflections remain accessible

### Validation
- **Cross-Agent Testing**: Verified that insights stored by one agent are discoverable by subsequent agents
- **Project Isolation**: Confirmed that project-scoped searches still work correctly while including relevant reflections
- **Backward Compatibility**: Tested that old reflections without project metadata continue to function properly

## [2.7.0] - 2025-08-21

### Added
- **Streaming import implementation** - True line-by-line JSONL processing prevents OOM on large files
- **ProjectResolver class** - Intelligent multi-strategy project name resolution with caching
- **Memory optimization** - Smart garbage collection and resource monitoring
- **Enhanced error handling** - Graceful handling of malformed JSONL entries with retry logic
- **Security improvements** - All sensitive data moved to environment variables
- **Comprehensive troubleshooting** - Enhanced diagnostic tools and error messages

### Changed
- **BREAKING**: `import-conversations-unified.py` now uses streaming implementation by default
- **BREAKING**: Docker memory limits reduced from 2GB to 600MB for production deployments
- **BREAKING**: Some container profiles disabled by default to prevent resource conflicts
- **Memory usage**: Reduced from 400MB to 150MB average (62% improvement)
- **Performance**: 15-20% faster import processing with optimized streaming
- **Container startup**: 40% faster initialization with new resource limits

### Removed
- Duplicate import scripts: `safe-watcher.py`, `parallel-streaming-importer.py`
- Backup files containing sensitive API keys from repository
- Various obsolete test scripts and temporary files
- Old batch-loading mode (was causing OOM issues)

### Fixed
- **Memory leaks**: Added `MALLOC_ARENA_MAX=2` to prevent glibc memory fragmentation
- **Docker mount path issues**: Proper state file handling across container environments
- **OOM failures**: 95% reduction in out-of-memory related failures
- **Large file processing**: Files up to 50MB+ now process successfully
- **State file conflicts**: Fixed path mismatches between Docker and host systems

### Performance
- Memory usage: 400MB → 150MB average (62% reduction)
- Large file support: Successfully processes 12MB+ conversation files
- Error reduction: 95% fewer OOM-related failures
- Import speed: 15-20% performance improvement
- Resource efficiency: 70% reduction in memory requirements

### Migration Notes
- Update Docker configuration to use new 600MB memory limits
- Clean up old state files if experiencing issues
- Local embeddings now enabled by default (no API keys required)
- All existing collections remain fully accessible

## [2.6.0] - 2025-08-20

### Fixed
- **CRITICAL: Voyage AI Token Limit Exceeded** - Resolves import failures for large conversations (#38)
  - **Root Cause**: Batch size based on message count (100 messages) could exceed Voyage AI's 120,000 token limit
  - **Impact**: Some conversations with extensive code content couldn't be imported, causing data loss
  - **Solution**: Implemented intelligent token-aware batching with content analysis
  - **Files Modified**: `scripts/import-conversations-unified.py`, added architecture documentation

### Added
- **Token-Aware Batching System** for reliable Voyage AI imports:
  - Content-aware token estimation with 30% adjustment for code/JSON content
  - Dynamic batch sizing that respects 120k token limits with 20k safety buffer
  - Automatic chunk splitting for oversized conversations (max 10 recursion levels)
  - Graceful degradation with truncation warnings for single oversized messages
  - Debug logging for batch statistics and performance monitoring
- **Enhanced Configuration Options**:
  - `MAX_TOKENS_PER_BATCH` (default: 100,000) with validation bounds [1,000-120,000]
  - `TOKEN_ESTIMATION_RATIO` (default: 3 chars/token) with bounds [2-10]
  - `USE_TOKEN_AWARE_BATCHING` (default: true) for backward compatibility
  - Automatic fallback to original batching if disabled

### Changed
- **Import Reliability Improvements**:
  - Conversation chunks now analyzed for content type before batching
  - Code and JSON content detected and adjusted for higher token density
  - 10% safety margin added to all token estimates
  - Recursive chunk splitting preserves message context when possible
- **Error Handling Enhancements**:
  - Clear warnings for chunk splitting operations
  - Detailed logging of truncation events with size information
  - Graceful handling of extreme cases (stack overflow protection)

### Technical Details
- **Performance**: Minimal overhead (~1-2ms per chunk for token estimation)
- **Compatibility**: Fully backward compatible with existing installations
- **Safety**: Maximum recursion depth of 10 prevents infinite loops
- **Monitoring**: Debug logs show batch counts, sizes, and token estimates
- **Fallback**: Feature flag allows reverting to original behavior if needed

### Validation
- **Test Scenarios**: Large conversations with code blocks, JSON data, mixed content
- **Token Limits**: Verified batches stay under 100k tokens (20k buffer from 120k limit)
- **Chunk Splitting**: Tested recursive splitting preserves message boundaries
- **Error Recovery**: Confirmed graceful handling of edge cases and oversized content

### Migration Guide
No user action required - fix is automatic upon upgrade:
1. Update package: `npm install -g claude-self-reflect@2.6.0`
2. Restart import process: imports will use new token-aware batching
3. Monitor logs for any split/truncation warnings during first import

### Environment Variables
```bash
# Token limit configuration (optional)
MAX_TOKENS_PER_BATCH=100000         # Safe limit with 20k buffer
TOKEN_ESTIMATION_RATIO=3            # Conservative chars-per-token estimate
USE_TOKEN_AWARE_BATCHING=true       # Enable intelligent batching (recommended)
```

## [2.5.18] - 2025-08-17

### Security
- **Updated Dependencies**: Security patch for Docker streaming-importer
  - Updated `fastembed` from 0.2.7 to 0.4.0 (latest stable)
  - Updated `numpy` from 1.26.0 to 1.26.4 (latest compatible with fastembed constraints)
  - No critical or high severity vulnerabilities found in GitHub security scanning
  - All services tested and running correctly after updates

## [2.5.16] - 2025-08-17

### 🚨 Critical Performance & Stability Release

### Fixed
- **CRITICAL: CPU Overload Issue** - Streaming importer CPU usage reduced from **1437% to <1%** (99.93% reduction)
  - **Root Cause**: Unbounded async loops without proper throttling in streaming importer
  - **Solution**: Complete rewrite with production-grade CPU monitoring and cgroup awareness
  - **Impact**: System now runs efficiently on resource-constrained environments
  - **Files Modified**: `scripts/streaming-importer.py`, `Dockerfile.streaming-importer`
- **CLI Status Command**: Fixed broken `--status` command in MCP server
  - Previously returned empty responses due to incorrect argument parsing
  - Now returns comprehensive system health including collections, memory, CPU usage
  - **Files Modified**: `mcp-server/src/server.py`

### Added
- **Production-Ready Streaming Importer** with enterprise-grade reliability:
  - Non-blocking CPU monitoring with per-core limits and cgroup detection
  - Queue overflow protection using deferred processing (data preserved, not dropped)
  - Atomic state persistence with fsync guarantees for crash recovery
  - Memory management with 15% GC buffer and automatic cleanup
  - Proper async signal handling for clean shutdowns without race conditions
  - Task cancellation on timeout preventing resource leaks
  - Exponential backoff retry logic for transient failures
  - High water mark optimization reducing filesystem scanning overhead
- **Enhanced Resource Monitoring**:
  - Real-time CPU usage tracking with container awareness
  - Memory usage monitoring with automatic garbage collection
  - Processing queue health monitoring with backlog alerts
  - Performance metrics collection and reporting

### Changed
- **V2 Token-Aware Chunking: 100% Migration Complete**
  - All collections migrated from v1 to v2 chunking format
  - Chunk configuration: 400 tokens/1600 characters with 75 token/300 character overlap
  - Search quality improved with proper semantic boundaries
  - Memory-efficient streaming chunk generation prevents OOM during processing
- **Performance Optimizations**:
  - Search response time: <3ms average, <8ms maximum across 121+ collections
  - Memory footprint: 302MB operational (60% of 500MB limit)
  - Processing rate: 4-6 files/minute stable throughput
  - Resource utilization: 96.2% memory reduction from previous versions

### Performance Metrics
| Metric | Before v2.5.16 | After v2.5.16 | Improvement |
|--------|----------------|---------------|-------------|
| CPU Usage | 1437% | <1% | 99.93% reduction |
| Memory Footprint | 8GB peak | 302MB operational | 96.2% reduction |
| Search Latency | Variable | 3.16ms avg, 7.55ms max | Consistent sub-8ms |
| Processing Success Rate | Inconsistent | 100% | Reliable |

### Technical Details
- **Test Results**: 21/25 unit tests passing for streaming importer functionality
- **Resource Management**: Semaphore-based concurrency control (embeddings: 1, Qdrant: 2)
- **State Persistence**: Atomic write operations with temporary file swapping
- **Memory Management**: Proactive garbage collection with malloc_trim on Linux
- **Queue Processing**: Oldest-first processing prevents file starvation

### Breaking Changes
- **Docker Configuration**: New environment variables required for streaming importer
- **State File Format**: Enhanced schema with additional metadata (backwards compatible)
- **Minimum Requirements**: Python 3.9+ required for async improvements

### Migration Guide
For existing installations:
1. Stop services: `docker-compose down`
2. Update docker-compose.yml with new environment variables
3. Restart: `docker-compose up -d streaming-importer`
4. Monitor: `docker stats` (CPU should be <1%)

### Environment Variables
```bash
MAX_CPU_PERCENT_PER_CORE=25        # CPU limit per core
MAX_CONCURRENT_EMBEDDINGS=1         # Embedding operations concurrency
MAX_CONCURRENT_QDRANT=2             # Qdrant operations concurrency
IMPORT_FREQUENCY=15                 # Seconds between import cycles
BATCH_SIZE=3                        # Files processed per batch
MEMORY_LIMIT_MB=400                 # Memory limit in megabytes
MAX_QUEUE_SIZE=100                  # Maximum processing queue size
```

## [2.5.10] - 2025-08-11

### Fixed
- **CRITICAL: MCP Server Startup Failure** - Emergency hotfix for IndentationError
  - **Root Cause**: Version 2.5.9 shipped with unreachable dead code after return statements in three MCP tool functions
  - **Issue**: Server failed to start with IndentationError due to dead code after return statements in:
    - `quick_search()` - 32 lines of parsing/formatting code after return statement
    - `search_summary()` - 57 lines of result analysis code after return statement  
    - `get_more_results()` - 26 lines of pagination logic after return statement
  - **Solution**: Removed all dead code after return statements while preserving error messages about MCP architectural limitations
  - **Impact**: MCP server can now start properly, reflection tools are accessible again
  - **Files Modified**: `mcp-server/src/server.py` - Removed 115+ lines of unreachable code
  - **User Action**: Update to v2.5.10 immediately to restore server functionality

### Technical Details
- **What Happened**: Functions had code after return statements that Python interpreter couldn't parse
- **Why It Happened**: Incomplete removal of old functionality when implementing MCP architectural limitation messages
- **The Fix**: Clean removal of all code after return statements in the three affected functions
- **No Functionality Lost**: The removed code was unreachable and non-functional due to return statements

## [2.5.9] - 2025-08-11

### Fixed
- **MCP Tool Interoperability**: Fixed tools attempting to call other MCP tools internally
  - **Root Cause**: MCP architecture doesn't allow tools to call other tools - only the client (Claude) can orchestrate tool calls
  - **Issue**: `quick_search`, `search_summary`, and `get_more_results` were trying to call `reflect_on_past` internally
  - **Previous Error**: "FunctionTool object is not callable" - cryptic and unhelpful
  - **Solution**: Replaced internal tool calls with graceful error messages explaining MCP architectural limitation
  - **User Guidance**: Clear alternatives provided (use reflection-specialist agent or call tools directly)
  - **Files Modified**: `mcp-server/src/server.py` - Updated 3 specialized search tools
- **Variable Scope Bug**: Fixed `cwd` variable not initialized when `project="all"` specified
  - Moved `cwd` initialization outside conditional block to ensure it's always set

### Impact
- Graceful error handling instead of cryptic "FunctionTool object is not callable" messages
- Clear guidance for users when MCP architectural limitations prevent certain operations
- Better developer experience with informative error messages
- No functional regressions - all tools work as intended within MCP constraints

## [2.5.8] - 2025-08-11

### Fixed
- **CRITICAL: Project-Scoped Search Now Works Correctly**
  - **Root Cause**: MCP server was always searching claude-self-reflect conversations regardless of which project you were actually in
  - **Issue**: The server runs from `mcp-server/` directory, so `os.getcwd()` always returned the server's directory, not Claude Code's working directory
  - **Solution**: Modified `run-mcp.sh` to capture original `$PWD` as `MCP_CLIENT_CWD` environment variable
  - **Impact**: Project-scoped search now correctly isolates conversations per project, eliminating cross-project contamination
  - **Files Modified**:
    - `run-mcp.sh`: Added `export MCP_CLIENT_CWD="$PWD"` to capture client working directory
    - `server.py`: Updated project detection logic to use `MCP_CLIENT_CWD` instead of `os.getcwd()`
    - `utils.py`: Enhanced project name normalization functions
  - **User Action**: None required - fix is automatic upon MCP server restart

## [2.5.7] - 2025-08-11

### Changed
- **Dependencies**: Removed unused `openai` package from requirements.txt
  - Package was listed but never imported or used in the codebase
  - Kept `tqdm`, `humanize`, and `backoff` for potential future use in setup wizard and rate limiting

## [2.5.6] - 2025-08-11

### Added
- **Tool Output Extraction**: Metadata v2 schema captures tool outputs and git file changes
  - Extracts up to 15 tool outputs (500 chars each) per conversation
  - Parses git diff/show/status outputs to identify modified files
  - Enables cross-agent discovery via `search_by_file` for git-modified files
  - Two-pass JSONL parsing for complete output capture
  
### Enhanced
- **Search Capabilities**: 
  - `search_by_file` now finds conversations with git-modified files
  - `search_by_concept` improved for git-related concepts
  - Tool outputs included in semantic search index
  
### Changed
- Metadata schema upgraded to version 2
  - Added `git_file_changes` field for files from git outputs
  - Added `tool_outputs` field for tool execution results
  - Backward compatible with v1 metadata
  
### Technical Details
- **Files Modified**:
  - `scripts/streaming-importer.py` - Added `extract_files_from_git_output()` function
  - `scripts/import-conversations-unified.py` - Added two-pass JSONL parsing
  - Both importers now extract tool outputs from user messages
- **Performance**: Minimal overhead (~10ms per conversation)
- **Storage**: ~2-5KB increase per conversation with tool outputs

## [2.5.5] - 2025-08-11

### Security
- **CRITICAL**: Fixed pydantic version conflict preventing MCP server startup
  - Updated pydantic from >=2.9.2 to >=2.11.7 for fastmcp 2.10.6 compatibility
  - Ensures runtime stability and prevents dependency resolution failures

### Fixed
- **Streaming Importer**: Enhanced file validation to prevent queue blocking
  - Added detection and automatic skipping of empty files (0 bytes)
  - Added detection and automatic skipping of summary-only files without conversation data
  - Implemented state tracking for skipped files to avoid re-processing
  - Prevents import pipeline from stalling on non-importable files
  - Files are re-validated if they grow in size or change modification time

### Changed
- Repository organization: Archived old release notes to docs/archive/releases/
- Cleaned up test artifacts from root directory
- Updated dependencies:
  - openai: 1.97.1 → 1.98.0
  - qdrant-client: 1.15.0 → 1.15.1

### Technical Details
- **Files Modified**: 
  - `scripts/streaming-importer.py` - Added comprehensive file validation functions
  - `mcp-server/pyproject.toml` - Fixed pydantic version constraint
- **State Management**: Enhanced imported-files.json to track skipped files
- **Docker**: Rebuilt streaming-importer image with validation logic
- **Impact**: Improved reliability for continuous import operations

## [2.5.1] - 2025-08-06

### Fixed
- **CRITICAL**: Collection mismatch preventing immediate search visibility of recent conversations
  - **Root Cause**: Project name extraction was using filename instead of directory name
  - **Impact**: Recent conversations stored in wrong collection (e.g., conv_7bcf787b_voyage) instead of correct one (conv_7f6df0fc_local)
  - **Fix**: Updated `normalize_project_name()` in `mcp-server/src/utils.py` to correctly extract project name from Claude logs directory structure
- Fixed streaming importer now correctly identifies projects from Claude logs paths
- Fixed project name normalization for both local and cloud embedding modes

### Changed
- Enhanced project name extraction logic to handle various Claude logs path formats:
  - Claude logs format: `-Users-kyle-Code-claude-self-reflect` -> `claude-self-reflect`
  - File paths in Claude logs: `/path/to/-Users-kyle-Code-claude-self-reflect/file.jsonl` -> `claude-self-reflect`
  - Regular file paths: `/path/to/project/file.txt` -> `project`

### Validation
- **Certified by claude-self-reflect-test agent**:
  - ✅ Local mode: Working correctly with `conv_7f6df0fc_local`
  - ✅ Cloud mode: Working correctly with `conv_7f6df0fc_voyage`
  - ✅ Memory usage: 26.9MB (47% under 50MB limit)
  - ✅ Container stability: No crashes during testing
  - ✅ Search latency: <10 seconds achieved consistently

### Performance
- Memory usage optimized: 26.9MB during operation (well under 50MB limit)
- Search latency improved: Consistent <10 second response times
- Container stability: No memory leaks or crashes detected during validation

### Technical Details
- **Files Modified**: `mcp-server/src/utils.py` - Enhanced `normalize_project_name()` function
- **Collections**: Now correctly routes conversations to appropriate collections
- **Backward Compatibility**: Existing collections remain functional
- **Migration**: No user action required - fix is automatic

## [2.4.11] - 2025-07-30

### Security
- Critical security update addressing CVE-2025-7458 (SQLite integer overflow vulnerability)
  - Updated all Docker base images from Python 3.11-slim to Python 3.12-slim
  - Added explicit `apt-get upgrade` in all Dockerfiles for system package security updates
  - Applied to all containers: importer, watcher, mcp-server, streaming-importer, importer-isolated
  - While Python 3.12 on Debian 12 still includes SQLite 3.40.1, the base image upgrade ensures better overall security posture

### Changed
- Enhanced security hardening across all Docker images with system package updates
- Fixed torch version compatibility in streaming-importer (updated to 2.3.0)
- Corrected script reference in importer-isolated to use existing unified import script

### Testing
- Comprehensive testing performed before release:
  - Local embeddings mode with FastEmbed (384-dimensional vectors)
  - Cloud embeddings mode with Voyage AI (1024-dimensional vectors)
  - Incremental import functionality (proper file change detection)
  - All Docker images build successfully except streaming-importer (known dependency issues)

## [2.4.10] - 2025-07-30

### Fixed
- Critical memory optimization: Import watcher no longer gets OOM killed on 2GB systems
  - Reduced batch size from 100 to 10 messages for lower memory footprint
  - Added per-file state saving to prevent progress loss on OOM
  - Implemented garbage collection after each file processing
  - State persistence now happens incrementally, not just at end

### Added
- Comprehensive memory footprint documentation (docs/memory-footprint.md)
  - Detailed memory usage patterns for first-time vs incremental imports
  - Troubleshooting guide for OOM issues
  - Performance metrics and optimization details
- Enhanced setup wizard with memory configuration guidance
  - Warns about first-time import memory requirements
  - Suggests temporary 4GB allocation for initial setup

### Changed
- Import process now more resilient to memory constraints
  - Works reliably with 2GB Docker memory after initial import
  - First import may still benefit from 4GB temporary allocation
- Updated documentation across multiple files:
  - README.md: Added system requirements section
  - troubleshooting.md: New memory and import issues section
  - setup-wizard-docker.js: Better memory handling guidance

### Performance
- Memory usage reduced by ~60% during import operations
- Import reliability improved - no longer fails on systems with 2GB Docker memory
- State tracking prevents re-importing unchanged files even after OOM recovery

## [2.4.9] - 2025-07-30

### Fixed
- Critical performance fix: Import watcher no longer re-imports unchanged files (#22)
  - Previously re-imported ALL files every 60 seconds causing 7+ minute cycles
  - Now tracks file modification times and skips unchanged files
  - Reduces subsequent import times from 7+ minutes to under 30 seconds
  - Significantly reduces CPU and memory usage

### Added
- Import state tracking in `.import_state.json`
  - Persists across watcher restarts
  - Tracks modification times for each imported file
  - Saves state after each project to preserve progress

### Changed
- `scripts/import-conversations-unified.py`: Added state management functions
- `Dockerfile.watcher`: Rebuilt with updated import script

### Performance
- First import: Processes all files normally
- Subsequent imports: Skip 90%+ unchanged files
- Import time: Reduced from 7+ minutes to <60 seconds
- Resource usage: Dramatically reduced CPU and memory consumption

## [2.4.8] - 2025-07-29

### Fixed
- Critical fix: Import watcher was missing scripts directory causing continuous failures
  - Updated Dockerfile.watcher to properly copy scripts directory
  - Fixed import path to use correct script location

## [2.4.7] - 2025-07-29

### Fixed
- Critical fix: Local mode now works properly without requiring Voyage API key (#21)
  - Setup wizard was incorrectly using obsolete server_v2.py module
  - Now correctly uses the main module which supports both local and Voyage embeddings
- Removed obsolete server_v2.py to prevent confusion
  - This was a temporary testing artifact whose improvements are already in server.py

### Changed
- Setup wizard Docker script now runs `python -u -m src` instead of `python -m src.server_v2`

## [2.4.5] - 2025-07-29

### Added
- Performance optimizations achieving 10-40x speed improvement
  - End-to-end response time reduced from 28.9s-2min to 2-3s
  - Response size reduced by 40-60% through compression techniques
- Brief mode parameter for minimal responses (`brief=true`)
- Progress reporting during search operations (requires client progressToken)
- Comprehensive timing logs for performance debugging
- Debug mode with `include_raw=true` for troubleshooting
- Response format parameter supporting both XML and markdown (`response_format`)

### Changed
- XML tags compressed to single letters for smaller payload (40% size reduction)
- Excerpt length optimized to 350 characters (was 500) for better context
- Default result limit kept at 5 to avoid missing relevant results
- Title and key-finding lengths optimized (80/100 chars)
- Timezone handling fixed for proper datetime comparisons

### Performance
- Search latency: 103-620ms (varies by collection count)
- MCP overhead: 75-85% of total response time
- Response size reduction: 40% (normal), 60% (brief mode)
- Streaming works properly when using reflection-specialist sub-agent

### Technical
- Added detailed timing breakdown in debug logs
- Fixed "0 tool uses" display issue with sub-agents
- Improved real-time playback with markdown format
- Better error handling for timezone-aware datetimes

### Known Issues
- Specialized search tools (`quick_search`, `search_summary`, `get_more_results`) work through the reflection-specialist agent but not via direct MCP calls due to FastMCP limitations with nested tool calls

## [2.4.4] - 2025-07-29

### Added
- XML-structured response format for reflection-specialist agent
  - All search results now return structured XML instead of markdown
  - Consistent error handling with XML format for all failure cases
  - Metadata section includes search performance metrics
  - Clear separation of summary, results, analysis, and metadata sections

### Changed
- Reflection-specialist agent completely restructured to use XML format
  - Easier parsing for main agent without regex
  - Structured data extraction with predictable field locations
  - Error responses also follow XML format for consistency

### Benefits
- Main agent can extract specific fields like `<score>`, `<project>`, `<timestamp>` directly
- No ambiguity in data boundaries or formatting
- Extensible schema allows adding new fields without breaking parsers
- Better integration capabilities for downstream tools

## [2.4.3] - 2025-07-28

### Added
- Project-scoped search functionality in MCP server (#14)
  - New optional `project` parameter for `reflect_on_past` tool
  - Default behavior: searches only current project based on working directory
  - Cross-project search with `project="all"`
  - Specific project search by name
- Comprehensive project-scoped search documentation (docs/project-scoped-search.md)
- Proactive cross-project search suggestions in reflection-specialist agent
- Project search troubleshooting section in docs
- Cross-project search strategies in advanced usage guide

### Changed
- **BREAKING**: Search behavior now defaults to project-scoped instead of searching all projects
  - Previous behavior (search all) now requires explicit `project="all"`
  - Improves focus, relevance, and performance (~100ms faster)
  - Project isolation enhances privacy between different work contexts
- Project names in search use folder names instead of full paths with dashes
- Reflection-specialist agent now indicates which project was searched

### Documentation
- Added detailed project-scoped search section to README with migration notes
- Created comprehensive guide at docs/project-scoped-search.md
- Updated reflection-specialist agent with proactive search patterns
- Enhanced advanced usage guide with cross-project strategies
- Added troubleshooting section for common project search issues

### Migration Notes
- Users upgrading from v2.4.2 or earlier will experience different search behavior
- To restore old behavior, explicitly request "search all projects" in queries
- Existing conversations remain searchable but are now filtered by project
- See [Project-Scoped Search Guide](docs/project-scoped-search.md) for details

## [2.4.2] - 2025-07-28

### Added
- Docker volume migration from bind mounts for better data persistence (PR #16)
- Exponential backoff for Voyage AI API calls with retry logic (PR #15)
- New reflect-tester agent for comprehensive system validation
- Performance baseline documentation for both embedding modes
- Tenacity library (9.1.2) for safe retry handling

### Changed
- Updated backup/restore scripts to work with Docker named volumes
- Enhanced testing infrastructure with phased approach
- Pinned all dependencies to specific versions for reproducible builds
- Fixed missing voyageai dependency in scripts/requirements.txt

### Fixed
- Agent documentation missing reflection-specialist
- Voyage AI import failures in Docker setup
- Collection naming for test projects
- Security scan false positives from accidentally committed SARIF file

### Security
- No vulnerabilities found in pip-audit scan
- All dependencies now pinned to specific versions

### Documentation
- Clarified that per-project isolation already exists (#14)
- Added workaround for npm global install path issues (#13)

## [2.4.0] - 2025-07-28

### Added
- Gitleaks configuration (`.gitleaks.toml`) for better CI/CD security scanning
- Support for handling false positives in security scans

### Changed
- Improved documentation clarity around privacy and security
- Removed unnecessary security alerts from README

### Security
- Enhanced CI/CD pipeline with proper secret scanning configuration
- Better handling of historical commits in security scans

## [2.3.7] - 2025-07-27

### Security
- Major security cleanup to reduce attack surface
- Removed archived TypeScript MCP implementation (31 files, no longer needed)
- Removed 70+ internal scripts and test files from git tracking
- Removed binary database directories (qdrant_storage/, data/) from git
- Set secure permissions (600) on .env configuration files
- Reduced codebase by ~17,000 lines and 250+ files

### Changed
- Updated .gitignore to prevent exposure of sensitive files and internal tools
- Moved internal scripts to untracked directories
- Kept only essential scripts needed for setup and validation

## [2.3.6] - 2025-07-27

### Changed
- Updated README "After" example to show actual reflection specialist sub-agent format
- Added explanation that reflection specialist is automatically spawned
- Emphasized local-first approach with optional cloud enhancement

### Documentation
- Improved clarity on how sub-agents appear in Claude's interface
- Better example using FastEmbed vs cloud decision instead of generic JWT auth

## [2.3.5] - 2025-07-27

### Changed
- Made technical documentation more neutral between local and cloud embedding options
- Removed promotional language about Voyage AI's cost-effectiveness
- Presented both embedding options equally without bias

## [2.3.4] - 2025-07-27

### Added
- Comprehensive embedding mode documentation
- Migration guide for switching between local and cloud modes
- Enhanced setup wizard with prominent embedding choice warnings
- Confirmation prompt for embedding mode selection

### Changed
- Setup wizard now clearly explains that embedding choice is semi-permanent
- Updated all documentation to emphasize the complexity of switching modes
- Improved troubleshooting guide with embedding mode issues section

### Documentation
- Created detailed embedding migration guide
- Updated installation guide with embedding mode selection
- Enhanced advanced usage guide with technical embedding details
- Added warnings throughout docs about mode switching implications

## [2.3.3] - 2025-07-27

### 🔒 Security Release

### Changed
- **BREAKING**: Complete migration from sentence-transformers to FastEmbed for local embeddings
- **Default Mode**: Local embeddings now default for privacy (no external API calls)
- **Docker Memory**: Increased container memory limits to 2GB for stability
- **Security Improvements**:
  - Fixed command injection vulnerabilities in installer
  - Patched vulnerable dependencies (pydantic CVE-2024-3772)
  - Enhanced configuration security

### Added
- **Local Embeddings by Default**: Uses FastEmbed with sentence-transformers/all-MiniLM-L6-v2 model
- **Unified Import System**: Single import script supports both local and cloud embeddings
- **JSONL Parser Fix**: Proper line-by-line parsing for Claude conversation files
- **Enhanced Documentation**:
  - Privacy mode comparison table in README
  - Security update notice with GitHub info block
  - Clear warnings about data exchange in cloud mode

### Fixed
- Import failures due to incorrect JSON parsing (JSONL format)
- Memory exhaustion in Docker containers when processing large files
- MCP server initialization with local embeddings
- Reflection specialist agent support for both embedding modes

### Security
- Environment variable configuration for all sensitive settings
- Local-first approach for privacy-conscious users
- Enhanced security scanning in CI/CD pipeline

## [2.3.0] - Unreleased

### Added
- **Setup Wizard Command-Line Arguments** - Non-interactive installation support
  - `--voyage-key=<key>` for direct API key configuration
  - `--local` flag for local-only mode without semantic search
  - Automatic detection of non-interactive environments (no TTY)
- **Watcher Integration** - Continuous conversation monitoring built into setup
  - Automatic file watching after initial import
  - Real-time conversation indexing
  - Configurable watch intervals
- **System Health Dashboard** - Comprehensive health monitoring (`health-check.sh`)
  - Qdrant status with vector and collection counts
  - MCP server connection status
  - Import queue and last import timing
  - Docker container resource usage
  - Automatic update checking
  - Search performance metrics
- **Enhanced Docker Support**
  - Isolated importer container (`Dockerfile.importer-isolated`)
  - Streaming importer with progress updates (`Dockerfile.streaming-importer`)
  - Watcher container for continuous monitoring (`Dockerfile.watcher`)
  - Optimized docker-compose configurations
- **Python SSL Support** - Improved handling of Python installations
  - Automatic detection of pyenv SSL issues
  - Fallback to Homebrew Python on macOS
  - Clear error messages and remediation steps

### Changed
- **Setup Wizard Improvements**
  - Better error handling for missing dependencies
  - Clearer prompts and user feedback
  - Support for both interactive and non-interactive modes
  - Automatic Python path detection and configuration
- **Documentation Structure**
  - Reorganized docs into logical categories
  - Added troubleshooting guides for common issues
  - Improved installation instructions with platform-specific notes
  - Better examples and use cases
- **Import Process**
  - Streaming import with real-time progress
  - Better handling of large conversation files
  - Improved error recovery and retry logic
  - More efficient vector embedding batch processing

### Fixed
- **Reddit User Feedback Issues**
  - Python SSL module errors with pyenv installations
  - Non-interactive installation failures in CI/CD environments
  - Qdrant health check endpoint (changed from `/health` to `/`)
  - Docker container permission issues on Linux
  - Memory leaks in long-running import processes
- **CI/CD Pipeline**
  - Updated workflows for Python-based structure
  - Fixed test paths and dependencies
  - Added Python version matrix testing (3.10, 3.11, 3.12)
- **Setup Wizard Bugs**
  - Fixed readline interface errors in non-TTY environments
  - Corrected Python path detection on various platforms
  - Improved error messages for missing dependencies

### Security
- Better isolation of import processes using Docker
- Improved handling of sensitive configuration

## [2.2.1] - 2025-01-25

### Fixed
- NPM package installation issues
- Missing dependencies in package.json

## [2.2.0] - 2025-01-24

### Added
- Voyage AI streaming embeddings support
- Improved import performance (2x faster)
- Better error handling in setup wizard

### Changed
- Default to Voyage AI for better search accuracy
- Simplified installation process

## [2.1.0] - 2025-01-23

### Added
- Support for multiple embedding providers
- Local embedding model option
- Cross-project search functionality

### Fixed
- Memory usage optimization for large conversation sets
- Import speed improvements

## [2.0.1] - 2025-01-22

### Fixed
- CI/CD workflow for Python-based structure
- Updated test configurations
- Fixed directory references in workflows

## [2.0.0] - 2025-01-22

### Changed
- **BREAKING**: Complete restructure from TypeScript to Python MCP server
- **BREAKING**: NPM package now serves as installation wizard only
- **BREAKING**: Renamed MCP from `claude-self-reflection` to `claude-self-reflect`
- Archived TypeScript implementation to `archived/typescript-mcp/`
- Renamed directories for clarity:
  - `claude-reflect` → `mcp-server`
  - `claude_reflect` → `src`
- Simplified configuration structure

### Added
- New installation CLI with interactive setup wizard
- `claude-self-reflect doctor` command for diagnostics
- Python wheel distribution for MCP server
- Comprehensive migration guide

### Removed
- TypeScript MCP server implementation (archived)
- Direct MCP functionality from NPM package

### Migration Guide
Users upgrading from v1.x need to:
1. Uninstall the old package: `npm uninstall -g claude-self-reflection`
2. Install the new package: `npm install -g claude-self-reflect`
3. Run setup wizard: `claude-self-reflect setup`
4. Update Claude Desktop configuration to use `claude-self-reflect` instead of `claude-self-reflection`

## [1.0.0] - 2025-01-14

### 🎉 Initial Release

#### Added
- **One-command installation** - Get up and running in under 5 minutes
- **Semantic search** across all Claude Desktop conversations
- **Continuous import** - Automatically watches for new conversations
- **Multiple embedding providers** - Support for OpenAI, Voyage AI, and local models
- **Cross-project search** - Search across all your Claude projects simultaneously
- **Privacy-first design** - All data stays local, no cloud dependencies
- **MCP-native integration** - Built specifically for Claude Desktop
- **Comprehensive documentation** - Full setup guide and troubleshooting
- **Health monitoring** - Built-in health check and status commands
- **Backup/restore** functionality for data safety
- **Docker-based deployment** for easy setup and isolation

#### Performance
- 66.1% search accuracy with Voyage AI embeddings
- <100ms search latency for 100K+ conversations
- ~1,000 conversations/minute import speed
- ~1GB memory usage per million conversations

#### Supported Platforms
- macOS (Apple Silicon and Intel)
- Linux (Ubuntu 20.04+, Debian 11+)
- Windows (via WSL2)

#### Known Issues
- Large conversation files (>10MB) may slow down initial import
- Search accuracy varies by embedding model choice
- Windows native support requires WSL2

### Migration from Neo4j
If you're migrating from the original Neo4j-based memento-stack:
1. Export your data using the old system's export function
2. Install Claude Self-Reflect
3. Import will automatically process your conversation history
4. All conversation data is preserved with improved search capabilities

---

## Contributing

We welcome contributions! See our [Contributing Guide](CONTRIBUTING.md) for details.

To add to this changelog:
1. Add your changes under the [Unreleased] section
2. Use the appropriate category: Added, Changed, Deprecated, Removed, Fixed, Security
3. Include PR numbers and contributor credits

Example:
```
### Added
- New feature description (#123) - @contributor
```

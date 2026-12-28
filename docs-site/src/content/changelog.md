# Changelog

Notes for releases 10.1.1 through 10.1.6.

Older releases live in the [full CHANGELOG.md on GitHub](https://github.com/ramakay/claude-self-reflect/blob/main/CHANGELOG.md).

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

- **Read the room in one command.** `csr-engine companion bridge feed` shows decisions, asks, answers, blockers and run changes newest first, folds file edits by session and reports how long answers took. Use `--since`, `--limit` or `--json`. The room brief hides completed and stale tasks, and hand-off offers show quota as the percentage left.
- **Wake an idle pane for an addressed note.** Request a wake with `wake: true` to send a pull-by-ID prompt to a verified, unfocused herdr pane. Codex uses a binding recorded during its turn (`CSR_NO_CODEX_PANE_BINDING=1` disables it). For agy, herdr's agy integration must report the session ID.
- **Approve Bridge messaging tools during setup.** Setup and `companion bridge on` can preapprove `csr_bridge_pull`, `csr_bridge_publish` and `csr_bridge_ack` for Codex and agy while preserving custom policies.
- **Keep a lead eligible while its run is alive.** Working in another pane no longer disqualifies the current lead solely for being unattended while a run it launched in the room is still live (`CSR_NO_FACTORY_LEAD_HOLD=1` restores the previous behavior).
- **Start a budgeted lane after an idle period.** A lane can fall back to an older reading from the current quota window when its own usage check confirms the same meter (`group = "Codex"` on the pre-launch command gate).
- **Receive missed guard checks.** If an agy guard observation arrives while the run state is locked, the Bridge saves the reason and replays it so the lead sees the blocker.

### Companion and Transcript mirror

- **Vendor-aware sheets and stable clicks.** The work-status sheet identifies Codex and agy sessions and labels unmeasured costs; open popups keep their item on redraw, and clicks act on the row under the pointer.
- **Omit images from new mirror writes.** Recognized base64 PNG, JPEG, GIF and WebP payloads become markers before secret scrubbing (`CSR_MIRROR_KEEP_IMAGES=1` keeps them; older mirror copies retain existing images).
- **Recall coverage and warming.** `csr-engine status` reports `recall_7d` prompt coverage; large-corpus keyword queries can narrow to selective terms (`CSR_KEYWORD_ALL_TERMS=1` restores full queries); the daemon can warm active serving index files (`CSR_NO_INDEX_KEEPWARM=1` disables warming).

## [10.1.4] - 2026-12-06

Lead leases and elections for the Bridge, first-call enrollment for Codex app-server threads, a multi-vendor Usage headline, dreamer-given session names, and reliability fixes for the Bridge card and release workflow.

- **Bridge database integrity:** Process locks across opens, write blocking after repeated I/O errors, 24 verified hourly snapshots, and read-only / snapshot access under write-denied sandboxes.
- **First-call enrollment, lead leases and elections:** Codex app-server threads enroll on their first MCP call; headless leads hold a prompt-cache lease; elections score candidates across quota headroom, capability rung (4 or 5 on the 5-rung ladder), warm cache, open work, owner window, context headroom and load (`csr-engine companion bridge lead elect --stats`). Headless lead seats stay disabled (`job = "lead"` runs as an ordinary worker).
- **API lanes and Console balance:** Run `claude --bare` workers on Anthropic API credit (`cap_usd`, `credit` gate), dry-size first prompts with `--dry`, and poll Console balance via `csr-engine companion api setup --console`.
- **Masthead work names, Where the work stands, and Silent faults:** Held 2–4 word session work names from existing dreamer looks; `N` opens Where the work stands; Usage shows per-vendor forecasts, API lanes block, and **Needs you** silent fault alerts.

## [10.1.3] - 2026-11-30

The Bridge launches on by default for disclosed vendors (`Claude Code`, `Codex`, `agy`), with typed notes, secret scrubbing, `<private>` tag stripping, `[[CSR:BRIDGE]]` loop prevention, managed worker lanes (`bridge.toml`), team maps, per-vendor limits charts, Codex and agy panes in herdr, and opt-in Neon reader support.

## [10.1.2] - 2026-11-23

`CSR_NO_DREAMING=1` also stops live companion looks (winning over `/config`), `/csr dreams` and pane cards report when `CSR_NO_DREAMING` stopped dreams, turning Dreams off mid-session stops finished-agent looks, `cookie` updated to 0.18.3, and added the [How the companion thinks](#/docs/how-the-companion-thinks) guide.

## [10.1.1] - 2026-11-23

Fixes from the first week of 10.1.0. `csr_transcript` view `slice` takes an `offset`, so a long turn can be read whole.

## Where to go next

- [Read What's new in 10.1](#/docs/whats-new) for release highlights and measured benchmarks.
- [Follow Upgrading](#/docs/upgrading) to update your binary, hooks and running agent sessions.

# Upgrading

Install the new version, run setup again and restart your agents. Your history stays.

## Upgrade within 10.x

A running agent or daemon keeps the old program until it restarts.

1. Install the new version with the install script or `npm install -g claude-self-reflect`.
2. Run `claude-self-reflect setup` for npm, or `csr-engine setup` otherwise. It is safe to repeat. It refreshes hooks, MCP registrations and, on macOS, the daemon. Local memory and what-if questions are on by default, with saved opt-outs retained. Codex asks again to approve the changed hooks in `/hooks`. Start a new agy session.
3. Run `csr-engine status`. `hooks_missing` lists hooks that are not installed. `stale_processes` lists processes on the old program.
4. Restart the coding agent sessions that were open.

With npm, use `claude-self-reflect setup`. npm can skip the install script, which leaves the old engine in place. This command downloads the matching engine first. Check `csr-engine --version`.

On macOS the daemon notices the new program and restarts. If you started a daemon by hand, on Linux or elsewhere, stop it and start it again.

## From 10.1.6 to 10.1.7

No manual migration is needed. Some things happen by themselves, in the background:

- **An import repair.** It runs once. It looks for conversations an earlier version cut short and reads their transcripts again, if they are still on disk.
- **A search for secrets.** The daemon goes through the text already in the main database with the new rules. `csr-engine backfill secrets --dry-run` counts them first. `CSR_NO_SECRET_SCRUB=1` turns all secret removal off.

One new thing is on, if you use the Bridge:

- **A question or a task can wake an idle agent.** The turn uses that agent's plan, at most six times an hour for each session, and runs with the permissions that session has. Nobody has to be watching. `csr-engine companion bridge wake off` turns it off for this machine.

## From 10.1.5 to 10.1.6

No manual migration is needed. Check your free disk space first.

### Free disk space

- **The second index.** In a test with 9,415 conversations it took 3.76 GB.
- **Old Codex and agy passages.** The first start files them under the project their folder belongs to, once. On one 61 GB store this rewrote about a third of the file.
- **Time Machine (macOS).** Local snapshots can hold the old pages until they expire, so free space can drop by that much for a while. Setup leaves the older index, the models and the cache out of your backups. The new index, `parts-v1`, is in them.
- **The models.** 360 MB to 1.65 GB, once.

`du -sh ~/.claude-self-reflect` shows what you use now.

### The new search

10.1.6 adds a second index over message parts: your words, the agent's words and thinking, tool calls and tool output. It fetches new search models from Hugging Face. The first download is about 960 MB on a Mac with a supported GPU and about 360 MB on any other machine, up to 1.65 GB and 710 MB when many of your prompts are not in English. [What the first run downloads](#/docs/installation#what-the-first-run-downloads) has the full table.

- The daemon builds the index in the background. On Linux and WSL2 you need no daemon: the first open agent session builds it.
- The earlier search answers until the index is ready. On battery the first build adds words only.
- `csr-engine status` shows the build. `csr-engine vindex parts` builds it now.
- `CSR_MESSAGE_PARTS=0` keeps the earlier search and downloads none of these models.

### The new panel

In herdr, the Companion now opens as a picture panel. It needs a terminal that shows pictures, and a GPU. Without them you get the cards you know. To keep those cards, set `CSR_COMPANION_RENDERER=classic`. See [the Companion](#/docs/companion).

### New things that are on

- **Dreams go to your agent.** Five seconds after a new dream appears, it goes to the agent in that window. Setup tells you and asks whether to keep it. `csr-engine setup --dreams-to-agent off` turns it off.
- **Compact offers for Codex.** Ask is the default and comes with the Bridge hooks. In Codex, type `/hooks` again to approve the changed hooks. Auto uses Codex’s own post-turn setting. [How to turn it off](#/docs/compaction#ask-auto-or-off).
- **Gemini in the usage meters** needs agy 1.5.22 or later. Run `agy update`, and `agy` to sign in.

Also in this upgrade:

- The upgrade downloads no Gemma model. Gemma is opt-in with `CSR_GEMMA_DIMS=768` or `256`. See [Configuration](#/docs/configuration).

The first hours after upgrading may read more from disk while the vector index and message parts are built and old proof links are checked once. Rebuilds normally wait four hours and enough changes. They run in a separate process while imports continue. Verified Codex forks avoid duplicating the parent’s indexed history. Provenance, integrity and index checks run less often. Concurrent first starts wait for store setup, and a failed integrity check is repeated on a fresh connection.

Growing sessions, including Codex subagents, recheck changed messages and the records that depend on them. The background service builds import indexes one at a time during idle periods, or between imports if the computer stays busy for six hours, at least a minute apart. Restarting the service preserves the wait and completed work. A first import writes about 27% more to disk in our test so that later work reads far less.

## Go back to 10.1.5

1. Install the older version: `npm install -g claude-self-reflect@10.1.5`, or

   ```bash
   curl -fsSL https://raw.githubusercontent.com/ramakay/claude-self-reflect/main/scripts/install.sh | sh -s -- --version v10.1.5
   ```

2. Run `claude-self-reflect setup` for npm, or `csr-engine setup` otherwise.
3. Restart your agents.

Your history stays. We tested this with a small store on a Mac: 10.1.5 opened a store that 10.1.6 had used, searched it, imported a new session and read the Bridge room. 10.1.6 then opened both again. Goals you set stay for when you return. 10.1.5 does not show them.

10.1.5 does not use the message index. To get its disk space back, delete `~/.claude-self-reflect/parts-v1`. 10.1.6 builds it again if you return. Sessions whose original transcript is gone can come back with less detail, because only this index held their full tool output.

## Older 10.x versions

- **From 10.1.4:** no manual migration. If you budget a Codex lane and want its idle baseline, set `group = "Codex"` on the lane's command gate in `bridge.toml`.
- **From 10.1.3:** no migration. A lane with `job = "lead"` now runs as an ordinary worker, with one warning from `csr-engine companion bridge config check`.
- **From 10.1.2:** no migration. Since 10.1.3 the Bridge is on by default, and it writes a block into your agents' instruction files. See [The Bridge](#/docs/bridge).

## Upgrade from 9.5.8

- **npm:** run `npm install -g claude-self-reflect`, then `claude-self-reflect setup`.
- **curl installer:** run the install script and answer yes at "Run setup now?".

Then restart your agents. Setup adds the Companion plugin: it opens a pane inside herdr, or you can type `/csr` in Claude Code. See [Choose your view](#/docs/companion-views). The first daemon start rebuilds the older index, and search answers by words only until it is done.

## Upgrade from v7.x

v8.0 replaced the Python, Docker and Qdrant stack with one Rust binary. Your JSONL transcripts are not touched, and the current importer reads them.

Check first that your original conversation files and a verified backup are there. Then stop the old services and remove the old entry:

```bash
docker compose down
claude mcp remove claude-self-reflect
```

Install the new version, run `csr-engine setup` and restart your agents.

## Coming from another tool

Install Self-Reflect beside it. It reads your existing transcripts, so there is nothing to convert.

## Where to go next

- [Read the Changelog](#/docs/changelog) for what each release changed.
- [Troubleshoot an upgrade](#/docs/troubleshooting) if hooks or tools still look old.

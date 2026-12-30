# Hooks

Hooks are how Self-Reflect adds past work to a session and records what the session did.

## Which host runs what

- **Claude Code:** setup installs eight hooks on seven events.
- **Codex and agy:** prompt recall, opening recaps and confirmed file edits are on by default. Review Codex hooks in `/hooks` and start a new agy session. Recall uses past sessions from the same folder, or from anywhere in the same git repository. Outside git, only the exact folder counts. A worktree with another project name can be left out. The recap uses only sessions with the same project name: the folder below `projects/`, or the folder's own name elsewhere. A repository inside it counts as another project. This follows git as it is today: if an inner repository is no longer there, because you deleted it, took it into the outer one or disconnected its disk, its earlier sessions count too. An old session is left out when no record names its folder any more. For Claude Code the record is the transcript, Self-Reflect's copy or Claude Code's own history. For Codex it is the transcript. For agy, Self-Reflect stores the folder itself. If your home folder is itself a git repository, only the same folder counts. The [Bridge](#/docs/bridge) shares these hooks.

![Hooks by host and event: what each Claude Code hook adds to the session or records, and which Codex and agy hooks exist after setup](images/diagrams/hooks.svg)

## Claude Code hooks

| Event | Adds to the session | Records | Time limit |
|---|---|---|---|
| SessionStart | Opening recap, at most 3,000 bytes | The folder for the code map | 55 s |
| SessionStart (briefing, runs in the background) | Nothing now. A later start shows it | A briefing written by a model | 145 s |
| UserPromptSubmit | Related past work | Delivery counts | 560 ms |
| PostToolUse | A Bridge note, when one waits | Changed files | 55 s |
| PreCompact | Can hold an idle auto-compaction that the Companion will run | The task anchor | 55 s |
| PostCompact | Nothing | Claude Code's summary | 560 ms |
| Stop | An urgent Bridge note can hold the turn open once | The turn, in a detached process | Returns at once |
| SessionEnd | Nothing | Transcript, story and outcome, in a detached process | Returns at once |

The text a hook adds to your prompt comes from the earlier search over conversation chunks. The new message search is used by the recall tool.

The prompt and post-tool hooks call no model. Recall searches on your machine.

## Session start

<span id="sessionstart--past-context-injection"></span>

The recap states where your last session left off: what got done, what was settled, what is open and the next step. It appears only when there is evidence, such as a commit or a task. Otherwise you get the shorter `CSR CONTINUUM` and `LAST` lines. A `learnt` line lists what was stored for your last session. No model writes these.

After compaction, Claude Code can get a pointer to the replaced turns, which it reads with `csr_transcript`. After `/clear`, it gets at most a short handoff.

Turn parts off with `CSR_NO_RECAP=1`, `CSR_NO_LEARNT=1` and `CSR_NO_COMPACT_POINTER=1`.

**The briefing calls a model by default.** At startup and resume, a background hook runs `claude -p` on your account, at most once per project in 30 minutes. `CSR_NO_AI_NARRATIVES=1` turns it off.

## Each prompt

<span id="userpromptsubmit--predictive-injection"></span>

A prompt can bring back related past work, up to about 500 tokens. It stays quiet when the match is weak. It needs a top score of 0.45 and at least three items. Prompts under 15 characters get nothing, except some short "keep going" prompts. Machine messages get nothing. `CSR_NO_PROMPT_GATE=1` turns the quality gate off.

A prompt such as "what were we doing?" gets the state of a recent session. A question about how something works can get a code map with file pointers.

Recall is on by default. Set `CSR_NO_PROMPT_RECALL=1` where the agent starts to turn it off, in Claude Code, Codex or agy. A prompt then brings no past work, including the "keep going" and "what were we doing?" answers. Bridge notes and [dreams that go to your agent](#/docs/companion#dreams-that-go-to-your-agent) still arrive. Dream lines matched to your prompt do not. In Codex and agy, `CSR_NO_HOST_MEMORY=1` turns off more: recall, the opening recap and edit tracking.

## Around compaction

<span id="session-story--kept-current-at-each-compaction"></span>

[Compaction](#/docs/compaction) says when Self-Reflect offers one and what your agent gets after it.

Before Claude Code compacts, PreCompact can save the current task. It can also start a background check of past decisions against git. `CSR_NO_DREAM_ON_COMPACT=1` stops that check.

After it, Self-Reflect rebuilds the session's story from the summary, with no model call. Set `CSR_STORY_REWRITES=1` to have Haiku write it instead.

## Session end and Stop

<span id="sessionend--automatic-narrative"></span>

In Claude Code, Stop records the turn's files, errors and tasks. SessionEnd imports the transcript and writes the story locally. If that fails, it asks `claude -p`. `CSR_NO_AI_NARRATIVES=1` turns the model call off.

## Recorded edits

<span id="posttooluse--file-edit-tracking"></span>

Claude Code records `Edit`, `Write`, `MultiEdit` and recognized `Bash` writes. The hook also matches `NotebookEdit` but skips it in file history. Search by file uses this record.

Codex tracks confirmed `apply_patch` edits. agy tracks confirmed `edit_file` and `write_file` edits. Both check the result in the Git worktree. Neither local record includes shell writes.

The Bridge can report file changes to active peers. It reads Codex patches from the session log. It uses file-tool paths in Claude Code and agy. It can also report recognized shell writes from `Bash` and `run_command`. For example, it recognizes `echo hi > note.txt` but misses `cp a b`.

## Check Bridge triggers by host

With the Bridge on, Claude Code hooks also carry notes. UserPromptSubmit delivers notes with your prompt. PostToolUse can report a file change or deliver a waiting note. Stop can hold the turn once for an urgent note. SessionEnd gives up the lead role.

If you decline the Bridge on a fresh install, Codex and agy each get three local memory hooks. Setup adds `stop-what-if` if what-if questions are on. With the Bridge on, each host shares its three hooks with the Bridge. The full Stop hook replaces `stop-what-if`.

Either Stop can start a what-if check in an interactive main session, even with the pane closed. Turning off what-if questions keeps the full Stop hook. The separate `stop-what-if` hook does no compaction work.

| Host | Events with the Bridge | Local memory events (default) |
|---|---|---|
| Codex, `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`) | SessionStart, SessionEnd, UserPromptSubmit, PostToolUse for all tools, Stop, PreCompact, PostCompact, PreToolUse for `Bash` (managed workers only) | SessionStart, UserPromptSubmit, PostToolUse for `apply_patch` |
| agy, `~/.gemini/config/hooks.json` | SessionStart, PreInvocation, PostToolUse, Stop | SessionStart, PreInvocation, PostToolUse for `edit_file`, `write_file` and `run_command` |

**Codex compaction.** In an interactive terminal, Ask needs the full Bridge Stop hook. PreCompact and PostCompact track who started compaction and when it ended. Either local or Bridge SessionStart can restore a note. Installed hooks still work after `bridge off`. Run `csr-engine companion bridge codex-compact set off` before exporting `CSR_NO_CODEX_COMPACT=1`. See [Compaction](#/docs/compaction#in-codex).

**Dreams.** UserPromptSubmit can also carry a dream to your agent, when one waits for your next message. See [Dreams that go to your agent](#/docs/companion#dreams-that-go-to-your-agent).

Local memory works without the Bridge. Review new Codex hooks with `/hooks`. Start a new agy session to load changes. In Codex and agy, subagents and Neon workspaces skip all three local memory features. Managed Bridge workers skip the recap and prompt recall. The edit hook can still record their changes.

## Code map

SessionStart and PostToolUse note the folder you work in. The daemon maps repositories used in the last 24 hours (`CSR_CODEMAP_ACTIVE_HOURS`). For Desktop, Documents, Downloads, iCloud Drive and `/Volumes`, the session maps the repository itself. `CSR_NO_CODEMAP=1` turns mapping off.

## When a hook fails

The host continues. Three hooks can stop something on purpose: an urgent note holds Stop once, PreCompact can hold an idle compaction, and a guard can deny a command in a managed worker.

## Install and check

```bash
csr-engine hook install
# After you read the proposed entries:
csr-engine hook install --apply
```

`csr-engine telemetry` shows hook timings. `csr-engine status` shows `recall_7d`: the prompts answered, fallen back, undecided and timed out in seven days.

Turn off local memory for Codex and agy with `csr-engine setup --host-memory off`. Restore either with `csr-engine setup --host-memory codex` or `csr-engine setup --host-memory agy`. The saved choice survives upgrades. The Bridge and what-if questions keep their own settings. `CSR_NO_HOST_MEMORY=1` stops local memory without removing installed hooks.

## Where to go next

- [Find the switch for a hook](#/docs/configuration)

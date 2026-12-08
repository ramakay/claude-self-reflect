# Choose how your coding agents pick up earlier work

Agents, Prepared not Prompted. Choose a path to recover a decision yourself or hand it to another coding agent.

**Works in** Claude Code, Codex and agy for read-back and Bridge notes. Claude Code only for the git check and automatic recall.

## Read back a decision

**Works in** Claude Code, Codex and agy.

Ask for the turn where you settled a question. Your agent can read the original transcript or a scrubbed copy captured before the original disappeared. [Recover the words and check their source](#/docs/recovery).

## Hand a decision to another agent

**Works in** Claude Code, Codex and agy with Bridge enabled.

Leave a short note in the repository’s room. Include the session and turn so the next agent can check the decision. An addressed note can reach the recipient on its next prompt. [Send a Bridge note](#/docs/bridge).

## Check which commit changed the code

**Works in** Claude Code today.

Claude Code records edits as you work. The git check can use a recorded edit to identify the commit that removed a function, even when a later commit touched the same file. [Trace the git check](#/docs/architecture#check-a-recorded-edit-against-git).

## What are the limits?

Only Claude Code recalls past work without a request, shows an opening recap and captures episodes. Nightly model threads and live companion looks also require Claude Code. In Codex and agy, ask for search or read-back explicitly. An agy session in an unknown, unenrolled workspace can have a mirror without a search entry. Plain setup needs Claude Code for a clean exit.

In the December 2026 evaluation, the target appeared in the first five results for 9 of 100 reworded questions on the sealed set and 48 of 50 exact-wording questions on the development bank. [Check the measurements](#/docs/whats-new#compare-the-measurements).

## Explore tools and controls

Use the [command reference](#/docs/cli) to inspect a mirror, a dream journal or engine health. Use the [tool reference](#/docs/mcp-tools) to look up files, search other imported projects or inspect the sessions behind a code change.

Check the [caller and billing table](#/docs/privacy) before enabling a model caller. The [operator settings](#/docs/configuration) list controls for capture, search and the daemon.

## Where to go next

- [Install](#/docs/installation) to register your coding agents and choose what to enable.
- [Recover a turn](#/docs/recovery) when you want to resume your own work.
- [Hand off a decision](#/docs/bridge) when another agent needs the evidence.

//! Default plain kit templates installed under `<keep>/bridge-kits/plain/`.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::companion::private;

pub const PLAIN_RULES: &str = "\
# Plain Bridge Rules

Work on the assigned branch in {worktree}.

- Read `{worktree}/CLAUDE.md` and `{worktree}/AGENTS.md` if they exist, and follow the repository's own rules.
- Never read, print, copy, or commit `.env*` files or secrets.
- Never use `--no-verify`; when a git hook blocks, fix the cause.
- Never run `git push`, `gh`, `pkill`, `killall`, or `launchctl`, and never merge into `main`.
- No AI attribution anywhere in commits or notes.
- Commit selected paths via `csr-engine companion bridge commit --message FILE PATH...` (uses this repository's local hooks).
- Talk to the lead only through `csr-engine companion bridge ask` and `csr-engine companion bridge note`.
- Run long commands in the foreground with a long timeout.
- `.agents/` at your worktree root is the inbox harness; never edit or commit it.
";

pub const PLAIN_KICKOFF: &str = "\
Work on the brief in {run_dir}/brief.md. Read RULES.md and LOCAL.md in that directory. The project worktree is {worktree}. Use csr-engine companion bridge ask for decisions and note ready-for-review for the final report. Re-read the brief at each milestone.
";

/// Return `(RULES.md, KICKOFF.md)` paths for the plain kit under `<keep>/bridge-kits/plain/`.
pub fn plain_paths(keep: &Path) -> (PathBuf, PathBuf) {
    let dir = keep.join("bridge-kits").join("plain");
    (dir.join("RULES.md"), dir.join("KICKOFF.md"))
}

/// Write `<keep>/bridge-kits/plain/{RULES.md,KICKOFF.md}` when absent, preserving user edits.
pub fn ensure_plain(keep: &Path) -> Result<(PathBuf, PathBuf)> {
    let (rules, kickoff) = plain_paths(keep);
    if let Some(dir) = rules.parent() {
        private::ensure_dir(dir, keep)?;
    }
    if !rules.try_exists()? {
        private::write_atomic(&rules, PLAIN_RULES, keep)?;
    }
    if !kickoff.try_exists()? {
        private::write_atomic(&kickoff, PLAIN_KICKOFF, keep)?;
    }
    Ok((rules, kickoff))
}

/// Render a `[kits.plain]` TOML stanza with absolute template paths.
pub fn plain_stanza(keep: &Path) -> String {
    let (rules, kickoff) = plain_paths(keep);
    format!(
        "[kits.plain]\nrules = {:?}\nstudio = \"none\"\nkickoff = {:?}\n",
        rules.display().to_string(),
        kickoff.display().to_string()
    )
}

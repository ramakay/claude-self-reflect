//! The `csr-engine backfill` subcommands, as clap sees them. Lives here so `main.rs` stays small.

use std::path::PathBuf;

use csr_engine::import::scrub::skill_rows::cli::SkillRowsArgs;

#[derive(clap::Subcommand, Debug)]
pub(crate) enum BackfillAction {
    /// Capture corrections, redirects, and explicit abandoned approaches from transcripts.
    Intent {
        /// Ignore events older than this UTC date (YYYY-MM-DD).
        #[arg(long)]
        since: Option<String>,
        /// Restrict to one normalized Claude project name.
        #[arg(long)]
        project: Option<String>,
        /// Print counts without inserting intent_events rows.
        #[arg(long)]
        dry_run: bool,
        /// Compare deterministic events with verified narrator-ledger quotes.
        #[arg(long)]
        ledger: Option<PathBuf>,
    },
    /// Plan what a re-parse would change. Deletes nothing: a real run refuses,
    /// CSR text is labeled in search instead.
    Scrub {
        /// Print per-conversation plans (the only mode that runs).
        #[arg(long)]
        dry_run: bool,
        /// Restrict the plan to one conversation holding labeled CSR text.
        #[arg(long)]
        conversation: Option<String>,
        /// Only list conversations whose transcript is a CSR agent prompt
        /// (narrator, ratification, briefing children).
        #[arg(long)]
        agent_transcripts: bool,
        /// Also scrub conversations active in the last 15 minutes (source file
        /// or newest chunk). Off by default: a live session's hooks may be
        /// writing them.
        #[arg(long)]
        include_active: bool,
        /// Run even though other processes hold the database open (the
        /// preflight lists them). Their writes can race the scrub.
        #[arg(long)]
        force: bool,
    },
    /// Count the stored skill instructions that were indexed as the person's
    /// own words. Writes nothing unless --apply or --restore is given.
    SkillRows(SkillRowsArgs),
}

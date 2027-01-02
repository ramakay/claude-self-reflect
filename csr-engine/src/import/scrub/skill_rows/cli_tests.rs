//! Synthetic fixtures only, as in the parent file. The database of each test
//! is a file that the test makes in a temporary folder.

use clap::Parser;

use crate::import::scrub::skill_rows::cli::SkillRowsArgs;

/// The command line, as clap reads the flags.
#[derive(Parser, Debug)]
struct Line {
    #[command(flatten)]
    flags: SkillRowsArgs,
}

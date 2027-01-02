//! `companion pane --json` and `--json --cards`: plain `--json` is the summary and `schema` and
//! composes no pane (every caller of `--json` pays for it); the cards are an explicit ask.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{cli::PaneArgs, contract, paths::Paths};
use pane_home::*;
use serde_json::Value;

const SID: &str = "sess-now";

fn json_args(extra: &[&str]) -> PaneArgs {
    use clap::Parser;
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    let repo = repo();
    let mut argv = vec!["test", "--repo", repo.to_str().unwrap(), "--sid", SID];
    argv.extend(extra);
    TestArgs::parse_from(argv).pane
}

/// The status text reads the session's usage file: the app writes `dreamsStopped` there while
/// `CSR_NO_DREAMING` is set where Claude Code runs.
#[test]
fn the_status_text_does_not_read_as_on_while_the_usage_file_says_stopped() {
    let (_home, paths) = rich_home();
    let status = |paths: &Paths| {
        let got = contract::pane_json(paths, &json_args(&["--json"]), SID, NOW);
        got["status"].as_str().unwrap().to_owned()
    };
    assert!(status(&paths).ends_with("4 dreams this week"));
    let file = paths.keep.join("usage").join(format!("{SID}.json"));
    let mut usage: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    usage["dreamsStopped"] = Value::Bool(true);
    std::fs::write(&file, usage.to_string()).unwrap();
    let stopped = status(&paths);
    assert!(stopped.ends_with("dreams stopped by CSR_NO_DREAMING"));
    assert!(!stopped.contains("dreams this week"));
}

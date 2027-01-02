//! "Where the work stands" through the real pane: a tap on the masthead name or `N` opens it,
//! `esc` goes back, `T` keeps the Team sheet.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::pane::Pane;
use pane_home::*;

/// What `c` copies from the popup that is open now, if one is.
fn copied(pane: &mut Pane, cols: usize, rows: usize) -> Option<String> {
    pane.frame(cols, rows, NOW);
    let _ = pane.take_copy();
    pane.key("c");
    pane.take_copy()
}

#[test]
fn a_codex_pane_counts_commits_in_the_rollouts_folder() {
    use serde_json::json;
    use std::{
        fs,
        path::Path,
        process::Command,
        time::{Duration, Instant, UNIX_EPOCH},
    };

    let (home, paths) = state_home("02-running");
    let checkout = home.path().join("codex-checkout");
    let pane_repo = home.path().join("pane-checkout");
    fs::create_dir(&checkout).unwrap();
    fs::create_dir(&pane_repo).unwrap();
    let git = |repo: &Path, args: &[&str]| {
        let mut git = Command::new("git");
        for (key, _) in
            std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("GIT_"))
        {
            git.env_remove(key);
        }
        let date = format!("@{} +0000", NOW as i64 - 60);
        let status = git
            .arg("-C")
            .arg(repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.com",
                "-c",
                "commit.gpgSign=false",
            ])
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    };
    git(&pane_repo, &["init", "-q"]);
    git(&checkout, &["init", "-q"]);
    git(
        &checkout,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "--allow-empty",
            "-qm",
            "Fixture",
        ],
    );

    let sessions = paths.home.join(".codex/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-fixture-sheet-session.jsonl");
    let meta = json!({"type": "session_meta", "timestamp": NOW - 600., "payload": {
        "id": "sheet-session", "cwd": checkout,
    }});
    fs::write(&rollout, format!("{meta}\n")).unwrap();
    fs::File::options()
        .write(true)
        .open(&rollout)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs_f64(NOW - 120.))
        .unwrap();

    let (cols, rows) = (35, 30);
    let mut a = args("main", "codex:sheet-session", cols, rows);
    a.repo = pane_repo;
    let mut pane = Pane::new(paths, &a);
    pane.pixels = false;
    pane.frame(cols, rows, NOW);
    pane.key("N");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let copy = copied(&mut pane, cols, rows).unwrap_or_default();
        assert!(copy.contains("Now: Codex waits for your prompt."));
        assert!(copy.contains("not measured for Codex"));
        if copy.contains("Done: 1 commit in this repo since") {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
}

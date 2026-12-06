//! "Where the work stands" through the real pane: a tap on the masthead name or `N` opens it,
//! `esc` goes back, `T` keeps the Team sheet.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{pane::Pane, render::text};
use pane_home::*;

const SHEET: &str = "# Where the work stands\n";
/// A header row on the name keeps the header's old act name (the instrument fixtures pin it).
const NAME: &str = "instrument:team";

fn pane(state: &str, cols: usize, rows: usize, pixels: bool) -> (tempfile::TempDir, Pane) {
    let (home, paths) = state_home(state);
    let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
    pane.pixels = pixels;
    if pixels {
        pane.enable_cards();
    }
    pane.frame(cols, rows, NOW);
    (home, pane)
}

/// What `c` copies from the popup that is open now, if one is.
fn copied(pane: &mut Pane, cols: usize, rows: usize) -> Option<String> {
    pane.frame(cols, rows, NOW);
    let _ = pane.take_copy();
    pane.key("c");
    pane.take_copy()
}

fn plain(pane: &mut Pane, cols: usize, rows: usize) -> String {
    pane.frame(cols, rows, NOW)
        .iter()
        .map(|l| text::plain(l).trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_tap_on_the_name_row_and_n_open_the_sheet_and_esc_goes_back() {
    for (cols, rows) in [(35, 30), (60, 40)] {
        let (_home, mut pane) = pane("11-last-time", cols, rows, true);
        assert_eq!(pane.act_row(NAME), Some(0));
        pane.click(0, 4, NOW);
        let copy = copied(&mut pane, cols, rows).unwrap_or_default();
        assert!(copy.starts_with(SHEET), "a tap on row 0 opens the sheet");
        assert!(copy.contains("Blocked: ") && copy.contains("(source: "));
        pane.key("escape");
        assert!(copied(&mut pane, cols, rows).is_none(), "esc closes it");
        pane.key("N");
        let copy = copied(&mut pane, cols, rows).unwrap_or_default();
        assert!(copy.starts_with(SHEET), "N opens the sheet");
        // N again closes it, as it opened it.
        pane.key("N");
        assert!(copied(&mut pane, cols, rows).is_none(), "N closes it");
    }
}

/// A home with the bridge on and a live Codex peer in the room, so the header draws its team row.
fn team_pane(cols: usize, rows: usize) -> (tempfile::TempDir, Pane) {
    use csr_engine::bridge::{
        item::{Origin, Provider},
        scope,
        store::{self, BridgeStore},
    };
    use std::time::{Duration, Instant};
    let (home, paths) = state_home("02-running");
    let repo = home.path().join("work");
    let mut git = std::process::Command::new("git");
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
        git.env_remove(key);
    }
    assert!(git
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    scope::set_enabled(
        &paths.keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex],
    )
    .unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: worktree.clone(),
    };
    let host = origin(Provider::Claude, "sess-now");
    let peer = origin(Provider::Codex, "0a21f000-fixture-codex");
    store::explicit_join(&store, &room, &host, None, NOW - 12.).unwrap();
    store::explicit_join(&store, &room, &peer, None, NOW - 12.).unwrap();
    store
        .begin_turn(&room, &peer, "active", Some("Build the card"), NOW - 360.)
        .unwrap();
    let mut a = args("main", "sess-now", cols, rows);
    a.repo = repo;
    let mut pane = Pane::new(paths, &a);
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(cols, rows, NOW);
    (home, pane)
}

#[test]
fn with_a_team_row_the_name_row_opens_the_sheet_and_the_team_row_the_team() {
    let (cols, rows) = (35, 30);
    let (_home, mut pane) = team_pane(cols, rows);
    assert_eq!(pane.act_row(NAME), Some(0));
    assert_eq!(pane.act_row("instrument:roster"), Some(1));
    pane.click(0, 4, NOW);
    assert!(copied(&mut pane, cols, rows).is_some_and(|c| c.starts_with(SHEET)));
    pane.key("escape");
    pane.frame(cols, rows, NOW);
    pane.click(1, 4, NOW);
    let team = copied(&mut pane, cols, rows).unwrap_or_default();
    assert!(!team.is_empty() && !team.starts_with(SHEET));
    pane.key("escape");
    pane.key("T");
    assert_eq!(copied(&mut pane, cols, rows), Some(team));
}

#[test]
fn t_keeps_the_team_sheet_from_the_main_page_and_from_the_sheet() {
    let (cols, rows) = (35, 30);
    let (_home, mut pane) = pane("11-last-time", cols, rows, true);
    pane.key("T");
    let team = copied(&mut pane, cols, rows).unwrap_or_default();
    assert!(!team.is_empty() && !team.starts_with(SHEET));
    pane.key("escape");
    pane.key("N");
    assert!(copied(&mut pane, cols, rows).is_some_and(|c| c.starts_with(SHEET)));
    pane.key("T");
    assert_eq!(copied(&mut pane, cols, rows), Some(team));
}

#[test]
fn after_a_compaction_the_sheet_reads_the_tally_saving_and_cost_from_the_live_pane() {
    let (cols, rows) = (35, 30);
    let (_home, mut pane) = pane("06-after", cols, rows, true);
    pane.key("N");
    let copy = copied(&mut pane, cols, rows).unwrap_or_default();
    let row = |label: &str| {
        copy.lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_default()
            .to_owned()
    };
    for label in [
        "Saved by compaction: ",
        "\u{2212} Compaction cost: ",
        "= Net from compaction: ",
    ] {
        let line = row(label);
        assert!(!line.is_empty(), "a waterfall row is missing from the copy");
        assert!(
            !line.contains(": unknown"),
            "a tally figure reads unknown in the live pane"
        );
    }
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
        assert!(copy.contains("Now: Codex waits for your prompt."), "{copy}");
        assert!(copy.contains("not measured for Codex"), "{copy}");
        if copy.contains("Done: 1 commit in this repo since") {
            break;
        }
        assert!(Instant::now() < deadline, "{copy}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The sheet through the candidate CLI, for review: `CSR_SHEET_SHOTS=<dir>` writes
/// `sheet-35x30/` and `sheet-35x20/` (both themes) from the compacted fixture session with a
/// derived registry name, a held work name 2 days old and Neon looks. Nothing runs without it.
#[test]
fn export_the_sheet_for_review() {
    let Some(dir) = std::env::var_os("CSR_SHEET_SHOTS").map(std::path::PathBuf::from) else {
        return;
    };
    let (_home, paths) = state_home("06-after");
    let sessions = paths.home.join(".claude/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let registry = r#"{"sessionId":"sess-now","name":"csr-engine-50","nameSource":"derived"}"#;
    std::fs::write(sessions.join("4242.json"), registry).unwrap();
    let named = csr_engine::companion::work_name::offer(
        &paths.keep,
        "sess-now",
        "10.1.4 release coordination",
        NOW - 2. * 86400.,
    );
    assert!(named.unwrap());
    let look = serde_json::json!({"kind": "look", "session": "sess-now", "reader": "neon",
        "outcome": "none", "at": NOW - 900.,
        "usage": {"input_tokens": 990_000, "output_tokens": 270_000,
            "cache_read_input_tokens": 140_000}});
    let mut log = std::fs::read_to_string(paths.keep.join("dreams.jsonl")).unwrap_or_default();
    log.push_str(&format!("{look}\n"));
    std::fs::write(paths.keep.join("dreams.jsonl"), log).unwrap();
    for rows in [30, 20] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .env("HOME", &paths.home)
            .env("CSR_COMPANION_CELL", "26x58")
            .env("CSR_PANE_KEYS", "N")
            .args(["companion", "pane", "--sid", "sess-now", "--cols", "35"])
            .args(["--rows", &rows.to_string(), "--now", &NOW.to_string()])
            .args(["--page", "main", "--png"])
            .arg(dir.join(format!("sheet-35x{rows}")))
            .output()
            .unwrap();
        assert!(out.status.success(), "the candidate CLI drew the sheet");
    }
}

#[test]
fn the_text_pane_reads_the_sheet_in_35_columns() {
    let (cols, rows) = (35, 30);
    let (_home, mut pane) = pane("11-last-time", cols, rows, false);
    pane.key("N");
    let shown = plain(&mut pane, cols, rows);
    assert!(shown.contains("Where the work stands"));
    assert!(shown.contains("Done:") && shown.contains("Blocked:"));
    assert!(shown.lines().all(|l| l.chars().count() <= cols));
    pane.key("escape");
    assert!(!plain(&mut pane, cols, rows).contains("Blocked:"));
}

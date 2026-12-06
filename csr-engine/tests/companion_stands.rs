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

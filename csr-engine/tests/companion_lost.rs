//! Compaction figures, retained thread actions, and the carry that reads the preceding session.
//! UI checks drive the actual pane; carry tests verify that background work is never awaited.
use csr_engine::companion::{cli::PaneArgs, pane::Pane, paths::Paths};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Once,
    time::{Duration, SystemTime},
};

/// The pinned clock of the rich fixture.
const NOW: f64 = 1792320000.;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/companion")
}
fn rich() -> PathBuf {
    fixture().join("rich")
}
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn fill(text: &str, home: &str) -> String {
    text.replace("<REPO>", &repo().to_string_lossy())
        .replace("<HOME>", home)
}
fn copy_tree(from: &Path, to: &Path, home: &str) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let e = entry.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target, home);
        } else {
            let bytes = fs::read(e.path()).unwrap();
            match std::str::from_utf8(&bytes) {
                Ok(text) => fs::write(&target, fill(text, home)).unwrap(),
                Err(_) => fs::write(&target, &bytes).unwrap(),
            }
        }
    }
}
/// The goldens carry local times, so the clock is UTC; and nothing here may type into a real agent pane.
fn quiet_env() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::env::set_var("TZ", "UTC");
        std::env::remove_var("HERDR_PANE_ID");
    });
}
/// The rich HOME as tests/companion_frame.rs builds it.
fn rich_home() -> (tempfile::TempDir, Paths) {
    quiet_env();
    let d = tempfile::tempdir().unwrap();
    let home = d.path().to_string_lossy().into_owned();
    copy_tree(&fixture().join("home"), d.path(), &home);
    copy_tree(&rich().join("home"), d.path(), &home);
    let paths = Paths::new(d.path().into());
    let _ = fs::remove_file(&paths.db);
    let con = rusqlite::Connection::open(&paths.db).unwrap();
    con.execute_batch(include_str!("fixtures/companion/home.sql"))
        .unwrap();
    con.execute(
        "update intent_events set transcript_path=?",
        [paths
            .projects
            .join("fixture/sess-now.jsonl")
            .to_string_lossy()
            .as_ref()],
    )
    .unwrap();
    for (id, file) in [(1, "csr-engine/src/main.rs"), (2, "csr-engine/src/lib.rs")] {
        con.execute(
            "update witness_ledger set file=?1 where id=?2",
            rusqlite::params![repo().join(file).to_string_lossy(), id],
        )
        .unwrap();
    }
    con.execute_batch(&fill(
        &fs::read_to_string(rich().join("home.sql")).unwrap(),
        &home,
    ))
    .unwrap();
    let pins: Value =
        serde_json::from_str(&fs::read_to_string(rich().join("mtimes.json")).unwrap()).unwrap();
    for (rel, secs) in pins.as_object().unwrap() {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(d.path().join(rel))
            .unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs_f64(secs.as_f64().unwrap()))
            .unwrap();
    }
    (d, paths)
}
/// `watch` is the running pane (it keeps what it works out, and reads the earlier session off the draw path); without
/// it, the one-shot `--frame`.
fn args(sid: &str, watch: bool) -> PaneArgs {
    use clap::Parser;
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    let repo_dir = repo();
    let mut argv = vec!["test", "--repo", repo_dir.to_str().unwrap()];
    if !watch {
        argv.push("--frame");
    } else {
        argv.push("--watch");
    }
    argv.extend([
        "--page", "main", "--cols", "100", "--rows", "70", "--sid", sid,
    ]);
    TestArgs::parse_from(argv).pane
}
fn pane(sid: &str, watch: bool) -> (tempfile::TempDir, Paths, Pane) {
    let (home, paths) = rich_home();
    let pane = Pane::new(paths.clone(), &args(sid, watch));
    (home, paths, pane)
}

/// A 100x100 frame: room for a second thread opened with its asks, below In flight, How Claude
/// read you and the value row.
fn tall(pane: &mut Pane, at: f64) -> Vec<String> {
    pane.frame(100, 100, at)
}
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() || d == '\\' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}
fn screen(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| plain(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every thread's own row, top to bottom: `lost:<key>`, not one of its answers (`lost:<key>:side`).
fn thread_rows(pane: &Pane) -> Vec<(usize, Value)> {
    let mut rows: Vec<(usize, Value)> = vec![];
    // a thread's title takes two rows, and both carry its act: keep the first
    for (row, act) in &pane.acts {
        let own = act["key"]
            .as_str()
            .is_some_and(|k| k.starts_with("lost:") && k.matches(':').count() == 1);
        if own
            && rows
                .last()
                .is_none_or(|(_, last)| last["key"] != act["key"])
        {
            rows.push((*row, act.clone()));
        }
    }
    rows
}
fn thread_row(pane: &Pane) -> (usize, Value) {
    thread_rows(pane).remove(0)
}
/// The row of a thread's answer and a column inside the span for it.
fn answer(pane: &Pane, pick: &str, thread: &str) -> (usize, usize) {
    for (row, act) in &pane.acts {
        if act["lost"] != thread {
            continue;
        }
        for span in act["spans"].as_array().into_iter().flatten() {
            if span[2] == pick {
                return (*row, span[0].as_u64().unwrap() as usize + 1);
            }
        }
    }
    panic!("no {pick} answer for {thread}");
}

const DRAFT_START: &str = "## Pick up a quiet thread: ";

/// `CSR_SHOW_FRAMES=1 cargo test --test companion_lost -- --nocapture` prints each entry point's
/// popup frame.
fn show(label: &str, frame: &str) {
    if std::env::var_os("CSR_SHOW_FRAMES").is_some() {
        eprintln!("=== {label}\n{frame}");
    }
}

#[test]
fn the_threads_page_opens_the_handoff_from_its_first_answer_and_closing_goes_back() {
    let (_home, _paths, mut pane) = pane("sess-lost", false);
    pane.view = "threads".into();
    tall(&mut pane, NOW);
    let (row, top) = thread_row(&pane);
    let key = top["lost"].as_str().unwrap().to_owned();
    pane.click(row, 0, NOW);
    tall(&mut pane, NOW);
    // the handoff is the first answer; the quick asks are still there, below it
    let (open_row, col) = answer(&pane, "open", &key);
    let (side_row, _) = answer(&pane, "side", &key);
    assert!(open_row < side_row, "{open_row} {side_row}");
    assert_eq!(pane.acts[&open_row]["thread"]["key"], key.as_str());
    let opened = screen(&tall(&mut pane, NOW));
    show(
        "the f threads page, a thread opened (handoff first, quick asks below)",
        &opened,
    );
    assert!(opened.contains("handoff: copy draft · enter in Claude Code"));
    pane.click(open_row, col, NOW);
    let popup = screen(&tall(&mut pane, NOW));
    show(
        "the f threads page, handoff opened from its first answer",
        &popup,
    );
    assert_eq!(pane.view, "main", "the popup floats over the Monologue");
    assert!(popup.contains("Lost and found · 1 of 1"), "{popup}");
    assert!(popup.contains("c copy draft"), "{popup}");
    pane.key("c");
    let draft = pane.take_copy().expect("a draft to copy");
    assert!(draft.starts_with(DRAFT_START), "{draft}");
    assert!(
        draft.contains("csr_transcript(session=\"sess-lost\""),
        "{draft}"
    );
    // closing it goes back to the page it was opened from, not to the dashboard
    pane.key("escape");
    tall(&mut pane, NOW);
    assert_eq!(pane.view, "threads");
    assert!(!pane.instrument_open.threads);
}

//! The pane's idle cost: a frame whose inputs did not change builds, rasters and encodes nothing.
use csr_engine::companion::{cli::PaneArgs, pane::Pane, paths::Paths};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Once,
    time::{Duration, SystemTime},
};

const NOW: f64 = 1792320000.;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/companion")
}
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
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
fn fill(text: &str, home: &str) -> String {
    text.replace("<REPO>", &repo().to_string_lossy())
        .replace("<HOME>", home)
}
fn utc() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| std::env::set_var("TZ", "UTC"));
}
/// The rich private HOME of the instrument tests: a session with a story, shifts and dreams.
fn rich_home() -> (tempfile::TempDir, Paths) {
    utc();
    let rich = fixture().join("rich");
    // A shared target dir (the build machine) leaves csr-engine/target absent; make it first.
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&base).unwrap();
    let d = tempfile::tempdir_in(base).unwrap();
    let home = d.path().to_string_lossy().into_owned();
    copy_tree(&fixture().join("home"), d.path(), &home);
    copy_tree(&rich.join("home"), d.path(), &home);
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
        &fs::read_to_string(rich.join("home.sql")).unwrap(),
        &home,
    ))
    .unwrap();
    let pins: Value =
        serde_json::from_str(&fs::read_to_string(rich.join("mtimes.json")).unwrap()).unwrap();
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
fn args(cols: usize, rows: usize) -> PaneArgs {
    use clap::Parser;
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    TestArgs::parse_from([
        "test",
        "--repo",
        repo().to_str().unwrap(),
        "--frame",
        "--page",
        "main",
        "--cols",
        &cols.to_string(),
        "--rows",
        &rows.to_string(),
        "--sid",
        "sess-now",
    ])
    .pane
}
fn pane_in(paths: &Paths) -> Pane {
    let mut pane = Pane::new(paths.clone(), &args(76, 67));
    pane.pixels = true;
    pane.enable_cards();
    pane
}

#[test]
fn the_same_inputs_raster_and_encode_once() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    let first = pane.frame(76, 67, NOW);
    assert_eq!(pane.placed.len(), 1, "the main frame is a picture");
    assert_eq!((pane.rasters, pane.encodes, pane.reused), (1, 1, 0));
    let (png, acts) = (pane.placed[0].png.clone(), pane.acts.clone());
    // Seconds go by with nothing the picture shows changing: nothing is drawn again.
    let until = pane.next_change.unwrap_or(NOW + 30.);
    let mut at = NOW + 1.;
    let mut frames = 0;
    while at < until.min(NOW + 30.) {
        let again = pane.frame(76, 67, at);
        assert_eq!(again, first);
        assert!(std::sync::Arc::ptr_eq(&png, &pane.placed[0].png));
        assert_eq!(pane.acts, acts, "cached hit rows match cached pixels");
        at += 1.;
        frames += 1;
    }
    assert!(frames > 0);
    assert_eq!((pane.rasters, pane.encodes), (1, 1));
    assert_eq!(pane.reused, frames);
}

#[test]
fn a_change_the_picture_shows_draws_it_again() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    for key in ["b", "i", "l", "t"] {
        let before = pane.rasters;
        pane.key(key);
        pane.frame(76, 67, NOW);
        assert_eq!(pane.rasters, before + 1, "key {key} changes the picture");
    }
    // A different size, too.
    let before = pane.rasters;
    pane.frame(60, 50, NOW);
    assert_eq!(pane.rasters, before + 1);
    // And an ignored key changes nothing.
    let before = pane.rasters;
    pane.key("w");
    pane.frame(60, 50, NOW);
    assert_eq!(pane.rasters, before);
}

/// The key must miss no change: across hours, a pane that reuses its picture shows the PNG a
/// pane with no memory draws at that moment.
#[test]
fn a_reused_picture_is_the_picture_a_fresh_pane_draws() {
    let (_home, paths) = rich_home();
    let mut kept = pane_in(&paths);
    let mut at = NOW;
    let mut reused = 0;
    for step in 0..40 {
        kept.frame(76, 67, at);
        if kept.reused > reused {
            reused = kept.reused;
            let mut fresh = pane_in(&paths);
            fresh.frame(76, 67, at);
            assert_eq!(
                kept.placed[0].png,
                fresh.placed[0].png,
                "step {step} at +{}s reused a stale picture",
                at - NOW
            );
        }
        at += [7., 53., 240., 700.][step % 4];
    }
    assert!(reused > 0);
}

/// Frames from `NOW` on in one-second steps until `due` says so or `limit` seconds have gone.
fn idle_until_due(pane: &mut Pane, limit: f64) -> f64 {
    let mut at = NOW + 1.;
    while at < NOW + limit && !pane.due(at) {
        at += 1.;
    }
    at
}

#[test]
fn a_quiet_pane_is_not_due_and_reads_nothing_until_a_deadline() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    let (queries, rasters, encodes) = (pane.queries(), pane.rasters, pane.encodes);
    let due = idle_until_due(&mut pane, 25.);
    // Quiet files, one connection, nothing in flight: not due until the picture's own deadline
    // (the fixture's next change is a minute edge or later) or the floor.
    let named = pane.next_change.map_or(f64::MAX, |t| t - NOW);
    assert!(
        (due - NOW - named.min(30.)).abs() <= 1.01 || due - NOW >= 25.,
        "due at +{}, deadline +{named}",
        due - NOW
    );
    assert_eq!(pane.queries(), queries, "the probe is not a query");
    assert_eq!((pane.rasters, pane.encodes), (rasters, encodes));
}

#[test]
fn a_change_to_what_the_frame_reads_makes_the_pane_due() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    let transcript = paths.projects.join("fixture/sess-now.jsonl");
    let keep_agents = paths.keep.join("agents");
    let step = |pane: &mut Pane, at: f64, what: &str| {
        assert!(pane.due(at), "{what} is news");
        pane.frame(76, 67, at);
        assert!(!pane.due(at + 1.5), "{what} read once is quiet again");
    };
    let mut at = NOW + 2.;
    let original = fs::read(&transcript).unwrap();
    let mut longer = original.clone();
    longer.extend_from_slice(b"\n");
    fs::write(&transcript, &longer).unwrap();
    step(&mut pane, at, "an append");
    at += 3.;
    fs::write(&transcript, &original[..original.len() - 1]).unwrap();
    step(&mut pane, at, "a truncate");
    at += 3.;
    let aside = paths.projects.join("fixture/aside");
    fs::write(&aside, &original).unwrap();
    fs::rename(&aside, &transcript).unwrap();
    step(&mut pane, at, "an atomic replace");
    at += 3.;
    fs::remove_file(&transcript).unwrap();
    step(&mut pane, at, "a delete");
    at += 3.;
    fs::write(&transcript, &original).unwrap();
    step(&mut pane, at, "a recreate");
    at += 3.;
    // Another session's file, and the files every session shares, wake no other pane: they show
    // at the floor.
    fs::create_dir_all(&keep_agents).unwrap();
    fs::write(keep_agents.join("someone-else.json"), "{}").unwrap();
    fs::write(paths.keep.join("dreams.jsonl"), "{}\n").unwrap();
    fs::write(paths.keep.join("spend.json"), "{}").unwrap();
    assert!(
        !pane.due(at + 1.5),
        "another session's files and the shared ones are not news"
    );
    at += 3.;
    fs::write(keep_agents.join("sess-now.json"), "{}").unwrap();
    step(&mut pane, at, "the session's own file in a kept folder");
}

#[test]
fn a_codex_rollout_written_to_is_news_within_the_scans_own_two_seconds() {
    let (_home, paths) = rich_home();
    let folder = paths.home.join(".codex/sessions/2026/10/18");
    fs::create_dir_all(&folder).unwrap();
    let rollout = folder.join("rollout-a.jsonl");
    let line = |used: u32| {
        format!(
            "{}\n",
            serde_json::json!({"type":"event_msg","timestamp":NOW - 5.,"payload":{
                "type":"token_count","info":{"total_token_usage":{"total_tokens":9}},
                "rate_limits":{"limit_id":"codex","secondary":{
                    "window_minutes":10080,"used_percent":used,"resets_at":NOW + 86400.}}}})
        )
    };
    fs::write(&rollout, line(10)).unwrap();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    assert!(!pane.due(NOW + 0.2), "a quiet rollout is not news");
    // Appended to: nothing else the pane watches moves, and the pane is due within the two
    // seconds a Codex scan has always waited.
    let mut longer = fs::read_to_string(&rollout).unwrap();
    longer.push_str(&line(20));
    fs::write(&rollout, longer).unwrap();
    assert!(pane.due(NOW + 2.1), "an append to a rollout is news");
    pane.frame(76, 67, NOW + 2.1);
    assert!(!pane.due(NOW + 3.2), "read once is quiet again");
    // And again, the next two seconds on.
    let mut longer = fs::read_to_string(&rollout).unwrap();
    longer.push_str(&line(30));
    fs::write(&rollout, longer).unwrap();
    assert!(pane.due(NOW + 4.3), "and the next append");
}

#[test]
fn the_pane_heartbeat_is_not_news() {
    let (_home, paths) = rich_home();
    fs::create_dir_all(paths.keep.join("panes")).unwrap();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    for beat in 0..4 {
        fs::write(paths.keep.join("panes/sess-now.json"), format!("{beat}")).unwrap();
        assert!(!pane.due(NOW + 2. + beat as f64 * 2.));
    }
}

#[test]
fn a_commit_that_only_reaches_the_wal_wakes_no_frame_before_the_floor() {
    let (_home, paths) = rich_home();
    let writer = rusqlite::Connection::open(&paths.db).unwrap();
    let mode: String = writer
        .query_row("pragma journal_mode=wal", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    writer.execute_batch("pragma wal_autocheckpoint=0").unwrap();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    let main = fs::metadata(&paths.db).unwrap();
    assert!(!pane.due(NOW + 6.));
    writer
        .execute_batch("create table if not exists wal_only(x); insert into wal_only values (1);")
        .unwrap();
    let after = fs::metadata(&paths.db).unwrap();
    assert_eq!(
        (main.len(), main.modified().unwrap()),
        (after.len(), after.modified().unwrap()),
        "the main file did not move"
    );
    // The database commits all day for other sessions: it opens no frame before the floor.
    assert!(
        !pane.due(NOW + 8.),
        "a commit of another connection is quiet"
    );
    assert!(!pane.due(NOW + 20.));
    assert!(pane.due(NOW + 31.), "and it shows at the floor");
}

/// The session's kept database rows have a limit (`KEEP_ROWS_FOR`, 30 s): the pane draws again
/// when they expire, not at the floor after whatever frame came last.
#[test]
fn kept_rows_that_outlive_a_commit_name_their_expiry() {
    use csr_engine::companion::{
        db::Db,
        session::{Session, KEEP_ROWS_FOR},
    };
    let (_home, paths) = rich_home();
    let db = Db::open(&paths).unwrap();
    let mut session = Session::new("sess-now").keeping_rows(true);
    session.load(&paths, Some(&db));
    assert!(session.rows_expire_in().is_none(), "rows just read");
    session.load(&paths, Some(&db));
    assert!(
        session.rows_expire_in().is_none(),
        "the database did not move"
    );
    let writer = rusqlite::Connection::open(&paths.db).unwrap();
    writer
        .execute_batch("create table if not exists others(x); insert into others values (1);")
        .unwrap();
    let queries = db.queries();
    session.load(&paths, Some(&db));
    assert_eq!(db.queries(), queries, "the rows were kept, not read again");
    let left = session.rows_expire_in().expect("kept past a commit");
    assert!(
        left <= KEEP_ROWS_FOR && left > KEEP_ROWS_FOR / 2,
        "{left:?}"
    );
}

#[test]
fn work_in_flight_keeps_the_pane_due_until_it_lands() {
    let (_home, paths) = rich_home();
    let mut args = args(76, 67);
    args.frame = false;
    let mut pane = Pane::new(paths.clone(), &args);
    pane.pixels = true;
    pane.enable_cards();
    let release = pane.hold_carry();
    pane.frame(76, 67, NOW);
    for beat in 1..4 {
        assert!(
            pane.due(NOW + beat as f64 * 1.1),
            "the carry is still working"
        );
    }
    drop(release);
    let mut at = NOW + 5.;
    let landed = loop {
        pane.frame(76, 67, at);
        if !pane.due(at + 1.5) || at > NOW + 30. {
            break at;
        }
        at += 1.5;
    };
    assert!(landed <= NOW + 30., "the carry landed and the pane settled");
}

#[test]
fn a_deadline_makes_the_pane_due_and_the_floor_bounds_every_wait() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    assert!(pane.due(NOW + 31.), "nothing goes unread for half a minute");
    // A frame a quarter minute before the fixture's next label edge: its clocks name that edge,
    // which is nearer than the floor.
    let mut pane = pane_in(&paths);
    let drawn = NOW + 75.;
    pane.frame(76, 67, drawn);
    pane.frame(76, 67, drawn + 1.);
    let edge = pane
        .next_change
        .expect("a frame that shows clocks names when it changes next");
    assert!(
        edge > drawn + 6. && edge < drawn + 25.,
        "an edge nearer than the floor, got +{}",
        edge - drawn
    );
    assert!(!pane.due(edge - 5.), "quiet before its deadline");
    assert!(!pane.due(edge - 3.), "and still");
    assert!(pane.due(edge), "due at the deadline");
    assert!(pane.due(edge + 0.2), "and after it");
}

/// The week reads sources no file watch covers (the narrative's query, the transcripts the spend
/// adds up). Drawing every second read them every minute; skipping frames must not stretch that
/// to a minute and the floor on top of it.
#[test]
fn the_week_s_own_sources_are_read_again_a_minute_after_they_were_not_a_floor_later() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    // Another reason to draw comes just before the minute: it does not read the week again.
    pane.frame(76, 67, NOW + 59.5);
    assert!(
        pane.due(NOW + 60.1),
        "the week's minute is up; the floor would say +89"
    );
    pane.frame(76, 67, NOW + 60.1);
    assert!(!pane.due(NOW + 62.), "and read, it is quiet again");
}

#[test]
fn a_page_that_is_not_the_main_one_is_drawn_every_second_as_before() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.key("s");
    assert_eq!(pane.view, "summary");
    pane.frame(76, 67, NOW);
    assert!(pane.due(NOW + 1.1));
}

#[test]
fn an_ignored_key_changes_nothing_the_page_shows() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    let mark = pane.ui_mark();
    for key in ["?", "x", "9", "y"] {
        pane.key(key);
    }
    assert_eq!(pane.ui_mark(), mark);
    pane.key("w");
    assert_ne!(
        pane.ui_mark(),
        mark,
        "the Bridge toggle shows feedback on Home"
    );
    let mark = pane.ui_mark();
    pane.key("b");
    assert_ne!(pane.ui_mark(), mark);
}

/// The story lookup scans `reflections` with a leading wildcard. Asked again with the same
/// parameters it is not run again while the database stands still; after a commit it is run
/// once, and then it sees what the commit wrote.
#[test]
fn a_story_lookup_is_remembered_until_the_database_moves() {
    use csr_engine::companion::db::Db;
    use serde_json::json;
    let (_home, paths) = rich_home();
    let db = Db::open(&paths).unwrap();
    let sql = "select content from reflections where tags like ? and tags like '%session_story%'";
    let params = [json!("%conv_sess-now%")];
    let first = db.remembered_query(sql, &params);
    assert_eq!(first.len(), 1);
    let after_first = db.queries();
    for _ in 0..5 {
        assert_eq!(db.remembered_query(sql, &params), first);
    }
    assert_eq!(db.queries(), after_first, "five repeats ran nothing");
    // Another parameter is another lookup.
    db.remembered_query(sql, &[json!("%conv_nobody%")]);
    assert_eq!(db.queries(), after_first + 1);

    let writer = rusqlite::Connection::open(&paths.db).unwrap();
    writer
        .execute(
            "insert into reflections values ('later', 'A newer story.', \
             '[\"session_story\", \"conv_sess-now\"]', '2026-10-19T10:00:00Z')",
            [],
        )
        .unwrap();
    let later = db.remembered_query(sql, &params);
    assert_eq!(
        db.queries(),
        after_first + 2,
        "asked again after the commit"
    );
    assert_eq!(later.len(), 2, "and it sees the commit");
    db.remembered_query(sql, &params);
    assert_eq!(db.queries(), after_first + 2, "and not again");

    // An answer that may be a little old stands past a commit, in a pane that keeps its reads
    // and nowhere else.
    let hold = Duration::from_secs(60);
    let asked = |db: &Db| {
        let before = db.queries();
        // A write that changes nothing would not be a commit.
        writer
            .execute("update reflections set timestamp=timestamp||' '", [])
            .unwrap();
        assert_eq!(db.remembered_for(hold, sql, &params), later);
        db.queries() - before
    };
    assert_eq!(asked(&db), 1);
    csr_engine::companion::bridge_view::keep_room_reads(true);
    assert_eq!(asked(&db), 0);
    csr_engine::companion::bridge_view::keep_room_reads(false);
    assert_eq!(asked(&db), 1);
}

/// The account's plan figures go away (an API key replaces the subscription): the transcripts'
/// listing, which only a plan's week keeps, must not stay due in the past.
#[test]
fn a_pane_that_goes_from_plan_to_api_mode_is_quiet_again() {
    let (_home, paths) = rich_home();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    assert!(
        pane.due(NOW + 60.1),
        "in plan mode the listing is read again a minute on"
    );
    // The switch: no usage file carries a plan window any longer.
    fs::remove_dir_all(paths.keep.join("usage")).unwrap();
    pane.frame(76, 67, NOW + 70.);
    // Far from the next minute edge (+120) and from the floor, nothing is due; before the fix the
    // listing's old deadline (+60) stayed in the past and every check asked for a frame.
    for at in [71., 75., 80., 90.] {
        assert!(
            !pane.due(NOW + at),
            "API mode drew at +{at}: a stale deadline"
        );
    }
}

/// Codex goes away after it was scanned: the files' fingerprint is zero, and the frame must hold
/// zero too, or the gate rebuilds a frame at every check.
#[test]
fn removing_codex_after_its_first_scan_leaves_the_pane_quiet() {
    let (_home, paths) = rich_home();
    let folder = paths.home.join(".codex/sessions/2026/10/18");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("rollout-a.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({"type":"event_msg","timestamp":NOW - 5.,"payload":{
                "type":"token_count","info":{"total_token_usage":{"total_tokens":9}},
                "rate_limits":{"limit_id":"codex","secondary":{
                    "window_minutes":10080,"used_percent":10,"resets_at":NOW + 86400.}}}})
        ),
    )
    .unwrap();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    fs::rename(paths.home.join(".codex"), paths.home.join(".codex-gone")).unwrap();
    assert!(pane.due(NOW + 3.), "the folder going is news");
    pane.frame(76, 67, NOW + 3.);
    for at in [4., 5., 6., 8., 12.] {
        assert!(
            !pane.due(NOW + at),
            "a pane with no Codex drew again at +{at}"
        );
    }
}

/// The database commits every few seconds all day, mostly other sessions' imports, and the gate
/// draws a frame for each. A running pane's frame then parses no log again while the logs stay
/// as they were, and runs none of the session's own queries again while its transcript is quiet
/// (for `KEEP_ROWS_FOR`). A one-shot pane reads the rows every frame, as before.
#[test]
fn a_running_pane_reads_its_logs_and_rows_again_only_when_they_move() {
    use csr_engine::companion::memo;
    let (_home, paths) = rich_home();
    let mut watch = args(76, 67);
    watch.frame = false;
    let mut kept = Pane::new(paths.clone(), &watch);
    kept.pixels = true;
    kept.enable_cards();
    let mut plain = pane_in(&paths);
    kept.frame(76, 67, NOW);
    plain.frame(76, 67, NOW);
    let writer = rusqlite::Connection::open(&paths.db).unwrap();
    writer
        .execute_batch("create table if not exists others(x); insert into others values (1);")
        .unwrap();
    let (k0, p0, parses) = (kept.queries(), plain.queries(), memo::parses());
    kept.frame(76, 67, NOW + 6.);
    plain.frame(76, 67, NOW + 6.);
    let (k, p) = (kept.queries() - k0, plain.queries() - p0);
    assert_eq!(memo::parses(), parses, "no log moved: none is parsed again");
    // Session::load's ten statements and the recall lookup.
    assert!(
        k + 11 <= p,
        "another connection's commit ran the session's queries again: {k} vs {p}"
    );
    // The session's transcript moves: its rows are read again.
    let transcript = paths.projects.join("fixture/sess-now.jsonl");
    let mut text = fs::read_to_string(&transcript).unwrap();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("{\"type\":\"system\"}\n");
    fs::write(&transcript, text).unwrap();
    let k1 = kept.queries();
    kept.frame(76, 67, NOW + 12.);
    assert!(
        kept.queries() - k1 >= k + 11,
        "a new transcript line reads the session's rows again"
    );
    // A dreamer log line: the week and the compactions are parsed again, once.
    let dreams = paths.keep.join("dreams.jsonl");
    let mut log = fs::read_to_string(&dreams).unwrap_or_default();
    log.push_str("{\"kind\":\"look\",\"at\":1}\n");
    fs::write(&dreams, log).unwrap();
    let parses = memo::parses();
    kept.frame(76, 67, NOW + 18.);
    let once = memo::parses();
    assert!(once > parses, "the log moved: it is parsed again");
    plain.frame(76, 67, NOW + 18.);
    assert_eq!(memo::parses(), once, "and both panes take that one parse");
}

/// The Codex week's figure goes at its reset like the Claude quotas' do: a quiet pane draws the
/// moment it passes, not up to the floor later.
#[test]
fn a_quiet_pane_draws_when_the_codex_week_passes_its_reset() {
    let (_home, paths) = rich_home();
    let folder = paths.home.join(".codex/sessions/2026/10/18");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("rollout-a.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({"type":"event_msg","timestamp":NOW - 5.,"payload":{
                "type":"token_count","info":{"total_token_usage":{"total_tokens":9}},
                "rate_limits":{"limit_id":"codex","secondary":{
                    "window_minutes":10080,"used_percent":40,"resets_at":NOW + 15.}}}})
        ),
    )
    .unwrap();
    let mut pane = pane_in(&paths);
    pane.frame(76, 67, NOW);
    // The floor's thirty seconds end after the reset, not before it.
    assert!(!pane.due(NOW + 14.), "nothing is due before the reset");
    assert!(
        pane.due(NOW + 15.5),
        "the Codex week passed its reset and the pane still shows its figure"
    );
}

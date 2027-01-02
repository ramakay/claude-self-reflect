//! The pane's idle cost: a frame whose inputs did not change builds, rasters and encodes nothing.
use csr_engine::companion::paths::Paths;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Once,
    time::{Duration, SystemTime},
};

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

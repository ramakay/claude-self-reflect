//! Changes and phone navigation through the single surface, plus the retained Shift Map command
//! and feedback backends. State goldens are generated through the current Rust Pane::frame.
#[path = "support/exec_script.rs"]
mod exec_script;
use csr_engine::companion::{db::Db, paths::Paths};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// CSR_ENGINE_BIN is process-wide: the tests that set it take turns.
static ENGINE: Mutex<()> = Mutex::new(());

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/companion")
}
fn golden(name: &str) -> String {
    fs::read_to_string(fixture().join("mapzoom").join(name)).unwrap()
}
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn home() -> (tempfile::TempDir, Paths) {
    let d = tempfile::tempdir().unwrap();
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let e = entry.unwrap();
            if e.file_type().unwrap().is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                let bytes = fs::read(e.path()).unwrap();
                match std::str::from_utf8(&bytes) {
                    Ok(text) => fs::write(
                        to.join(e.file_name()),
                        text.replace("<REPO>", &repo().to_string_lossy()),
                    )
                    .unwrap(),
                    Err(_) => fs::write(to.join(e.file_name()), &bytes).unwrap(),
                }
            }
        }
    }
    copy(&fixture().join("home"), d.path());
    // The mapzoom goldens were drawn with no agents and no Codex runs; In flight is checked in the rich world.
    let _ = fs::remove_dir_all(d.path().join(".codex"));
    let _ = fs::remove_dir_all(d.path().join(".claude-self-reflect/csr-companion/agents"));
    let paths = Paths::new(d.path().into());
    // The goldens were drawn with no compaction of CSR's, so no "this session:" row under the masthead.
    let dreams = paths.keep.join("dreams.jsonl");
    let kept: String = fs::read_to_string(&dreams)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.contains("\"kind\": \"compact\""))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&dreams, kept).unwrap();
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
    (d, paths)
}

/// Put `raw` in the DB as `sid`'s Shift Map (or take that map out with None).
fn put_map(paths: &Paths, sid: &str, raw: Option<&Value>) {
    let con = rusqlite::Connection::open(&paths.db).unwrap();
    let key = format!("story_map:{sid}");
    con.execute("delete from meta where key=?1", [&key])
        .unwrap();
    if let Some(raw) = raw {
        con.execute("insert into meta values(?1,?2)", [&key, &raw.to_string()])
            .unwrap();
    }
}
fn frame_maps() -> Value {
    serde_json::from_str(&golden("frame-maps.json")).unwrap()
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    exec_script::write_executable(&path, format!("#!/bin/sh\n{body}\n"));
    path
}

#[test]
fn clicking_refresh_hands_this_transcript_to_the_engine_detached_and_once() {
    let (_home, paths) = home();
    put_map(&paths, "sess-now", Some(&frame_maps()["old"]));
    let tools = tempfile::tempdir().unwrap();
    let record = script(
        tools.path(),
        "engine",
        "{ printf '%s\\n' \"$@\"; echo \"hooks=$CSR_DISABLE_RECURSIVE_HOOKS\"; } \
         >> \"$(dirname \"$0\")/argv\"; sleep 0.3",
    );
    let _turn = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    let db = Db::open(&paths).unwrap();
    let mut map = csr_engine::companion::shiftmap::MapState::default();
    map.load(&db, &paths, "sess-now");
    let transcript = paths.projects.join("fixture/sess-now.jsonl");
    map.start_refresh(
        Some(record.clone()),
        transcript.to_str(),
        repo().to_str().unwrap(),
    );
    map.start_refresh(Some(record), transcript.to_str(), repo().to_str().unwrap());
    let argv = tools.path().join("argv");
    for _ in 0..100 {
        if argv.exists() && fs::read_to_string(&argv).unwrap().contains("hooks=") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let said: Vec<String> = fs::read_to_string(&argv)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(said.len(), 7, "one run only: {said:?}");
    assert_eq!(&said[..2], ["generate-story", "--transcript"]);
    assert_eq!(
        said[2],
        paths
            .projects
            .join("fixture/sess-now.jsonl")
            .to_string_lossy()
    );
    assert_eq!(said[3], "--cwd");
    assert!(!said[4].is_empty());
    assert_eq!(&said[5..], ["--rewrite", "hooks=1"]);
}

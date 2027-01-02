use crate::{engine::Engine, import::codex_rollout};
use serde_json::{json, Value};
use std::{
    fs::{self, File, FileTimes},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

fn row(role: &str, text: &str) -> Value {
    json!({"type":"response_item","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"message","role":role,"content":[{"type":if role=="user" {"input_text"} else {"output_text"},"text":text}]}})
}

fn header(id: &str) -> Value {
    json!({"type":"session_meta","payload":{"id":id,"cwd":"/synthetic-repo"}})
}

fn rows(values: &[Value]) -> String {
    let mut out = String::new();
    for row in values {
        out.push_str(&row.to_string());
        out.push('\n');
    }
    out
}

// Opening a closed agy session made side files, and those woke the watcher. For the sessions
// it skips (the panel reader's own) that never ended: 2,709 opens a minute for 214 files.
#[test]
fn a_closed_agy_session_is_read_once_and_nothing_is_left_beside_it() {
    let _enabled = crate::bridge::scope::KillSwitchForTest::set(false);
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home #1? %20");
    let vendor = home.join(".gemini/antigravity-cli/conversations");
    let data = tmp.path().join("data");
    let own = data.join("csr-companion/neon/work");
    fs::create_dir_all(&vendor).unwrap();
    fs::create_dir_all(&own).unwrap();
    let engine = Engine::new(&data.join("csr-engine.db"), &home.join("projects")).unwrap();
    for (name, workspace) in [("own", own.as_path()), ("theirs", tmp.path())] {
        let path = vendor.join(format!("{name}.db"));
        drop(super::super::tests::fixture(
            &path,
            workspace,
            "Read me once.",
        ));
        assert!(!path.with_extension("db-wal").exists());
    }
    let made = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = made.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        seen.lock().unwrap().extend(event.unwrap().paths);
    })
    .unwrap();
    notify::Watcher::watch(&mut watcher, &vendor, notify::RecursiveMode::NonRecursive).unwrap();
    // macOS also reports what was made just before the watch began: the side files of the
    // fixture. Events come in order, so all of those are in once this file is seen.
    let wait_for = |found: &dyn Fn(&PathBuf) -> bool| {
        (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            made.lock().unwrap().iter().any(found)
        })
    };
    fs::write(vendor.join("begin.mark"), "x").unwrap();
    assert!(wait_for(&|p| p.ends_with("begin.mark")));
    made.lock().unwrap().clear();
    super::agy::POLICY_IO.with(|c| c.set((0, 0)));
    for _ in 0..3 {
        super::sweep(&engine, &home).unwrap();
        // The loop guard reads a live session once a second.
        let mut steps = 0;
        super::agy::loop_steps(&vendor.join("theirs.db"), None, |_, _| steps += 1).unwrap();
        assert_eq!(steps, 1);
    }
    assert_eq!(super::agy::POLICY_IO.with(|c| c.get()).1, 2);
    std::thread::sleep(Duration::from_millis(500));
    let side = |p: &PathBuf| p.to_string_lossy().contains(".db-");
    assert_eq!(made.lock().unwrap().iter().find(|p| side(p)), None);
    // The control: a plain read-only open does make them, and this watcher does see it.
    let plain = rusqlite::Connection::open_with_flags(
        vendor.join("theirs.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    plain
        .query_row("SELECT count(*) FROM steps", [], |r| r.get::<_, i64>(0))
        .unwrap();
    assert!(wait_for(&side));
}

#[test]
fn setup_skips_archives_and_the_daemon_imports_new_and_changed_content() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let root = data.join("rollouts");
    fs::create_dir(&root).unwrap();
    let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
    let plain = root.join("rollout-test-plain-session.jsonl");
    let archive = root.join("rollout-test-archive-session.jsonl.zst");
    fs::write(
        &plain,
        rows(&[
            header("plain-session"),
            row("user", "Import the plain session."),
        ]),
    )
    .unwrap();
    let write_archive = |prompt| {
        let raw = rows(&[header("archive-session"), row("user", prompt)]);
        fs::write(
            &archive,
            zstd::stream::encode_all(raw.as_bytes(), 3).unwrap(),
        )
        .unwrap();
    };
    write_archive("Import the new archived session.");
    let inline =
        codex_rollout::import_changed_plain_rollouts_printing_progress(&engine, &root).unwrap();
    assert_eq!((inline.files_discovered, inline.files_imported), (1, 1));
    assert!(engine
        .storage()
        .get_import_state_mtime(&archive.to_string_lossy())
        .unwrap()
        .is_none());
    let background = || codex_rollout::import_changed_rollouts(&engine, &root).unwrap();
    assert_eq!(background().files_imported, 1);
    assert_eq!(background().files_discovered, 0);
    write_archive("Import the changed archived session.");
    File::open(&archive)
        .unwrap()
        .set_times(FileTimes::new().set_modified(SystemTime::now() + Duration::from_secs(1)))
        .unwrap();
    assert_eq!(background().files_imported, 1);
    let ids = engine
        .storage()
        .get_chunk_ids_for_conversation("codex:archive-session")
        .unwrap();
    let chunks = engine.storage().get_chunks_by_ids(&ids).unwrap();
    assert!(chunks[0].content.contains("changed archived session"));
    engine
        .storage()
        .invalidate_import_state_mtime(&archive.to_string_lossy())
        .unwrap();
    assert_eq!(background().files_imported, 1);
}

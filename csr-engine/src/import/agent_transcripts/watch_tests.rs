use super::{run_capture, Capture, Queue, MAX_WAIT, QUIET};
use crate::{
    engine::Engine,
    import::{agent_transcripts::codex_rows, codex_rollout},
    mirror,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, atomic::Ordering, Arc},
    time::{Duration, Instant, SystemTime},
};

const CODEX_REL: &str = "agent-codex/tail-fixture.jsonl.zst";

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

fn append(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn text(path: &Path) -> String {
    let mut out = String::new();
    mirror::open_transcript(path)
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    out
}

#[test]
fn debounce_is_per_file_with_a_bounded_deadline() {
    let mut queue = Queue::default();
    let start = Instant::now();
    let first = PathBuf::from("first");
    let second = PathBuf::from("second");
    queue.add(first.clone(), start, true);
    queue.add(second.clone(), start, true);
    for ms in [500, 1000] {
        queue.add(first.clone(), start + Duration::from_millis(ms), true);
    }
    assert_eq!(queue.take(start + QUIET), Some(second));
    for ms in (1500..5500).step_by(500) {
        queue.add(first.clone(), start + Duration::from_millis(ms), true);
    }
    queue.add(first.clone(), start + Duration::from_secs(4), false);
    assert_eq!(
        queue.take(start + MAX_WAIT - Duration::from_millis(1)),
        None
    );
    assert_eq!(queue.take(start + MAX_WAIT), Some(first));
    assert!(queue.take(start + MAX_WAIT + QUIET).is_none());
}

#[test]
fn codex_tail_matches_full_capture_after_partial_rows_restart_and_rotation() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
    let path = data.join("rollout-test-tail-fixture.jsonl");
    let target = mirror::transcripts_dir(data).join(CODEX_REL);
    let mut capture = Capture::default();
    let first = row("user", "Keep this original synthetic prompt.");
    fs::write(&path, rows(&[header("tail-fixture"), first.clone()])).unwrap();
    assert!(capture.process(&engine, &path).unwrap());
    let original = fs::read(&target).unwrap();
    // The response item can duplicate an event from the last poll. The
    // deduper must keep its previous key across the boundary.
    append(&path, rows(&[first]).as_bytes());
    let answer = rows(&[row("assistant", "This row arrived in two writes.")]);
    let cut = answer.len() / 2;
    append(&path, &answer.as_bytes()[..cut]);
    assert!(capture.process(&engine, &path).unwrap());
    assert_eq!(fs::read(&target).unwrap(), original);
    append(&path, &answer.as_bytes()[cut..]);
    assert!(capture.process(&engine, &path).unwrap());
    assert!(fs::read(&target).unwrap().starts_with(&original));
    let mut full = Vec::new();
    codex_rows(&path, &mut |row| {
        full.push(row);
        Ok(())
    })
    .unwrap();
    assert_eq!(text(&target), rows(&full));

    let call = json!({"type":"response_item","payload":{"type":"function_call",
        "call_id":"synthetic-csr-call","name":"csr_reflect_on_past","arguments":"{}"}});
    append(&path, rows(&[call]).as_bytes());
    assert!(capture.process(&engine, &path).unwrap());
    let output = json!({"type":"response_item","payload":{"type":"function_call_output",
        "call_id":"synthetic-csr-call","output":"Synthetic internal result"}});
    let prompt = row(
        "user",
        "Keep this <private>synthetic private span</private> prompt.",
    );
    append(&path, rows(&[output, prompt]).as_bytes());
    assert!(capture.process(&engine, &path).unwrap());
    let scrubbed = text(&target);
    assert!(scrubbed.contains("Keep this"));
    assert!(!scrubbed.contains("Synthetic internal result"));
    assert!(!scrubbed.contains("synthetic private span"));

    // A replacement mirror defeats the saved frame identity. The next append
    // must recover the full source instead of extending the stale bytes.
    fs::remove_file(&target).unwrap();
    fs::write(&target, b"stale mirror").unwrap();
    append(
        &path,
        rows(&[row("assistant", "Recover this append.")]).as_bytes(),
    );
    assert!(capture.process(&engine, &path).unwrap());
    let restored = text(&target);
    assert!(restored.starts_with(&scrubbed));
    assert!(restored.contains("Recover this append."));

    capture = Capture::default();
    append(
        &path,
        rows(&[row("user", "Append after restart exactly once.")]).as_bytes(),
    );
    assert!(capture.process(&engine, &path).unwrap());
    assert_eq!(text(&target).matches("Append after restart").count(), 1);

    let before = fs::metadata(&path).unwrap();
    let mut replacement = rows(&[
        header("tail-fixture"),
        row("user", "A rotated source with a new prompt."),
    ]);
    // Same length and mtime as the old file. The inode is the signal.
    let padding = before.len() as usize - replacement.len();
    replacement.push_str(&" ".repeat(padding));
    let rotated = data.join("rotate.tmp");
    fs::write(&rotated, replacement).unwrap();
    File::open(&rotated)
        .unwrap()
        .set_times(FileTimes::new().set_modified(before.modified().unwrap()))
        .unwrap();
    fs::rename(rotated, &path).unwrap();
    assert!(capture.process(&engine, &path).unwrap());
    assert!(text(&target).contains("A rotated source"));
    assert!(!text(&target).contains("Append after restart"));

    fs::write(
        &path,
        rows(&[
            header("tail-fixture"),
            row("user", "A truncated source now."),
        ]),
    )
    .unwrap();
    assert!(capture.process(&engine, &path).unwrap());
    assert!(text(&target).contains("A truncated source"));
    assert!(!text(&target).contains("A rotated source"));
}

#[test]
fn periodic_sweep_recovers_when_notifications_are_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let home = data.join("home");
    let root = home.join(".codex/sessions");
    let engine =
        Arc::new(Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap());
    let source = root.join("rollout-test-tail-fixture.jsonl");
    let target = mirror::transcripts_dir(data).join(CODEX_REL);
    let shutdown = Arc::new(AtomicBool::new(false));
    let watcher = {
        let engine = engine.clone();
        let shutdown = shutdown.clone();
        let home = home.clone();
        std::thread::spawn(move || {
            run_capture(&engine, &home, &shutdown, false, Duration::from_millis(70))
        })
    };
    let eventually = |needle: &str| {
        let start = Instant::now();
        loop {
            if target.is_file() && text(&target).contains(needle) {
                return true;
            }
            if start.elapsed() > Duration::from_secs(5) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    fs::create_dir_all(&root).unwrap();
    fs::write(
        &source,
        rows(&[header("tail-fixture"), row("user", "Initial snapshot.")]),
    )
    .unwrap();
    let initial = eventually("Initial snapshot");
    append(
        &source,
        rows(&[row("assistant", "Recovered missed write.")]).as_bytes(),
    );
    let recovered = eventually("Recovered missed write");
    shutdown.store(true, Ordering::Relaxed);
    watcher.join().unwrap();
    assert!(initial && recovered);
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

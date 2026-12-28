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
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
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
fn quiet_sweep_reads_eligibility_once_for_four_thousand_databases() {
    let _enabled = crate::bridge::scope::KillSwitchForTest::set(false);
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let vendor = home.join(".gemini/antigravity-cli/conversations");
    let data = tmp.path().join("data");
    let keep = data.join("csr-companion");
    fs::create_dir_all(&vendor).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
    let bridge = rusqlite::Connection::open(keep.join("bridge.db")).unwrap();
    bridge
        .execute_batch("CREATE TABLE bridge_sessions(session TEXT, provider TEXT)")
        .unwrap();
    let engine = Engine::new(&data.join("csr-engine.db"), &home.join("projects")).unwrap();
    engine
        .storage()
        .with_transaction(|tx| {
            for n in 0..4000 {
                let path = vendor.join(format!("quiet-{n}.db"));
                File::create(&path)?;
                let (legacy, identity) = super::stamp(&path).unwrap();
                crate::storage::queries::set_meta(
                    tx,
                    &format!("agent_capture:{}", path.display()),
                    &format!("{legacy}:wire-text-v1:mirror{identity}"),
                )?;
            }
            Ok(())
        })
        .unwrap();
    super::agy::POLICY_IO.with(|c| c.set((0, 0)));
    assert_eq!(super::sweep(&engine, &home).unwrap(), 0);
    let (opens, reads) = super::agy::POLICY_IO.with(|c| c.get());
    println!("QUIET_SWEEP bridge_opens={opens} vendor_reads={reads}");
    assert!(opens <= 1, "bridge opens {opens}");
    assert_eq!(reads, 0);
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

// The builds with that loop left side files behind. The live watcher must come to rest on them.
#[test]
fn the_watcher_comes_to_rest_on_agy_sessions_that_already_have_side_files() {
    let _enabled = crate::bridge::scope::KillSwitchForTest::set(false);
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join("home");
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
        File::create(path.with_extension("db-wal")).unwrap();
    }
    let run = |seconds| {
        super::agy::POLICY_IO.with(|c| c.set((0, 0)));
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_secs(seconds));
                stop.store(true, Ordering::Relaxed);
            });
            run_capture(&engine, &home, &stop, true, Duration::from_secs(1));
        });
        super::agy::POLICY_IO.with(|c| c.get()).1
    };
    let first = run(6);
    assert!((2..=6).contains(&first), "reads while settling: {first}");
    assert_eq!(run(4), 0, "reads after settling; first run {first}");
}

fn full_text(path: &Path) -> String {
    let mut full = String::new();
    codex_rows(path, &mut |row| {
        crate::import::agent_transcripts::write_mirror_row(row, |bytes| {
            full.push_str(std::str::from_utf8(bytes).unwrap());
            Ok(())
        })
    })
    .unwrap();
    full
}

fn assert_snapshot(engine: &Engine, target: &Path, source: &Path) {
    let expected = full_text(source);
    let (mut reader, failure) = mirror::open_transcript_checked(target).unwrap();
    let mut actual = String::new();
    reader.read_to_string(&mut actual).unwrap();
    assert!(failure.lock().unwrap().is_none());
    assert_eq!(actual, expected);
    let row = engine
        .storage()
        .mirror_row(CODEX_REL.strip_suffix(".zst").unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        row.tail_hash,
        blake3::hash(expected.as_bytes()).to_hex().as_str()
    );
    assert_eq!(row.source_bytes, expected.len() as u64);
    assert_eq!(row.zst_bytes, fs::metadata(target).unwrap().len());
    assert_eq!(fs::metadata(target).unwrap().mode() & 0o777, 0o600);
}

fn written_bytes() -> u64 {
    #[cfg(target_os = "macos")]
    unsafe {
        let mut usage = std::mem::zeroed::<libc::rusage_info_v3>();
        assert_eq!(
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V3,
                (&mut usage as *mut libc::rusage_info_v3).cast()
            ),
            0
        );
        usage.ri_diskio_byteswritten
    }
    #[cfg(target_os = "linux")]
    {
        fs::read_to_string("/proc/self/io")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("write_bytes: "))
            .unwrap()
            .parse()
            .unwrap()
    }
}

/// Run alone: the OS counter covers every thread in the test process.
#[test]
#[ignore = "isolated process write-counter regression"]
fn large_codex_tail_writes_only_new_text() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
    let path = data.join("rollout-test-tail-fixture.jsonl");
    let target = mirror::transcripts_dir(data).join(CODEX_REL);
    let mut source = std::io::BufWriter::new(File::create(&path).unwrap());
    source
        .write_all(rows(&[header("tail-fixture")]).as_bytes())
        .unwrap();
    let mut seed = 4815162342u64;
    let mut payload = || {
        (0..32768)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                char::from(b'A' + (seed % 26) as u8)
            })
            .collect::<String>()
    };
    for _ in 0..3200 {
        source
            .write_all(rows(&[row("user", &payload())]).as_bytes())
            .unwrap();
    }
    source.flush().unwrap();
    drop(source);
    let mut capture = Capture::default();
    assert!(capture.process(&engine, &path).unwrap());
    let size = fs::metadata(&target).unwrap().len();
    assert!(size >= 50 * 1024 * 1024, "compressed size {size}");
    let mut expected = text(&target);
    let mut maximum = 0;
    for step in 0..20 {
        append(&path, rows(&[row("user", &payload()[..4096])]).as_bytes());
        let before = written_bytes();
        assert!(capture.process(&engine, &path).unwrap());
        let delta = written_bytes() - before;
        println!("MIRROR_IO step={step} compressed={size} written={delta}");
        maximum = maximum.max(delta);
        let actual = text(&target);
        assert!(actual.starts_with(&expected));
        expected = actual;
        let row = engine
            .storage()
            .mirror_row(CODEX_REL.strip_suffix(".zst").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            row.tail_hash,
            blake3::hash(expected.as_bytes()).to_hex().as_str()
        );
        assert_eq!(row.source_bytes, expected.len() as u64);
        assert_eq!(expected, full_text(&path));
    }
    assert!(maximum < 2 * 1024 * 1024, "maximum writes {maximum}");
}

#[test]
#[ignore = "child process for append crash regression"]
fn killed_mirror_writer() {
    let data = PathBuf::from(std::env::var_os("CSR_TEST_AGENT_APPEND_DIR").unwrap());
    let stage = std::env::var("CSR_TEST_AGENT_APPEND_STAGE").unwrap();
    let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
    let path = data.join("rollout-test-tail-fixture.jsonl");
    let mut capture = Capture::default();
    fs::write(
        &path,
        rows(&[header("tail-fixture"), row("user", "Before update.")]),
    )
    .unwrap();
    assert!(capture.process(&engine, &path).unwrap());
    append(&path, rows(&[row("assistant", "After update.")]).as_bytes());
    if stage == "renamed" {
        capture = Capture::default();
    }
    std::env::set_var("CSR_TEST_AGENT_APPEND_CRASH", stage);
    capture.process(&engine, &path).unwrap();
    panic!("did not reach requested crash point");
}

#[test]
fn next_watch_pass_repairs_killed_append_and_rename() {
    let test = format!(
        "{}::killed_mirror_writer",
        module_path!().split_once("::").unwrap().1
    );
    for stage in [
        "before-frame",
        "half-frame",
        "frame-written",
        "append-committed",
        "renamed",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", &test, "--test-threads=1"])
            .env("CSR_TEST_AGENT_APPEND_DIR", data)
            .env("CSR_TEST_AGENT_APPEND_STAGE", stage)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL), "{stage}");
        let path = data.join("rollout-test-tail-fixture.jsonl");
        let target = mirror::transcripts_dir(data).join(CODEX_REL);
        let visible = text(&target);
        assert!(visible.contains("Before update."));
        assert_eq!(
            visible.contains("After update."),
            matches!(stage, "append-committed" | "renamed")
        );
        let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
        assert!(Capture::default().process(&engine, &path).unwrap());
        assert_snapshot(&engine, &target, &path);
        assert!(!target.with_extension("zst.pending").exists());
        assert!(!fs::read_dir(data).unwrap().flatten().any(|entry| entry
            .file_name()
            .to_string_lossy()
            .starts_with(".agent-mirror-")));
    }
}

#[test]
fn old_snapshot_is_extended_and_an_open_reader_keeps_its_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
    let path = data.join("rollout-test-tail-fixture.jsonl");
    let target = mirror::transcripts_dir(data).join(CODEX_REL);
    fs::write(
        &path,
        rows(&[header("tail-fixture"), row("user", "Legacy snapshot.")]),
    )
    .unwrap();
    // The old single-frame writer has no rollback marker or in-memory cursor.
    crate::import::agent_transcripts::capture_codex(
        engine.storage(),
        data,
        engine.projects_dir(),
        &path,
    )
    .unwrap();
    let mut capture = Capture::default();
    append(&path, rows(&[row("assistant", "First update.")]).as_bytes());
    assert!(capture.process(&engine, &path).unwrap());
    assert_snapshot(&engine, &target, &path);
    let inode = fs::metadata(&target).unwrap().ino();
    let mut reader = mirror::open_transcript(&target).unwrap();
    let before = text(&target);
    append(&path, rows(&[row("user", "Second update.")]).as_bytes());
    assert!(capture.process(&engine, &path).unwrap());
    assert_eq!(fs::metadata(&target).unwrap().ino(), inode);
    let mut old = String::new();
    reader.read_to_string(&mut old).unwrap();
    assert_eq!(old, before);
    assert_snapshot(&engine, &target, &path);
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

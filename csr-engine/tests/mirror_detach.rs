//! A daemonless import must preserve a large skipped transcript.
#![cfg(unix)]

use csr_engine::{
    mirror::{self, Mirror, SyncOutcome},
    storage::Storage,
};
use fs2::FileExt;
use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};

fn wait_for_copy(mirror: &Mirror<'_>, source: &Path, bytes: u64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if mirror.committed_source_bytes(source) == Some(bytes) {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "large transcript was not copied: {:?}",
        mirror.committed_source_bytes(source)
    );
}

#[test]
fn large_daemonless_transcript_is_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let projects = tmp.path().join("projects");
    let project = projects.join("-tmp-proj");
    let home = tmp.path().join("home");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(home.join(".claude-self-reflect")).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("CSR_NO_AGY", "1");
    std::env::remove_var("CSR_NO_MIRROR");
    let log = tmp.path().join("workers.log");
    let wrapper = tmp.path().join("worker.sh");
    fs::write(&wrapper, "#!/bin/sh\nprintf 'start\\n' >> \"$CSR_MIRROR_TEST_LOG\"\nsleep 0.25\nexec \"$CSR_MIRROR_TEST_REAL\" \"$@\"\n").unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CSR_MIRROR_TEST_LOG", &log);
    std::env::set_var("CSR_MIRROR_TEST_REAL", env!("CARGO_BIN_EXE_csr-engine"));
    std::env::set_var("CSR_MIRROR_WORK_EXE", &wrapper);
    let source = project.join("large.jsonl");
    let prefix = "{\"message\":\"initial <private>private fixture</private>\"}\n";
    fs::write(&source, prefix).unwrap();
    let storage = Storage::open(&data.join("store.db")).unwrap();
    let mirror = Mirror::new(&storage, &data, &projects);
    // A daemon owns the backlog, so even an initial catch-up is skipped.
    let daemon = fs::File::create(home.join(".claude-self-reflect/daemon.lock")).unwrap();
    FileExt::lock_exclusive(&daemon).unwrap();
    assert!(matches!(
        mirror.sync_file_opportunistic(&source),
        SyncOutcome::Appended { .. }
    ));
    assert_eq!(
        mirror.committed_source_bytes(&source),
        Some(prefix.len() as u64)
    );
    let compressed = mirror::transcripts_dir(&data).join("-tmp-proj/large.jsonl.zst");
    let first_frame = fs::read(&compressed).unwrap();
    let bytes =
        prefix.to_owned() + &format!("{{\"message\":\"{}\"}}\n", "a".repeat(8192)).repeat(1200);
    fs::write(&source, &bytes).unwrap();
    let old = project.join("previously-skipped.jsonl");
    fs::write(&old, &bytes).unwrap();
    assert_eq!(
        mirror.sync_file_opportunistic(&source),
        SyncOutcome::Deferred
    );
    assert!(!log.exists());
    drop(daemon);

    std::env::set_var("CSR_NO_MIRROR", "1");
    let off = Mirror::new(&storage, &data, &projects);
    assert_eq!(off.sync_file_opportunistic(&source), SyncOutcome::Disabled);
    assert!(!log.exists());
    std::env::remove_var("CSR_NO_MIRROR");

    // Two imports can decide to defer together, but only one child starts.
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                assert_eq!(
                    mirror.sync_file_opportunistic(&source),
                    SyncOutcome::Deferred
                )
            });
        }
    });
    wait_for_copy(&mirror, &source, bytes.len() as u64);
    wait_for_copy(&mirror, &old, bytes.len() as u64);
    let done = data.join("mirror/.workers/catchup.done");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(done.exists());
    assert_eq!(fs::read_to_string(&log).unwrap(), "start\n");
    assert!(fs::read(&compressed).unwrap().starts_with(&first_frame));
    assert_eq!(
        storage
            .mirror_row("-tmp-proj/large.jsonl")
            .unwrap()
            .unwrap()
            .frames,
        2
    );

    // The detached worker resumes the old frame and produces precisely the
    // same decoded transcript as an ordinary daemon sync from scratch.
    let reference = tmp.path().join("reference");
    fs::create_dir_all(&reference).unwrap();
    let reference_store = Storage::open(&reference.join("store.db")).unwrap();
    let daemon_mirror = Mirror::new(&reference_store, &reference, &projects);
    assert!(matches!(
        daemon_mirror.sync_file(&source),
        SyncOutcome::Appended { .. }
    ));
    let decode = |data: &Path| {
        let mut decoded = Vec::new();
        mirror::open_transcript(&mirror::transcripts_dir(data).join("-tmp-proj/large.jsonl.zst"))
            .unwrap()
            .read_to_end(&mut decoded)
            .unwrap();
        decoded
    };
    let copied = decode(&data);
    assert!(copied == decode(&reference), "decoded copies differ");
    assert!(!String::from_utf8(copied)
        .unwrap()
        .contains("private fixture"));
}

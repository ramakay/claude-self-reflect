use fs2::FileExt;
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn sdk_cli_wait_hook_exits_silently_even_with_stdin_still_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csr-engine.db");
    let mut child = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .arg("--db-path")
        .arg(&db)
        .args(["hook", "bridge-wait"])
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-cli")
        .env_remove("CSR_HOOK_TIMING_PROBE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let began = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if began.elapsed() >= Duration::from_secs(5) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("headless Stop hook waited for stdin");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert!(!db.exists());
    assert!(!dir.path().join("csr-companion").exists());
}

#[test]
fn session_end_parent_ends_only_the_named_waiter_even_during_maintenance() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csr-engine.db");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    // No detached worker may run in this test. The original hook must cancel the waiter
    // before it discovers that corpus maintenance holds the exclusive lock.
    let _maintenance = csr_engine::maintenance::MaintenanceLock::acquire(dir.path()).unwrap();
    let generation = |session: &str| {
        let hash = blake3::hash(session.as_bytes()).to_hex();
        let folder = dir
            .path()
            .join("csr-companion/bridge-wait")
            .join(&hash[..16]);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("generation");
        fs::write(&path, "1 wait").unwrap();
        let lock = File::open(&path).unwrap();
        FileExt::lock_exclusive(&lock).unwrap();
        (path, lock)
    };
    let (old, _old_lock) = generation("old-session");
    let (other, _other_lock) = generation("other-session");
    let wake = old.with_file_name("wake");
    fs::write(&wake, "b1_0000000000000001").unwrap();
    let run = |payload: serde_json::Value| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .arg("--db-path")
            .arg(&db)
            .args(["hook", "session-end"])
            .env("HOME", &home)
            .env_remove("CSR_HOOK_DETACHED")
            .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
            .env_remove("CSR_HOOK_TIMING_PROBE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
        assert!(!db.exists());
    };
    let waiting = |path: &Path| fs::read_to_string(path).unwrap().ends_with(" wait");
    run(serde_json::json!({"session_id":"old-session", "agent_id":"child", "reason":"other"}));
    run(
        serde_json::json!({"session_id":"old-session", "transcript_path":"/fixture/subagents/child.jsonl", "reason":"other"}),
    );
    assert!(waiting(&old));
    assert!(wake.exists());
    run(serde_json::json!({"session_id":"old-session", "reason":"clear"}));
    assert!(fs::read_to_string(&old).unwrap().ends_with(" ended"));
    assert!(!wake.exists());
    assert!(waiting(&other));
}

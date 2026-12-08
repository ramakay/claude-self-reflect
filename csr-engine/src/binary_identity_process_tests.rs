use super::*;
use crate::process::EngineProbe;

#[test]
fn registry_unknown_probes_are_batched_kept_and_omitted() {
    let dir = tempfile::tempdir().unwrap();
    let identity = current_exe_identity().unwrap();
    let paths = [
        write_record(dir.path(), 123, identity),
        write_record(dir.path(), 456, identity),
    ];
    let probe = |pids: &[u32]| {
        let mut sorted = pids.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, [123, 456], "probe the whole registry once");
        pids.iter()
            .map(|&pid| (pid, EngineProbe::Unknown))
            .collect()
    };
    assert!(live_mcp_servers_with(dir.path(), probe).is_empty());
    assert!(stale_processes_with(dir.path(), &identity, probe).is_empty());
    assert!(paths.iter().all(|path| path.exists()));
}

#[test]
fn registry_confirmed_non_engine_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let identity = current_exe_identity().unwrap();
    let path = write_record(dir.path(), 123, identity);
    let probe = |pids: &[u32]| {
        assert_eq!(pids, [123]);
        [(123, EngineProbe::NotEngine)].into_iter().collect()
    };
    assert!(live_mcp_servers_with(dir.path(), probe).is_empty());
    assert!(path.exists(), "listing must not remove records");
    assert!(stale_processes_with(dir.path(), &identity, probe).is_empty());
    assert!(!path.exists());
}

fn write_record(dir: &Path, pid: u32, identity: FileIdentity) -> PathBuf {
    let path = dir.join(format!("{pid}.json"));
    let record = RunRecord {
        kernel_start: None,
        pid,
        version: "test".into(),
        git_sha: "test".into(),
        exe_identity: identity,
        role: "mcp_stdio".into(),
        started_at: "2026-11-09T00:00:00Z".into(),
        parent_cmd: None,
        search_path: None,
    };
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    path
}

#[test]
fn registry_rejects_a_live_unrelated_process_even_with_a_record() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    let current = dir.path().join("current");
    std::fs::write(&old, b"old").unwrap();
    std::fs::write(&current, b"current image").unwrap();
    let path = write_record(
        dir.path(),
        std::process::id(),
        FileIdentity::capture(&old).unwrap(),
    );
    assert!(live_mcp_servers(dir.path()).is_empty());
    assert!(stale_processes(dir.path(), &FileIdentity::capture(&current).unwrap()).is_empty());
    assert!(!path.exists(), "a recycled registry entry must be removed");
    registry_rejects_an_exited_pid();
    registry_preserves_a_live_engine_with_a_superseded_identity();
}

fn registry_rejects_an_exited_pid() {
    let dir = tempfile::tempdir().unwrap();
    let identity = current_exe_identity().unwrap();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let path = write_record(dir.path(), pid, identity);
    assert!(live_mcp_servers(dir.path()).is_empty());
    assert!(stale_processes(dir.path(), &identity).is_empty());
    assert!(!path.exists());
}

struct ChildGuard(std::process::Child);

impl ChildGuard {
    fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const STAND_IN_ENV: &str = "CSR_TEST_LIVE_ENGINE_STAND_IN";
const STAND_IN_READY_ENV: &str = "CSR_TEST_LIVE_ENGINE_READY";

/// Run only as the child of the test below: a live process named `csr-engine`.
#[test]
#[ignore = "helper: started by registry_preserves_a_live_engine_with_a_superseded_identity"]
fn live_engine_stand_in() {
    if std::env::var_os(STAND_IN_ENV).is_some() {
        if let Some(ready_path) = std::env::var_os(STAND_IN_READY_ENV) {
            std::fs::write(ready_path, "ready\n").expect("write stand-in readiness file");
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

fn registry_preserves_a_live_engine_with_a_superseded_identity() {
    let dir = tempfile::tempdir().unwrap();
    // The OS reports the executable name, independently of the registry. A symlink
    // named csr-engine to this test binary gives that name on Linux and macOS without
    // copying a system binary: a copied /bin/sleep is killed at exec on macOS 27
    // (platform signature outside a system path), and on Ubuntu 26.04 it exited at
    // once even when started as "sleep".
    let executable = dir.path().join("csr-engine");
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &executable).unwrap();
    let old = dir.path().join("old");
    std::fs::write(&old, b"superseded image").unwrap();
    let old_identity = FileIdentity::capture(&old).unwrap();
    let current = FileIdentity::capture(&executable).unwrap();
    let helper = module_path!()
        .split_once("::")
        .map_or(module_path!(), |(_, rest)| rest)
        .to_string()
        + "::live_engine_stand_in";
    let ready_file = dir.path().join("stand-in.ready");
    let child = std::process::Command::new(&executable)
        .args(["--exact", &helper, "--ignored", "--test-threads=1"])
        .env(STAND_IN_ENV, "1")
        .env(STAND_IN_READY_ENV, &ready_file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the csr-engine stand-in");
    let mut child = ChildGuard(child);
    // Without this check a child that died at start would still be judged.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ready_file.is_file() {
        if let Some(status) = child.0.try_wait().expect("poll stand-in child") {
            panic!("the csr-engine stand-in exited early with {status}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the csr-engine stand-in did not become ready within 5s"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        matches!(child.0.try_wait(), Ok(None)),
        "the csr-engine stand-in must still be running"
    );
    let pid = child.id();
    let path = write_record(dir.path(), pid, old_identity);
    let servers = live_mcp_servers(dir.path());
    let stale = stale_processes(dir.path(), &current);
    // Kill and reap before assertions; Drop also guarantees cleanup on unwind.
    drop(child);
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].pid, pid);
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].pid, pid);
    assert!(path.exists());
}

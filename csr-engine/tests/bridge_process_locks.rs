//! Use a second process because F_GETLK omits locks belonging to its caller.
use csr_engine::bridge::store::BridgeStore;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

const PROBE: &str = "CSR_TEST_BRIDGE_QUERY_POSIX_LOCK";

#[test]
fn child_observes_sqlite_reader_lock() {
    let Some(path) = std::env::var_os(PROBE) else {
        return;
    };
    let file = std::fs::File::open(path).unwrap();
    // SQLite's shared lock occupies one or more bytes in this range.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    lock.l_start = 0x4000_0002;
    lock.l_len = 510;
    // F_GETLK reads the conflicting lock without acquiring or changing one.
    assert_eq!(
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) },
        0
    );
    assert_ne!(i64::from(lock.l_type), i64::from(libc::F_UNLCK));
}

fn assert_parent_lock(path: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_observes_sqlite_reader_lock"])
        .env(PROBE, path)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn second_store_open_preserves_first_connections_posix_lock() {
    let keep = tempfile::tempdir().unwrap();
    let path = keep.path().join("bridge.db");
    let first = BridgeStore::open(&path).unwrap();
    assert_parent_lock(&path);
    let second = BridgeStore::open(&path).unwrap();
    assert_parent_lock(&path);
    drop(second);
    assert_parent_lock(&path);
    drop(first);
}

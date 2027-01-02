//! Use a second process because F_GETLK omits locks belonging to its caller.
use std::os::fd::AsRawFd;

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

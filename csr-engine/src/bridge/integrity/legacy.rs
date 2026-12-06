//! Older engines and external SQLite clients do not take the bridge directory
//! lock. Reserve the old inodes until their names have been quarantined and
//! the replacement is installed. Call only under the exclusive directory lock,
//! after dropping every local SQLite handle on the old family.

use anyhow::{ensure, Context, Result};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub(super) struct LegacyReservation {
    _files: Vec<File>,
}

pub(super) fn reserve_family(database: &Path) -> Result<LegacyReservation> {
    let mut files = Vec::new();
    let mut paths = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = database.as_os_str().to_owned();
        name.push(suffix);
        let path = Path::new(&name);
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reserving {}", path.display())),
        };
        let inode = file.metadata()?;
        let named = path.symlink_metadata()?;
        ensure!(
            inode.is_file() && inode.dev() == named.dev() && inode.ino() == named.ino(),
            "bridge recovery found a changed file at {}",
            path.display()
        );
        // A zero-length record locks from byte zero through EOF, including
        // SQLite's high shared-byte range and the WAL index lock slots.
        let mut record: libc::flock = unsafe { std::mem::zeroed() };
        record.l_type = libc::F_WRLCK as _;
        record.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &record) } == -1 {
            return Err(io::Error::last_os_error()).with_context(|| {
                format!(
                    "bridge recovery blocked by a file lock on {}",
                    path.display()
                )
            });
        }
        files.push(file);
        paths.push(path.to_owned());
    }
    #[cfg(target_os = "macos")]
    if !paths.is_empty() {
        confirm_ownership(&paths)?;
    }
    Ok(LegacyReservation { _files: files })
}

#[cfg(target_os = "macos")]
fn confirm_ownership(paths: &[std::path::PathBuf]) -> Result<()> {
    use crate::process::CommandDeadline;
    use std::time::{Duration, Instant};

    let own = std::process::id();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut retries = 2;
    loop {
        // A legacy client affected by the cancelled-fcntl-lock defect can
        // still have the inode open without owning the expected kernel locks.
        let handles = std::process::Command::new("/usr/sbin/lsof")
            .args(["-nP", "-t", "--"])
            .args(paths)
            .output_with_deadline(deadline.saturating_duration_since(Instant::now()))?;
        ensure!(
            handles.status.success() && handles.stderr.is_empty(),
            "bridge recovery could not confirm open-file ownership"
        );
        let holders = std::str::from_utf8(&handles.stdout)?
            .lines()
            .map(str::parse::<u32>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        ensure!(
            holders.contains(&own),
            "bridge reservation missing from open-file list"
        );
        let Some(pid) = holders.iter().find(|&&pid| pid != own) else {
            return Ok(());
        };
        // Another thread can fork while our reservation is open. Keep the
        // locks and require a new clean census after the child execs or exits.
        ensure!(
            retries > 0,
            "bridge recovery waiting for pid {pid} to close the old database"
        );
        retries -= 1;
        std::thread::sleep(
            Duration::from_millis(20).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn a_foreign_open_without_a_record_lock_still_blocks_recovery() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("bridge.db");
    File::create(&database).unwrap();
    let mut child = Command::new("/bin/sh")
        .args([
            "-c",
            "exec 3<\"$1\" && echo ready && { read -r done || :; }",
            "sh",
        ])
        .arg(&database)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    let result = reserve_family(&database);
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert!(result
        .err()
        .unwrap()
        .to_string()
        .contains("waiting for pid"));
    reserve_family(&database).unwrap();
}

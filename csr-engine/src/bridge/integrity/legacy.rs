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
        use crate::process::CommandDeadline;
        // A legacy client affected by the cancelled-fcntl-lock defect can
        // still have the inode open without owning the expected kernel locks.
        let handles = std::process::Command::new("/usr/sbin/lsof")
            .args(["-nP", "-t", "--"])
            .args(&paths)
            .output_with_deadline(std::time::Duration::from_secs(10))?;
        ensure!(
            handles.status.success() && handles.stderr.is_empty(),
            "bridge recovery could not confirm open-file ownership"
        );
        let own = std::process::id();
        for line in std::str::from_utf8(&handles.stdout)?.lines() {
            let pid = line.parse::<u32>()?;
            ensure!(
                pid == own,
                "bridge recovery waiting for pid {pid} to close the old database"
            );
        }
    }
    Ok(LegacyReservation { _files: files })
}

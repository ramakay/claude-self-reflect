//! A private single-account store with no elevated or hidden access. A clean
//! lsof no-match means no visible holder. Other engines must stay stopped
//! during maintenance and while PENDING stands.
//! An engine without a DB/WAL descriptor or local run record is invisible
//! here. Content checks protect the remaining copies after interference.
use crate::binary_identity::{FileIdentity, RunRecord};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const RETRY: &str =
    "restart those sessions, panes or the daemon, then run strip-images --apply again";

pub(super) fn assess(
    records: Result<Vec<(u32, &'static str)>>,
    holders: Result<Vec<u32>>,
) -> Result<()> {
    let mut blocked = Vec::new();
    for (pid, reason) in records? {
        blocked.push(format!("{pid} engine ({reason})"));
    }
    for pid in holders? {
        blocked.push(format!("{pid} (database or WAL open)"));
    }
    if !blocked.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("maintenance refused for {}; {RETRY}", blocked.join(", ")),
        )
        .into());
    }
    Ok(())
}

fn live_records(db: &Path) -> Result<Vec<(u32, &'static str)>> {
    let dir = db
        .parent()
        .context("database has no data root")?
        .join("run");
    let metadata = match fs::symlink_metadata(&dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_dir(),
        "identity record directory is not a real directory"
    );
    let current = FileIdentity::capture(&std::env::current_exe()?)
        .context("current build identity unavailable")?;
    let mut blocked = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension() != Some(std::ffi::OsStr::new("json")) {
            continue;
        }
        let pid: i32 = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse().ok())
            .filter(|&pid| pid > 0)
            .context("invalid PID in identity record name")?;
        if pid as u32 == std::process::id() {
            continue;
        }
        // Signal zero tests liveness and sends no signal. A reused live PID
        // conservatively keeps a mismatching record in scope.
        if unsafe { libc::kill(pid, 0) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            blocked.push((pid as u32, "liveness could not be verified"));
            continue;
        }
        ensure!(
            entry.file_type()?.is_file(),
            "unexpected identity record type for PID {pid}"
        );
        let record = (|| -> Result<RunRecord> {
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)?;
            ensure!(file.metadata()?.is_file(), "record is not a regular file");
            let mut data = Vec::new();
            file.take(65537).read_to_end(&mut data)?;
            ensure!(data.len() <= 65536, "oversize identity record");
            Ok(serde_json::from_slice(&data)?)
        })();
        match record {
            Ok(r)
                if r.pid != pid as u32
                    || r.version != env!("CARGO_PKG_VERSION")
                    || r.git_sha != env!("CSR_BUILD_GIT_SHA")
                    || r.exe_identity != current =>
            {
                blocked.push((pid as u32, "different build record"));
            }
            Ok(_) => {}
            Err(_) => blocked.push((pid as u32, "unreadable build record")),
        }
    }
    Ok(blocked)
}

pub(super) fn check(db: &Path) -> Result<()> {
    let holders = crate::maintenance::other_holders(db)
        .map(|holders| holders.into_iter().map(|holder| holder.pid).collect());
    assess(live_records(db), holders).map_err(|error| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("offline writer check: {error:#}; {RETRY}"),
        )
        .into()
    })
}

//! A private single-account store with no elevated or hidden access. A clean
//! lsof no-match means no visible holder. Registered processes of this build
//! obey the mirror lock and PENDING and can keep their database connections.
//! An engine without a DB/WAL descriptor or local run record is invisible
//! here. Content checks protect the remaining copies after interference.
use crate::binary_identity::{FileIdentity, RunRecord};
use crate::maintenance::DbHolder;
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

type Records = std::collections::BTreeMap<u32, Result<FileIdentity, String>>;

pub(super) fn assess(records: Result<Records>, holders: Result<Vec<DbHolder>>) -> Result<()> {
    let mut blocked = Vec::new();
    let mut records = records?;
    for DbHolder { pid, executable } in holders? {
        match records.remove(&pid) {
            Some(Ok(identity)) if FileIdentity::capture(Path::new(&executable)) == Some(identity) => {}
            Some(Err(reason)) => blocked.push(format!("{pid} {executable} ({reason}); relaunch it with this build")),
            _ => blocked.push(format!("{pid} {executable} (database or WAL open without matching build identity); stop this process")),
        }
    }
    for (pid, record) in records {
        if let Err(reason) = record {
            blocked.push(format!(
                "{pid} engine ({reason}); relaunch it with this build"
            ));
        }
    }
    if !blocked.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "maintenance refused for {}. Then rerun strip-images --apply",
                blocked.join(", ")
            ),
        )
        .into());
    }
    Ok(())
}

fn live_records(db: &Path) -> Result<Records> {
    let dir = db
        .parent()
        .context("database has no data root")?
        .join("run");
    let metadata = match fs::symlink_metadata(&dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Records::new()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_dir(),
        "identity record directory is not a real directory"
    );
    let current = FileIdentity::capture(&std::env::current_exe()?)
        .context("current build identity unavailable")?;
    let mut records = Records::new();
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
            records.insert(pid as u32, Err("liveness could not be verified".into()));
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
        let identity = match record {
            Ok(r)
                if r.pid != pid as u32
                    || r.version != env!("CARGO_PKG_VERSION")
                    || r.git_sha != env!("CSR_BUILD_GIT_SHA")
                    || r.exe_identity != current =>
            {
                Err(format!("{}: different build record", r.role))
            }
            Ok(r)
                if r.kernel_start.is_some()
                    && r.kernel_start
                        == crate::bridge::scope::proc_info(r.pid).map(|p| p.started_at_us) =>
            {
                Ok(current)
            }
            Ok(r) => Err(format!(
                "{}: process start differs or is unavailable",
                r.role
            )),
            Err(_) => Err("unreadable build record".into()),
        };
        records.insert(pid as u32, identity);
    }
    Ok(records)
}

pub(super) fn check(db: &Path) -> Result<()> {
    let holders = crate::maintenance::other_holders(db);
    assess(live_records(db), holders).map_err(|error| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("writer check: {error:#}"),
        )
        .into()
    })
}

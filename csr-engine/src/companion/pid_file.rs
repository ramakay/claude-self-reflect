//! The record of a running panel, `<keep>/panes/<sid>.json`: its pid, and whether it counts a
//! dream down. Its modification time is the panel's heartbeat. The plug-in, the prompt hook and
//! the relay read it to know that a panel is open.
//!
//! There is one record per session. A second panel on the same session writes its own name there
//! and removes the record when it closes, so a panel that goes on puts its record back.
use super::{
    paths::{self, Paths},
    private,
};
use serde_json::json;
use std::{
    fs::{self, FileTimes, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Mark the record as lately seen.
fn touch(path: &Path) {
    if let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        let _ = file.set_times(
            FileTimes::new()
                .set_accessed(SystemTime::now())
                .set_modified(SystemTime::now()),
        );
    }
}

fn runs(pid: i64) -> bool {
    let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 1) else {
        return false;
    };
    // kill(0) probes liveness, including a process owned by someone else.
    let answer = unsafe { libc::kill(pid, 0) };
    answer == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// What a panel says of itself, and where.
#[derive(Clone)]
pub struct Record {
    path: PathBuf,
    text: String,
    keep: PathBuf,
}
impl Record {
    /// One heartbeat. A record that is gone, or names a process that is gone, is written again;
    /// one that names another living panel is left to it.
    pub(super) fn beat(&self) {
        match paths::read_json(&self.path)["pid"].as_i64() {
            Some(pid) if pid == i64::from(std::process::id()) => touch(&self.path),
            Some(pid) if runs(pid) => (),
            _ => {
                let _ = private::write_atomic(&self.path, &self.text, &self.keep);
            }
        }
    }
}

/// The record while this panel runs; removed when it is dropped.
pub(super) struct PidFile {
    pub(super) path: Option<PathBuf>,
    pub(super) record: Option<Record>,
}
impl PidFile {
    pub(super) fn new(paths: &Paths, sid: &str) -> io::Result<Self> {
        Self::saying(paths, sid, json!({ "pid": std::process::id() }))
    }
    /// For the picture panel: it shows the countdown of a dream, so the prompt hook leaves the
    /// dreams to it (`duck_window::panel_counts`).
    pub(super) fn counting(paths: &Paths, sid: &str) -> io::Result<Self> {
        Self::saying(
            paths,
            sid,
            json!({ "pid": std::process::id(), "counts": true }),
        )
    }
    fn saying(paths: &Paths, sid: &str, kept: serde_json::Value) -> io::Result<Self> {
        let path = paths.kept_file("panes", sid);
        let record = path.clone().map(|path| Record {
            path,
            text: kept.to_string(),
            keep: paths.keep.clone(),
        });
        if let Some(r) = &record {
            private::write_atomic(&r.path, &r.text, &r.keep)?;
        }
        Ok(Self { path, record })
    }
}
impl Drop for PidFile {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            remove_pid_file(p);
        }
    }
}
/// Remove the record at `path`, if it is this process's.
pub(super) fn remove_pid_file(path: &Path) {
    if paths::read_json(path)["pid"] == std::process::id() {
        let _ = fs::remove_file(path);
    }
}

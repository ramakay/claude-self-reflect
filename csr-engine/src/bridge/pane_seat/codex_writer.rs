//! Read-only reach-back diagnostic. A writer file held open by the enrolled
//! process is evidence for using the owning app, never authority to start a turn.

use super::{remaining_budget, BridgeStore, Herdr, Provider, PublishOutcome, SessionRecord};
use rusqlite::params;
use std::time::Instant;

pub(super) const PULL_IN_OWNER_APP: &str = "codex_thread_open_pull_in_owning_app";

pub(super) fn verified_open_writer(
    db: &BridgeStore,
    sent: &PublishOutcome,
    session: &str,
    herdr: &dyn Herdr,
    deadline: Instant,
    now: f64,
) -> bool {
    let Ok(Some(target)) = db.session_by_id(session) else {
        return false;
    };
    if target.provider != Provider::Codex
        || target.room != sent.item.room
        || target.muted_until.is_some_and(|until| until > now)
    {
        return false;
    }
    let (Some(pid), Some(started_at)) = (target.agent_pid, target.agent_started_at) else {
        return false;
    };
    if remaining_budget(deadline).is_none() || !herdr.codex_writer_is_open(&target, deadline) {
        return false;
    }

    db.with_conn(|conn| {
        // Recheck room, process identity and delivery after the external query.
        Ok(conn.query_row(
            "SELECT EXISTS (
             SELECT 1 FROM bridge_items i
             JOIN bridge_sessions s ON s.session = i.to_session AND s.room = i.room
             LEFT JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = s.session
             WHERE i.id = ?1 AND i.room = ?2 AND i.to_session = ?3
               AND s.provider = 'codex' AND s.agent_pid = ?4 AND s.agent_started_at = ?5
               AND (s.muted_until IS NULL OR s.muted_until <= ?6) AND i.expires_at > ?6
               AND ((s.left_at IS NULL AND b.state = 'pending')
                 OR (s.left_at IS NOT NULL AND s.reaped = 1 AND b.item_id IS NULL)))",
            params![sent.item.id, sent.item.room, session, pid, started_at, now],
            |row| row.get::<_, bool>(0),
        )?)
    })
    .unwrap_or(false)
}

#[cfg(unix)]
pub(super) fn local_writer_is_open(target: &SessionRecord, deadline: Instant) -> bool {
    use crate::hooks::install_codex::codex_home;

    dirs::home_dir()
        .is_some_and(|home| local_writer_is_open_at(target, &codex_home(&home), deadline))
}

#[cfg(unix)]
pub(in crate::bridge) fn local_writer_is_open_at(
    target: &SessionRecord,
    codex_home: &std::path::Path,
    deadline: Instant,
) -> bool {
    use crate::{
        bridge::scope::{proc_info, provider_of_comm},
        process::CommandDeadline,
    };
    use std::{
        os::unix::fs::MetadataExt,
        path::Path,
        process::{Command, Stdio},
        time::Duration,
    };

    let (Some(pid), Some(started_at)) = (target.agent_pid, target.agent_started_at) else {
        return false;
    };
    let same_process = || {
        proc_info(pid).is_some_and(|proc| {
            proc.started_at_us == started_at
                && provider_of_comm(&proc.comm) == Some(Provider::Codex)
        })
    };
    let Ok(thread) = uuid::Uuid::parse_str(&target.session) else {
        return false;
    };
    if target.session != thread.to_string() || !same_process() {
        return false;
    }
    let lock = codex_home
        .join("thread-writer-locks")
        .join(format!("{thread}.lock"));
    let Ok(meta) = std::fs::symlink_metadata(&lock) else {
        return false;
    };
    // SAFETY: geteuid does not take pointers and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !lock.is_absolute() || !meta.is_file() || meta.uid() != uid {
        return false;
    }
    let Some(lsof) = ["/usr/sbin/lsof", "/usr/bin/lsof"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
    else {
        return false;
    };
    let Some(budget) = remaining_budget(deadline) else {
        return false;
    };
    let Ok(out) = Command::new(lsof)
        .args(["-nP", "-a", "-p", &pid.to_string(), "-Fpuf"])
        .arg(&lock)
        .stdin(Stdio::null())
        .output_with_deadline(budget.min(Duration::from_millis(400)))
    else {
        return false;
    };
    out.status.success()
        && reports_open_file(&out.stdout, pid, uid)
        && same_process()
        && std::fs::symlink_metadata(lock).is_ok_and(|fresh| {
            fresh.is_file()
                && fresh.uid() == uid
                && fresh.ino() == meta.ino()
                && fresh.dev() == meta.dev()
        })
}

#[cfg(not(unix))]
pub(super) fn local_writer_is_open(_: &SessionRecord, _: Instant) -> bool {
    false
}

#[cfg(unix)]
fn reports_open_file(stdout: &[u8], pid: u32, uid: u32) -> bool {
    let Ok(stdout) = std::str::from_utf8(stdout) else {
        return false;
    };
    let mut lines = stdout.lines();
    let matches_id = |line: Option<&str>, prefix, expected| {
        line.and_then(|line| line.strip_prefix(prefix))
            .and_then(|id| id.parse::<u32>().ok())
            == Some(expected)
    };
    if !matches_id(lines.next(), 'p', pid) || !matches_id(lines.next(), 'u', uid) {
        return false;
    }
    let mut descriptor = false;
    for line in lines {
        let Some(fd) = line.strip_prefix('f') else {
            return false;
        };
        if fd.parse::<u32>().is_err() {
            return false;
        }
        descriptor = true;
    }
    descriptor
}

#[cfg(not(unix))]
pub(in crate::bridge) fn local_writer_is_open_at(
    _: &SessionRecord,
    _: &std::path::Path,
    _: Instant,
) -> bool {
    false
}

#[cfg(test)]
#[path = "codex_writer_tests.rs"]
mod tests;

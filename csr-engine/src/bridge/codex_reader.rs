//! One reader for a shared Codex home. Relays poll every two seconds.
//! Process death releases flock. Never steal from a paused reader.
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::{BridgeStore, Origin, PublishRequest};
use crate::bridge::run_state;
use crate::bridge::sanitize;
use crate::bridge::HeldFlock;
use anyhow::{ensure, Result};
use rusqlite::OptionalExtension;

/// Every line of a rollout gets the same file timestamp. After the first
/// successful enrollment, recheck membership before each record without
/// running the same return/replay write transaction for every line.
pub(super) fn still_enrolled(
    store: &BridgeStore,
    origin: &Origin,
    room: &str,
    parent: Option<&str>,
    seen: f64,
) -> Result<bool> {
    store.with_conn(|conn| {
        let mut query = conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM bridge_sessions s
             WHERE session=?1 AND provider=?2 AND room=?3 AND worktree=?4
               AND parent_root IS ?5 AND last_seen=?6 AND left_at IS NULL AND reaped=0
               AND NOT EXISTS(SELECT 1 FROM bridge_session_opt_outs WHERE session=?1))",
        )?;
        Ok(query.query_row(
            rusqlite::params![
                origin.session,
                origin.provider.as_str(),
                room,
                origin.worktree,
                parent,
                seen
            ],
            |r| r.get(0),
        )?)
    })
}

/// Invalid input can be skipped. A failed database write must leave the
/// cursor in place so a retry can recover items by their stable event keys.
pub(in crate::bridge) fn published(result: Result<super::store::PublishOutcome>) -> Result<bool> {
    match result {
        Ok(outcome) => Ok(outcome.created),
        Err(e) if e.is::<sanitize::SanitizeError>() => Ok(false),
        Err(e)
            if e.is::<serde_json::Error>()
                || matches!(
                    e.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::SqliteFailure(failure, _))
                    if matches!(failure.extended_code & 0xff, rusqlite::ffi::SQLITE_TOOBIG | rusqlite::ffi::SQLITE_CONSTRAINT)
                ) =>
        {
            tracing::warn!("Rejected an invalid bridge item, continuing with the next");
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Old readers identify plans and patches by their byte offset. Rotation can
/// put different content at that offset. Preserve the legacy key for the first
/// event (including old-version retries). On collision key only the new,
/// already-scrubbed content. Replaying either generation is then idempotent.
pub(super) fn publish_at_offset(
    store: &BridgeStore,
    keep: &Path,
    mut req: PublishRequest,
) -> Result<bool> {
    let prior = match store.publish(req.clone(), Some(keep)) {
        Ok(o) if !o.created => o.item,
        other => return published(other),
    };
    let (summary, _) = sanitize::sanitize_summary(&req.summary)?;
    let (data, _) = sanitize::sanitize_data(&req.data)?;
    let mut different = prior.summary != summary || prior.data != data;
    let mut hash = blake3::Hasher::new();
    hash.update(&serde_json::to_vec(&(summary, data))?);
    if let Some((_, raw)) = &req.body {
        let (body, _) = sanitize::sanitize_body(raw, req.enforce_body_cap)?;
        let old: Option<String> = store.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT text FROM bridge_bodies WHERE item_id=?1",
                    [&prior.id],
                    |r| r.get(0),
                )
                .optional()?)
        })?;
        // A pruned body supplies no evidence that this is a new edit.
        different |= old.as_ref().is_some_and(|text| text != &body);
        hash.update(body.as_bytes());
    }
    if !different {
        return Ok(false);
    }
    req.event_key
        .push_str(&format!(":changed:{}", hash.finalize().to_hex()));
    published(store.publish(req, Some(keep)))
}

const COALESCE: Duration = Duration::from_millis(1500);
const STALLED: Duration = Duration::from_secs(15);

pub(super) fn claim(keep: &Path, home: &Path, periodic: bool) -> Result<Option<HeldFlock>> {
    claim_feed(keep, home, "codex", periodic)
}

pub(in crate::bridge) fn claude_scan(keep: &Path, projects: &Path) -> Result<Option<HeldFlock>> {
    claim_feed(keep, projects, "claude", true)
}

/// One process at a time files the edits that hooks left (`edit_spool`).
pub(in crate::bridge) fn late_edits(keep: &Path) -> Result<Option<HeldFlock>> {
    claim_feed(keep, keep, "late-edit", true)
}

fn claim_feed(keep: &Path, home: &Path, source: &str, periodic: bool) -> Result<Option<HeldFlock>> {
    let home = home.canonicalize().or_else(|_| std::path::absolute(home))?;
    let key = blake3::hash(home.as_os_str().as_encoded_bytes()).to_hex();
    let path = keep.join(format!("{source}-reader-{}.lock", &key[..32]));
    let file = run_state::lock(&path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o077 == 0,
        "unsafe bridge reader lock"
    );
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
            if age(&file)?.is_some_and(|d| d >= STALLED) {
                tracing::warn!(
                    source,
                    "Bridge reader still busy after 15 seconds. Keeping its lock."
                );
            }
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let file = HeldFlock::new(file);
    // Check under the lock, including followers which opened before we ran.
    // A manual pass ignores the throttle. A backwards clock never fences out a poll.
    if periodic && age(&file)?.is_some_and(|d| d < COALESCE) {
        return Ok(None);
    }
    file.write_all_at(b"1", 0)?;
    Ok(Some(file))
}

fn age(file: &File) -> io::Result<Option<Duration>> {
    let meta = file.metadata()?;
    if meta.len() == 0 {
        return Ok(None);
    }
    Ok(SystemTime::now().duration_since(meta.modified()?).ok())
}

#[cfg(test)]
#[path = "codex_reader_tests.rs"]
mod tests;

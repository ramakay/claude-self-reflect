//! The storage duplicate rate: every chunk's text, read once from end to end.
//!
//! The daemon's health run comes every six hours and read all of it each time, on one of the four
//! async workers and with the daemon's one connection held. It counts once in
//! [`COUNTED_FOR_DAYS`] now, off the workers and through a reader of its own; the runs between
//! leave the last figure with its own date.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;

use super::{DuplicateReport, HealthState};
use crate::storage::Storage;

/// How long the daemon goes by a count. `csr-engine eval --full` always counts.
pub(super) const COUNTED_FOR_DAYS: i64 = 7;
/// Chunks read before the reader is given back.
const SLICE: i64 = 2_000;

/// Whether the last count is `after` old at `now`, in the future, or not there.
pub(super) fn due(state: &HealthState, now: DateTime<Utc>, after: Duration) -> bool {
    let counted = state.duplicates.as_ref();
    let counted = counted.and_then(|report| DateTime::parse_from_rfc3339(&report.at).ok());
    counted.is_none_or(|at| {
        let age = now.signed_duration_since(at);
        age >= after || age < Duration::zero()
    })
}

/// Distinct rows by a 128-bit BLAKE3 digest of each row's bytes, held in memory.
/// `COUNT(DISTINCT content)` made SQLite build a temp b-tree of every chunk's full text, which
/// spilled to disk on a large corpus: about 1.2 GB of writes a run (issue #326). The digests take
/// 16 bytes a row and write nothing; a collision across millions of rows is far below one in a
/// billion.
#[derive(Default)]
pub(super) struct Count {
    seen: HashSet<[u8; 16]>,
    total: u64,
    last: i64,
}

impl Count {
    /// Take in the next [`SLICE`] chunks. False: there were none.
    pub(super) fn slice(&mut self, conn: &Connection) -> Result<bool> {
        let mut statement = conn.prepare_cached(
            "SELECT content, rowid FROM chunks WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
        )?;
        let mut rows = statement.query([self.last, SLICE])?;
        let before = self.total;
        while let Some(row) = rows.next()? {
            let digest = blake3::hash(row.get_ref(0)?.as_bytes()?);
            let mut key = [0u8; 16];
            key.copy_from_slice(&digest.as_bytes()[..16]);
            self.seen.insert(key);
            self.total += 1;
            self.last = row.get(1)?;
        }
        Ok(self.total > before)
    }

    pub(super) fn report(&self, at: String) -> DuplicateReport {
        let (total, distinct) = (self.total, self.seen.len() as u64);
        let duplicate_rows = total - distinct.min(total);
        DuplicateReport {
            at,
            total,
            distinct,
            duplicate_rows,
            rate: (total > 0).then_some(duplicate_rows as f64 / total as f64),
        }
    }
}

/// Count every chunk, off the async workers. `None` when `cancel` was raised.
pub(super) async fn count(
    storage: &Storage,
    at: String,
    cancel: &AtomicBool,
) -> Result<Option<DuplicateReport>> {
    let mut count = Count::default();
    let mut reader = storage.open_read_lane()?;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let more = match reader.take() {
            Some(lane) => {
                let slice = tokio::task::spawn_blocking(move || {
                    let more = lane.with_connection(|conn| count.slice(conn));
                    (lane, count, more)
                });
                let (lane, counted, more) = slice.await?;
                (reader, count) = (Some(lane), counted);
                more?
            }
            // A store in memory has no second connection.
            None => storage.with_connection(|conn| count.slice(conn))?,
        };
        if !more {
            return Ok(Some(count.report(at)));
        }
    }
}

#[cfg(test)]
#[path = "duplicates_tests.rs"]
mod tests;

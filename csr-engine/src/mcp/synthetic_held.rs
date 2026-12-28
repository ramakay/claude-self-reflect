//! When a kept verdict on a session still holds.
//!
//! Judging a session reads all of its text. The daemon's recall probe asks the same
//! twenty questions every six hours, so with verdicts of ten minutes it read the same
//! sessions whole each time, gigabytes on a large store. The store's change log says
//! which sessions had a chunk written since: the others are not read again.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use rusqlite::Connection;

use super::SessionVerdict;
use crate::storage::Storage;

/// A session is read again after this long whatever the log says: it does not name a
/// chunk whose author alone was corrected.
const AT_MOST: Duration = Duration::from_secs(24 * 60 * 60);
/// With more changes than this the log is not gone through.
const MANY: i64 = 50_000;

/// A verdict, and up to where the store is known to agree with it.
#[derive(Clone)]
pub(super) struct Held {
    pub(super) verdict: Arc<SessionVerdict>,
    /// When it was last known to hold.
    pub(super) at: Instant,
    read_at: Instant,
    /// The last change of the log it takes in.
    seq: i64,
}

impl Held {
    /// A verdict read just now; `seq` is the log's end before the read.
    pub(super) fn new(verdict: Arc<SessionVerdict>, seq: Option<i64>) -> Self {
        let now = Instant::now();
        Self {
            verdict,
            at: now,
            read_at: now,
            // Without an end of the log it holds for the short time only.
            seq: seq.unwrap_or(i64::MAX),
        }
    }
}

/// The end of the change log. `None` when it cannot be read.
pub(super) fn end(storage: &Storage) -> Option<i64> {
    let end = "SELECT coalesce(max(seq), 0) FROM embedding_changes";
    let read = |db: &Connection| Ok(db.query_row(end, [], |r| r.get(0))?);
    storage.with_connection(read).ok()
}

/// Of the verdicts whose time is up, those that still hold at `end`: no chunk of their
/// session was written since.
pub(super) fn still<'a>(
    storage: &Storage,
    old: &[(&'a str, Held)],
    end: Option<i64>,
) -> Vec<(&'a str, Held)> {
    let Some(end) = end else {
        return Vec::new();
    };
    let old = old.iter().filter(|(_, held)| {
        held.seq <= end && end - held.seq <= MANY && held.read_at.elapsed() < AT_MOST
    });
    let old: Vec<_> = old.collect();
    let Some(from) = old.iter().map(|(_, held)| held.seq).min() else {
        return Vec::new();
    };
    let Ok(Some(written)) = storage.with_connection(|db| written(db, from, end)) else {
        return Vec::new();
    };
    old.into_iter()
        .filter(|(id, held)| written.get(*id).is_none_or(|seq| *seq <= held.seq))
        .map(|(id, held)| {
            let held = Held {
                at: Instant::now(),
                seq: end,
                ..held.clone()
            };
            (*id, held)
        })
        .collect()
}

/// The sessions with a chunk written between two places of the log, and the last such
/// place. `None`: a chunk is gone, and nothing says whose it was.
fn written(db: &Connection, from: i64, to: i64) -> Result<Option<HashMap<String, i64>>> {
    let mut log = db.prepare_cached(
        "SELECT d.seq, (SELECT c.conversation_id FROM chunks c WHERE c.id = d.id)
         FROM embedding_changes d WHERE d.seq > ?1 AND d.seq <= ?2 AND d.kind = 0
         ORDER BY d.seq",
    )?;
    let mut rows = log.query([from, to])?;
    let mut written = HashMap::new();
    while let Some(row) = rows.next()? {
        let Some(session) = row.get::<_, Option<String>>(1)? else {
            return Ok(None);
        };
        written.insert(session, row.get(0)?);
    }
    Ok(Some(written))
}

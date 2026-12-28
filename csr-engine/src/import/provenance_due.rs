//! Which chunks the daemon's idle backfill has to look at, found without their text.
//!
//! Two kinds have work: a chunk nobody has looked for in its transcript yet, and one that was not
//! found while the transcript has changed since. Going through every chunk without a transcript
//! receipt for that, text included, read 8 to 13 GB a minute on a store of 2 million chunks, and
//! did so again five minutes later. A [`Mark`] is kept instead:
//!
//! - New chunks come from the change log (`embedding_changes`, written by triggers of the store).
//! - Chunks that were not found are kept by conversation, with their transcript and the date of the
//!   oldest failure: one look at a file's date answers for all of them.
//!
//! The mark cannot see a failure that another program writes, or a chunk whose receipts are taken
//! away while its vector stays. For those the whole store is looked at anew after
//! [`FULL_LOOK_DAYS`], over indexes and receipts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::provenance_backfill::{path_is_newer, source_is_newer, source_path};
use crate::storage::queries::ProvenanceBackfillRow;
use crate::storage::{embedding_changes, Storage};

const MARK_META_KEY: &str = "provenance_backfill_mark_v1";
const PLACE_META_KEY: &str = "provenance_backfill_place_v1";
const FULL_LOOK_DAYS: i64 = 7;
/// A transcript that is being written is newer at every pass. What was not found in it is looked
/// for once a day, not every five minutes.
const RETRY_HOURS: i64 = 24;
/// Changed rows taken from the log at once.
const LOG_SLICE: i64 = 5_000;

/// The conversations with chunks that were not found, by id.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Mark {
    failed: BTreeMap<String, Failed>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Failed {
    /// Each transcript, and the oldest date at which a chunk was not found in it.
    files: BTreeMap<String, String>,
    tried_at: Option<DateTime<Utc>>,
    /// While its chunks are gone through over several passes: the last rowid.
    #[serde(default)]
    after: Option<i64>,
}

/// How far the store has been looked at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    looked_at: Option<DateTime<Utc>>,
    /// The last change taken in.
    seq: i64,
    /// While all chunks are looked through for ones never tried: the last id.
    after: Option<String>,
    /// The last conversation that was gone through again.
    conversation: Option<String>,
}

/// The rows of one pass, and where the next one goes on.
pub(super) struct Due {
    pub(super) rows: Vec<ProvenanceBackfillRow>,
    mark: Mark,
    mark_changed: bool,
    place: Place,
    kept_place: Place,
}

fn kept<T: for<'a> Deserialize<'a>>(storage: &Storage, key: &str) -> Result<Option<T>> {
    let json = storage.get_meta(key)?;
    Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
}

/// What has work now, `limit` chunks at most: ones that were never tried, and ones not found in a
/// transcript that changed since. Reads through `reader`.
pub(super) fn find(
    storage: &Storage,
    reader: &Storage,
    projects_dir: &Path,
    limit: usize,
    now: DateTime<Utc>,
) -> Result<Due> {
    let (mark, place) = (
        kept::<Mark>(storage, MARK_META_KEY)?,
        kept::<Place>(storage, PLACE_META_KEY)?,
    );
    reader.with_connection(|conn| {
        let latest = embedding_changes::latest_seq(conn)?;
        let kept_place = place.unwrap_or_default();
        let fresh = kept_place.seq <= latest
            && kept_place.looked_at.is_some_and(|at| {
                let age = now.signed_duration_since(at);
                (Duration::zero()..Duration::days(FULL_LOOK_DAYS)).contains(&age)
            });
        let (mut mark, mut place, mark_changed) = match mark {
            Some(mark) if fresh => (mark, kept_place.clone(), false),
            _ => {
                let failed = failed_conversations(conn)?;
                let place = Place {
                    looked_at: Some(now),
                    seq: latest,
                    after: Some(String::new()),
                    conversation: None,
                };
                (Mark { failed }, place, true)
            }
        };
        // Neither kind keeps the other from its turn.
        let ids = never_tried(conn, &mut place, limit.div_ceil(2))?;
        let room = limit.saturating_sub(ids.len());
        let (mut rows, changed) =
            retry_failed(conn, projects_dir, &mut mark, &mut place, room, now)?;
        for id in &ids {
            rows.extend(row(conn, id)?);
        }
        rows.sort_by(|a, b| (&a.conversation_id, &a.id).cmp(&(&b.conversation_id, &b.id)));
        rows.dedup_by(|a, b| a.id == b.id);
        Ok(Due {
            rows,
            mark,
            mark_changed: mark_changed || changed,
            place,
            kept_place,
        })
    })
}

/// Rows of the conversations whose transcript is newer than a failure in it, `room` of them at
/// most and a quarter of that from one conversation. The next pass begins with the conversation
/// after the last one here, and goes on in one of which there is more.
fn retry_failed(
    conn: &Connection,
    projects_dir: &Path,
    mark: &mut Mark,
    place: &mut Place,
    room: usize,
    now: DateTime<Utc>,
) -> Result<(Vec<ProvenanceBackfillRow>, bool)> {
    let last = place.conversation.clone().unwrap_or_default();
    let mut order: Vec<String> = mark.failed.keys().cloned().collect();
    let first = order.partition_point(|conversation| *conversation <= last);
    order.rotate_left(first);
    let (mut rows, mut room, share) = (Vec::new(), room, (room / 4).max(1));
    let mut changed = false;
    for conversation in order {
        if room == 0 {
            break;
        }
        let Some(failed) = mark.failed.get_mut(&conversation) else {
            continue;
        };
        let resting = failed.tried_at.is_some_and(|at| {
            (Duration::zero()..Duration::hours(RETRY_HOURS))
                .contains(&now.signed_duration_since(at))
        });
        let newer =
            |(file, oldest): (&String, &String)| path_is_newer(Path::new(file), Some(oldest));
        if failed.after.is_none() && (resting || !failed.files.iter().any(newer)) {
            continue;
        }
        let (after, slice) = (failed.after.take(), share.min(room));
        let (of_it, more) = without_receipt(conn, &conversation, after.unwrap_or(0), slice)?;
        room -= of_it.len();
        let (again, rest): (Vec<_>, Vec<_>) = of_it
            .into_iter()
            .partition(|row| source_is_newer(projects_dir, row));
        rows.extend(again);
        if more.is_some() {
            failed.after = more;
        } else {
            failed.files = match after {
                Some(after) => failed_up_to(conn, &conversation, after)?,
                None => BTreeMap::new(),
            };
            for row in rest {
                if let Some(at) = &row.failure_observed_at {
                    failed.not_in(file_of(projects_dir, &row), at);
                }
            }
            failed.tried(&conversation, now);
        }
        place.conversation = Some(conversation);
        changed = true;
    }
    Ok((rows, changed))
}

impl Failed {
    fn not_in(&mut self, file: String, at: &str) {
        let oldest = self.files.entry(file).or_insert_with(|| at.to_owned());
        if at < oldest.as_str() {
            *oldest = at.to_owned();
        }
    }
    /// A plan is looked at whenever its file changed: it has no other receipt than the file's.
    fn tried(&mut self, conversation: &str, now: DateTime<Utc>) {
        self.tried_at = (!conversation.starts_with("plan:")).then_some(now);
    }
}

/// A chunk that a pass did not find in its transcript, or a plan's.
pub(super) struct Missing {
    pub(super) conversation: String,
    pub(super) file: String,
    pub(super) at: String,
}

impl Due {
    /// Keep what the pass found out.
    pub(super) fn done(
        mut self,
        storage: &Storage,
        missing: Vec<Missing>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        for chunk in missing {
            let failed = self.mark.failed.entry(chunk.conversation.clone());
            let failed = failed.or_default();
            // One of which there is more is read again at its end, with the dates written now.
            if failed.after.is_none() {
                failed.not_in(chunk.file, &chunk.at);
                // New chunks that are not found do not put off the turn of the ones before them.
                if failed.tried_at.is_none() {
                    failed.tried(&chunk.conversation, now);
                }
            }
            self.mark_changed = true;
        }
        let kept = &mut self.mark.failed;
        kept.retain(|_, failed| !failed.files.is_empty());
        if self.mark_changed {
            storage.set_meta(MARK_META_KEY, &serde_json::to_string(&self.mark)?)?;
        }
        if self.place != self.kept_place {
            storage.set_meta(PLACE_META_KEY, &serde_json::to_string(&self.place)?)?;
        }
        Ok(())
    }
}

/// Every conversation with a receipt that says "not found", and the files it was looked for in.
/// Receipts only: a scan of `provenance_events`.
fn failed_conversations(conn: &Connection) -> Result<BTreeMap<String, Failed>> {
    let mut statement = conn.prepare(
        "SELECT conversation_id, receipt_ref, MIN(observed_at) FROM provenance_events
         WHERE receipt_kind IN ('source_missing', 'source_unparsed', 'source_unmatched',
                                'plan_file', 'unreconstructible')
         GROUP BY conversation_id, receipt_ref",
    )?;
    // Where it was imported from goes before where it was looked for, as in `ROW`.
    let mut imported = conn.prepare(IMPORTED_FROM)?;
    let mut failed: BTreeMap<String, Failed> = BTreeMap::new();
    let mut rows = statement.query([])?;
    while let Some(r) = rows.next()? {
        let (conversation, at): (String, String) = (r.get(0)?, r.get(2)?);
        let file = imported
            .query_row([&conversation], |i| i.get(0))
            .optional()?;
        let Some(file) = file.or(r.get::<_, Option<String>>(1)?) else {
            continue;
        };
        let file = file.split_once("#byte=").map_or(&*file, |(path, _)| path);
        let of_it = failed.entry(conversation).or_default();
        of_it.not_in(file.to_owned(), &at);
    }
    Ok(failed)
}

const IMPORTED_FROM: &str = "SELECT file_path FROM import_state
     WHERE conversation_id = ?1 AND file_path NOT LIKE 'plan:%' ORDER BY file_path LIMIT 1";

/// Up to `limit` chunks without any receipt: from all of them after a full look, over the two
/// indexes on chunk ids, then from the log of changes.
fn never_tried(conn: &Connection, place: &mut Place, limit: usize) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    if let Some(after) = place.after.take() {
        let mut all = conn.prepare(
            "SELECT id FROM chunks c WHERE id > ?1
               AND NOT EXISTS (SELECT 1 FROM chunk_spans s WHERE s.chunk_id = c.id)
             ORDER BY id LIMIT ?2",
        )?;
        let ids = all.query_map(params![after, limit as i64], |r| r.get::<_, String>(0))?;
        found = ids.collect::<rusqlite::Result<_>>()?;
        if found.len() >= limit {
            place.after = found.last().cloned();
            return Ok(found);
        }
    }
    let mut log = conn.prepare(
        "SELECT d.seq, d.id, d.kind = 0
                AND EXISTS (SELECT 1 FROM chunks c WHERE c.id = d.id)
                AND NOT EXISTS (SELECT 1 FROM chunk_spans s WHERE s.chunk_id = d.id)
         FROM embedding_changes d WHERE d.seq > ?1 ORDER BY d.seq LIMIT ?2",
    )?;
    loop {
        let changes: Vec<(i64, String, bool)> = log
            .query_map([place.seq, LOG_SLICE], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        if changes.is_empty() {
            return Ok(found);
        }
        for (seq, id, untried) in changes {
            place.seq = seq;
            if untried {
                found.insert(id);
            }
            if found.len() >= limit {
                return Ok(found);
            }
        }
    }
}

const ROW: &str = "SELECT c.id,c.conversation_id,c.project_name,c.timestamp,c.content,c.source,c.is_sidechain,
       COALESCE((SELECT i.file_path FROM import_state i WHERE i.conversation_id=c.conversation_id AND i.file_path NOT LIKE 'plan:%' ORDER BY i.file_path LIMIT 1),
                (SELECT e.receipt_ref FROM chunk_spans s JOIN provenance_events e USING(event_id) WHERE s.chunk_id=c.id LIMIT 1)),
       (SELECT MIN(e.observed_at) FROM chunk_spans s JOIN provenance_events e USING(event_id) WHERE s.chunk_id=c.id)
     FROM chunks c
     WHERE NOT EXISTS (SELECT 1 FROM chunk_spans s JOIN provenance_events e USING(event_id) WHERE s.chunk_id=c.id AND e.receipt_kind='jsonl')";

fn read(r: &rusqlite::Row) -> rusqlite::Result<ProvenanceBackfillRow> {
    Ok(ProvenanceBackfillRow {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        project_name: r.get(2)?,
        timestamp: r.get(3)?,
        content: r.get(4)?,
        source: r.get(5)?,
        is_sidechain: r.get(6)?,
        source_path: r.get(7)?,
        failure_observed_at: r.get(8)?,
    })
}

fn row(conn: &Connection, id: &str) -> Result<Option<ProvenanceBackfillRow>> {
    let mut statement = conn.prepare_cached(&format!("{ROW} AND c.id = ?1"))?;
    Ok(statement.query_row([id], read).optional()?)
}

/// Up to `limit` chunks of a conversation that no transcript receipt stands for, in the order of
/// the file, and the rowid of the last one when there are more. The index on conversations goes on
/// at a rowid, so a slice reads its own chunks only. The text is read of these only.
fn without_receipt(
    conn: &Connection,
    conversation: &str,
    after: i64,
    limit: usize,
) -> Result<(Vec<ProvenanceBackfillRow>, Option<i64>)> {
    let mut statement = conn.prepare_cached(
        "SELECT c.rowid, c.id FROM chunks c WHERE c.conversation_id = ?1 AND c.rowid > ?2
           AND NOT EXISTS (SELECT 1 FROM chunk_spans s JOIN provenance_events e USING(event_id)
                           WHERE s.chunk_id = c.id AND e.receipt_kind = 'jsonl')
         ORDER BY c.rowid LIMIT ?3",
    )?;
    let of = params![conversation, after, limit as i64 + 1];
    let mut ids: Vec<(i64, String)> = statement
        .query_map(of, |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let more = ids.len() > limit;
    ids.truncate(limit);
    let mut rows = Vec::with_capacity(ids.len());
    for (_, id) in &ids {
        rows.extend(row(conn, id)?);
    }
    let last = ids.last().map(|(rowid, _)| *rowid);
    Ok((rows, last.filter(|_| more)))
}

/// The files and oldest failures of a conversation's chunks up to a rowid: those of the passes
/// before this one, as they stand now.
fn failed_up_to(
    conn: &Connection,
    conversation: &str,
    rowid: i64,
) -> Result<BTreeMap<String, String>> {
    let imported: Option<String> = conn
        .query_row(IMPORTED_FROM, [conversation], |r| r.get(0))
        .optional()?;
    let mut statement = conn.prepare(
        "SELECT e.receipt_ref, MIN(e.observed_at) FROM chunks c
         JOIN chunk_spans s ON s.chunk_id = c.id JOIN provenance_events e USING(event_id)
         WHERE c.conversation_id = ?1 AND c.rowid <= ?2
           AND NOT EXISTS (SELECT 1 FROM chunk_spans t JOIN provenance_events f USING(event_id)
                           WHERE t.chunk_id = c.id AND f.receipt_kind = 'jsonl')
         GROUP BY e.receipt_ref",
    )?;
    let mut failed = Failed::default();
    let mut rows = statement.query(params![conversation, rowid])?;
    while let Some(r) = rows.next()? {
        let Some(file) = imported.clone().or(r.get(0)?) else {
            continue;
        };
        let file = file.split_once("#byte=").map_or(&*file, |(path, _)| path);
        failed.not_in(file.to_owned(), &r.get::<_, String>(1)?);
    }
    Ok(failed.files)
}

/// The transcript a row stands for, as the mark keeps it.
pub(super) fn file_of(projects_dir: &Path, row: &ProvenanceBackfillRow) -> String {
    source_path(projects_dir, row).map_or_else(String::new, |p| p.to_string_lossy().into_owned())
}

#[cfg(test)]
#[path = "provenance_due_tests.rs"]
mod tests;

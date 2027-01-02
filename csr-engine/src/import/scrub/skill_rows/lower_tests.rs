//! Synthetic fixtures only, as in the parent file: every transcript here is
//! written by its test.

use super::*;
use crate::import::scrub::skill_rows::lower::{
    restore, run, LowerBounds, LowerReport, Mode, RestoreReport,
};
use crate::maintenance::MaintenanceLock;

const RECORD_MADE: &str = "SELECT name FROM sqlite_master WHERE name = 'skill_row_repairs'";

/// The maintenance lock the caller of an apply holds, in the lab's own folder.
/// Take it once in a test: a second one would wait for the first.
fn locked(lab: &Lab) -> MaintenanceLock {
    MaintenanceLock::acquire(lab._temp.path()).unwrap()
}

/// One run of the module on the lab's connection, inside `bounds`.
fn run_in(lab: &Lab, bounds: &LowerBounds, mode: Mode<'_>) -> Result<LowerReport> {
    let storage = &lab.storage;
    storage.with_connection(|conn| run(conn, &lab.root, bounds, mode))
}

fn apply(lab: &Lab, lock: &MaintenanceLock) -> LowerReport {
    apply_within(lab, lock, &LowerBounds::default())
}

fn apply_within(lab: &Lab, lock: &MaintenanceLock, bounds: &LowerBounds) -> LowerReport {
    run_in(lab, bounds, Mode::Apply(lock)).unwrap()
}

/// The first column of each row of a query, in the query's order.
fn column<T: rusqlite::types::FromSql>(lab: &Lab, sql: &str) -> Vec<T> {
    let read = |conn: &rusqlite::Connection| -> Result<Vec<T>> {
        let mut statement = conn.prepare(sql)?;
        let rows = statement
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<Vec<T>, _>>()?;
        Ok(rows)
    };
    lab.storage.with_connection(read).unwrap()
}

/// Every event tier and every chunk floor, each in id order.
fn tiers(lab: &Lab) -> (Vec<i64>, Vec<i64>) {
    let events = "SELECT trust_tier FROM provenance_events ORDER BY event_id";
    let floors = "SELECT min_trust FROM chunks ORDER BY id";
    (column(lab, events), column(lab, floors))
}

fn tier_of(lab: &Lab, event: &ProvenanceEvent) -> i64 {
    let id = &event.event_id;
    let sql = format!("SELECT trust_tier FROM provenance_events WHERE event_id = '{id}'");
    column::<i64>(lab, &sql)[0]
}

fn floors_of(lab: &Lab, chunks: &[String]) -> Vec<i64> {
    let floor = |id: &String| {
        let sql = format!("SELECT min_trust FROM chunks WHERE id = '{id}'");
        column::<i64>(lab, &sql)[0]
    };
    chunks.iter().map(floor).collect()
}

/// Every stored event, span and chunk, without the two columns a lowering
/// moves. A lowering leaves all of this as it is.
fn the_rest(lab: &Lab) -> Vec<String> {
    let events = "SELECT event_id || '|' || conversation_id || '|' || message_key || '|' || seq
                      || '|' || channel || '|' || COALESCE(parent_event_id, '') || '|'
                      || receipt_kind || '|' || COALESCE(receipt_ref, '') || '|' || observed_at
                    FROM provenance_events ORDER BY event_id";
    let spans = "SELECT chunk_id || '|' || event_id || '|' || start_char || '|' || end_char
                     || '|' || content_hash
                   FROM chunk_spans ORDER BY 1";
    let chunks = "SELECT id || '|' || conversation_id || '|' || project_name || '|' || content
                      || '|' || COALESCE(tool_result_share, -1) || '|' || is_sidechain
                    FROM chunks ORDER BY id";
    let mut rows: Vec<String> = column(lab, events);
    rows.extend(column::<String>(lab, spans));
    rows.extend(column::<String>(lab, chunks));
    rows
}

fn record_made(lab: &Lab) -> bool {
    !column::<String>(lab, RECORD_MADE).is_empty()
}

/// The record's rows as `event|chunk|prior|applied`, or nothing when no run
/// has made the record.
fn kept(lab: &Lab) -> Vec<String> {
    if !record_made(lab) {
        return Vec::new();
    }
    let rows = "SELECT event_id || '|' || chunk_id || '|' || prior_tier || '|' || applied_tier
                  FROM skill_row_repairs ORDER BY event_id, chunk_id";
    column(lab, rows)
}

/// A restore inside the bounds a run has when it is given none.
fn put_back(lab: &Lab, lock: &MaintenanceLock) -> RestoreReport {
    put_back_within(lab, lock, &LowerBounds::default())
}

/// A restore on the lab's connection, inside `bounds`.
fn put_back_within(lab: &Lab, lock: &MaintenanceLock, bounds: &LowerBounds) -> RestoreReport {
    let storage = &lab.storage;
    let back = storage.with_connection(|conn| restore(conn, bounds, lock));
    back.unwrap()
}

#[test]
fn a_restore_puts_back_what_each_row_held_before() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    // One floor is already under the person's tier, and one is already under
    // the tier the lowering goes to. The first comes back to where it was; the
    // second never moves.
    let sql = "UPDATE chunks SET min_trust = 2 WHERE id = ?1";
    lab.sql(sql, &[stored.chunks[1].as_str()]);
    let sql = "UPDATE chunks SET min_trust = 0 WHERE id = ?1";
    lab.sql(sql, &[stored.chunks[2].as_str()]);
    let (before, rest) = (tiers(&lab), the_rest(&lab));
    let lock = locked(&lab);
    let report = apply(&lab, &lock);
    assert_eq!((report.lowered_events, report.lowered_chunks), (1, 3));
    assert_eq!(floors_of(&lab, &stored.chunks), [1, 1, 0, 1]);

    let back = put_back(&lab, &lock);
    assert_eq!((back.recorded, back.restored_events), (1, 1));
    assert_eq!((back.restored_chunks, back.left_events()), (3, 0));
    assert!(!back.stopped_early);
    assert_eq!(tier_of(&lab, &stored.event), 3);
    assert_eq!(floors_of(&lab, &stored.chunks), [3, 2, 0, 3]);
    assert_eq!((tiers(&lab), the_rest(&lab)), (before, rest));
    assert!(record_made(&lab) && kept(&lab).is_empty());

    // The rows can be lowered again, and a second restore finds no record.
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    assert_eq!(put_back(&lab, &lock).restored_events, 1);
    assert_eq!(put_back(&lab, &lock), RestoreReport::default());
}

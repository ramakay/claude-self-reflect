use super::*;
use crate::storage::witness_ledger::{self, WitnessLedgerRow};

fn open() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::storage::migrations::run(&conn).unwrap();
    conn
}

fn ledger_row(at_oid: &str, stamp: &str) -> WitnessLedgerRow {
    WitnessLedgerRow {
        id: 0,
        project: "proj".into(),
        file: "/repo/src/lib.rs".into(),
        symbol: Some("foo".into()),
        span_start: Some(1),
        span_end: Some(3),
        stamp: stamp.into(),
        tier: "committed".into(),
        at_oid: Some(at_oid.into()),
        source_kind: "backfill".into(),
        source_id: Some(at_oid.into()),
    }
}

// --- v2 epoch floor ----------------------------------------------------

fn set_floor(conn: &Connection, floor: i64) {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![LIVE_FLOOR_META_KEY, floor.to_string()],
    )
    .unwrap();
}

fn raw_event(conn: &Connection, witness_id: i64, verdict: &str, receipt: &str) -> i64 {
    conn.execute(
        "INSERT INTO witness_verdicts
                (witness_id, verdict, successor_witness_id, receipt_oid, observed_head_oid)
             VALUES (?1, ?2, NULL, ?3, ?3)",
        params![witness_id, verdict, receipt],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn witness(conn: &Connection, at_oid: &str, stamp: &str) -> i64 {
    witness_ledger::insert_witness(conn, &ledger_row(at_oid, stamp)).unwrap();
    conn.query_row(
        "SELECT id FROM witness_ledger WHERE at_oid = ?1",
        params![at_oid],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn every_verdict_reader_ignores_events_at_or_below_the_floor() {
    let conn = open();
    let w_old = witness(&conn, "aaa", "b3:1");
    let w_head = witness(&conn, "bbb", "b3:2");
    let old1 = raw_event(&conn, w_old, "anchor_obsolete", "oldrcpt");
    let old2 = raw_event(&conn, w_old, "superseded_by", "oldrcpt2");
    let today = conn
        .query_row("SELECT SUBSTR(datetime('now'), 1, 10)", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();

    // Floor 0: everything is live, every reader sees the events.
    assert!(
        symbol_verdict_state(&conn, "proj", "/repo/src/lib.rs", Some("foo"))
            .unwrap()
            .is_some()
    );
    let pairs = vec![("proj".to_string(), "/repo/src/lib.rs".to_string())];
    assert_eq!(
        symbol_verdict_states_for_files(&conn, &pairs)
            .unwrap()
            .len(),
        1
    );
    let lineages = vec![(
        "proj".to_string(),
        "/repo/src/lib.rs".to_string(),
        "foo".to_string(),
        None,
    )];
    assert_eq!(
        symbol_verdict_states_for_lineages(&conn, &lineages)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(all_demoted_symbols(&conn).unwrap().len(), 1);
    assert_eq!(all_events_with_anchor(&conn).unwrap().len(), 2);
    assert!(last_dream_run(&conn).unwrap().is_some());
    assert_eq!(event_totals_by_verdict(&conn).unwrap(), (1, 1, 0));
    assert_eq!(
        since_then_conclusion(&conn, "proj", "/repo/src/lib.rs", "foo")
            .unwrap()
            .verdict,
        Some(VerdictKind::SupersededBy)
    );
    assert_eq!(day_digest(&conn, &today).unwrap().retired_count, 2);

    // Floor at the newest old event: all of them vanish.
    set_floor(&conn, old2.max(old1));
    assert!(
        symbol_verdict_state(&conn, "proj", "/repo/src/lib.rs", Some("foo"))
            .unwrap()
            .is_none()
    );
    assert!(symbol_verdict_states_for_files(&conn, &pairs)
        .unwrap()
        .is_empty());
    assert!(symbol_verdict_states_for_lineages(&conn, &lineages)
        .unwrap()
        .is_empty());
    assert!(all_demoted_symbols(&conn).unwrap().is_empty());
    assert!(all_events_with_anchor(&conn).unwrap().is_empty());
    assert!(last_dream_run(&conn).unwrap().is_none());
    assert_eq!(event_totals_by_verdict(&conn).unwrap(), (0, 0, 0));
    let since = since_then_conclusion(&conn, "proj", "/repo/src/lib.rs", "foo").unwrap();
    assert_eq!(since.verdict, None);
    assert!(since.witnessed, "the ledger still witnessed it");
    let digest = day_digest(&conn, &today).unwrap();
    assert_eq!(digest.retired_count, 0);
    assert!(digest.receipts.is_empty());

    // A live event above the floor is seen again, and only it.
    let live = raw_event(&conn, w_head, "anchor_obsolete", "livercpt");
    assert!(live > old2);
    assert_eq!(all_events_with_anchor(&conn).unwrap().len(), 1);
    assert_eq!(event_totals_by_verdict(&conn).unwrap(), (1, 0, 0));
    assert_eq!(
        last_dream_run(&conn)
            .unwrap()
            .map(|(oid, _)| oid)
            .as_deref(),
        Some("livercpt")
    );
    assert_eq!(day_digest(&conn, &today).unwrap().retired_count, 1);
}

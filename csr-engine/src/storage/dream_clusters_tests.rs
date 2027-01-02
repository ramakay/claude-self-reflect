use super::*;
use crate::storage::witness_ledger::{self, WitnessLedgerRow};
use crate::storage::witness_verdicts::{self, VerdictKind, WitnessVerdictRow};

fn open() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::storage::migrations::run(&conn).unwrap();
    conn
}

fn insert_episode(conn: &Connection, id: &str, json: &str, timestamp: &str) {
    conn.execute(
        "INSERT INTO reflections (id, content, tags, timestamp) VALUES (?1, ?2, '[]', ?3)",
        params![id, json, timestamp],
    )
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn insert_witness_with_verdict(
    conn: &Connection,
    project: &str,
    file: &str,
    symbol: Option<&str>,
    stamp: &str,
    verdict: VerdictKind,
    receipt_oid: Option<&str>,
    witnessed_at: &str,
) {
    witness_ledger::insert_witness(
        conn,
        &WitnessLedgerRow {
            id: 0,
            project: project.into(),
            file: file.into(),
            symbol: symbol.map(|s| s.to_string()),
            span_start: Some(1),
            span_end: Some(3),
            stamp: stamp.into(),
            tier: "committed".into(),
            at_oid: Some("at-oid".into()),
            source_kind: "backfill".into(),
            source_id: Some(stamp.into()),
        },
    )
    .unwrap();
    let witness_id: i64 = conn
        .query_row(
            "SELECT id FROM witness_ledger WHERE project = ?1 AND file = ?2 AND stamp = ?3",
            params![project, file, stamp],
            |r| r.get(0),
        )
        .unwrap();
    witness_verdicts::insert_verdict_if_changed(
        conn,
        &WitnessVerdictRow {
            witness_id,
            verdict,
            successor_witness_id: None,
            receipt_oid: receipt_oid.map(|s| s.to_string()),
            observed_head_oid: "head".into(),
        },
    )
    .unwrap();
    conn.execute(
        "UPDATE witness_verdicts SET created_at = ?1 WHERE witness_id = ?2",
        params![witnessed_at, witness_id],
    )
    .unwrap();
}

// ---- determinism -------------------------------------------------------------

#[test]
fn order_is_stable_under_shuffled_input() {
    // Same logical corpus, rows inserted in two different orders. Insert
    // order reaches the query through `ORDER BY rowid`, so a comparator
    // that is not a total order would show up here.
    fn seed(conn: &Connection, reversed: bool) {
        let mut episodes: Vec<(&str, String)> = (0..6)
            .map(|i| {
                let id: &str = Box::leak(format!("ep-{i}").into_boxed_str());
                (
                    id,
                    format!(
                        r#"{{"schema":"v2","session_id":"sess-{i}","project":"proj","timestamp":"2026-01-01T00:00:00Z","todos":[{{"content":"fix `sym_{i}` regression","status":"pending"}}]}}"#
                    ),
                )
            })
            .collect();
        if reversed {
            episodes.reverse();
        }
        for (id, json) in &episodes {
            insert_episode(conn, id, json, "2026-01-01T00:00:00Z");
        }
        let mut witnesses: Vec<usize> = (0..6).collect();
        if reversed {
            witnesses.reverse();
        }
        for i in witnesses {
            insert_witness_with_verdict(
                conn,
                "proj",
                &format!("/checkout/src/f{i}.rs"),
                Some(&format!("sym_{i}")),
                &format!("b3:{i}"),
                VerdictKind::SupersededBy,
                Some("oid"),
                "2026-01-05 00:00:00",
            );
        }
    }

    let forward = open();
    seed(&forward, false);
    let reverse = open();
    seed(&reverse, true);

    let a = load_dream_clusters(&forward, None).unwrap();
    let b = load_dream_clusters(&reverse, None).unwrap();
    assert_eq!(a.active.len(), 6, "{:?}", a.active);
    let ids_a: Vec<&str> = a.active.iter().map(|c| c.id.as_str()).collect();
    let ids_b: Vec<&str> = b.active.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids_a, ids_b, "cluster order must not depend on row order");

    // And re-running over the same connection is byte-identical.
    let again = load_dream_clusters(&forward, None).unwrap();
    assert_eq!(a, again);
}

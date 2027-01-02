use super::*;
use crate::storage::Storage;

/// Strand `stale` at a rowid no chunk owns, by the one SQLite path that skips
/// the delete trigger: `INSERT OR REPLACE` on a connection without
/// `recursive_triggers` deletes the old row without firing the delete
/// trigger and gives the new text a new
/// rowid. Returns the stranded rowid.
fn strand(conn: &Connection, id: &str, stale: &str, fresh: &str) -> i64 {
    let replace = "INSERT OR REPLACE INTO chunks
                       (id, conversation_id, project_name, timestamp, content, message_count)
                   VALUES (?1, 'conv-fts', 'project-fts', '2026-08-12T00:00:00Z', ?2, 1)";
    conn.execute(replace, params![id, stale]).unwrap();
    let rowid: i64 = conn
        .query_row("SELECT rowid FROM chunks WHERE id = ?1", [id], |r| r.get(0))
        .unwrap();
    conn.execute_batch("PRAGMA recursive_triggers=OFF").unwrap();
    conn.execute(replace, params![id, fresh]).unwrap();
    conn.execute_batch("PRAGMA recursive_triggers=ON").unwrap();
    rowid
}

fn dangling(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM chunks_fts_docsize d
         WHERE NOT EXISTS (SELECT 1 FROM chunks c WHERE c.rowid = d.id)",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn instances_at(conn: &Connection, rowid: i64) -> i64 {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE temp.t_vocab USING fts5vocab(main, chunks_fts, instance)",
    )
    .unwrap();
    let n = conn
        .query_row(
            "SELECT COUNT(*) FROM temp.t_vocab WHERE doc = ?1",
            [rowid],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute_batch("DROP TABLE temp.t_vocab").unwrap();
    n
}

/// Between verification and the write, something else touched the rowid:
/// the original orphan went and a different text was stranded at the same
/// rowid. Its docsize no longer matches, so the old text is never deleted
/// against it and the new orphan's postings stay whole.
#[test]
fn a_rowid_whose_docsize_changed_after_verification_is_left_alone() {
    let storage = Storage::open_memory().unwrap();
    storage
        .with_connection(|conn| {
            let gone = strand(conn, "gone", "orphaned because text", "live text");
            let schema = chunks_fts_schema(conn)?.unwrap();
            let verified = prepare(conn, &schema, &[gone]);
            conn.execute_batch(SCRATCH)?;
            let verified = verified?;
            assert_eq!(verified.len(), 1);

            conn.execute(
                "INSERT INTO chunks_fts(chunks_fts, rowid, content) VALUES ('delete', ?1, ?2)",
                params![gone, verified[0].text],
            )?;
            conn.execute(
                "INSERT INTO chunks_fts(rowid, content)
                 VALUES (?1, 'another stranded text entirely here now')",
                [gone],
            )?;
            assert_eq!(dangling(conn), 1);

            assert_eq!(delete_verified(conn, &verified)?, 0);
            assert_eq!(dangling(conn), 1);
            assert_eq!(instances_at(conn, gone), 6);
            let matched: i64 = conn.query_row(
                "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH 'entirely'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(matched, gone);
            Ok(())
        })
        .unwrap();
}

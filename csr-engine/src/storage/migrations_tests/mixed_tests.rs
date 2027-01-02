use super::*;

#[test]
fn legacy_fts_upgrade_purges_orphans_and_preserves_live_result_sets() {
    // Break caught: merely changing future writes leaves historical orphan
    // documents in the FTS corpus. Rebuild must derive the new index solely
    // from live chunks, without changing which live ids match.
    let conn = Connection::open_in_memory().unwrap();
    run(&conn).unwrap();
    conn.execute_batch(DROP_CURRENT_FTS).unwrap();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE chunks_fts
                 USING fts5(content, tokenize='porter unicode61');
             INSERT INTO chunks
                 (rowid, id, conversation_id, project_name, timestamp, content, message_count)
             VALUES
                 (10, 'live-a', 'conv-a', 'p', '2026-08-12T00:00:00Z', 'alpha beta', 1),
                 (20, 'live-b', 'conv-b', 'p', '2026-08-12T00:00:00Z', 'beta gamma', 1);
             INSERT INTO chunks_fts(rowid, content) VALUES
                 (10, 'alpha beta'),
                 (20, 'beta gamma'),
                 (99, 'alpha orphanonly'),
                 (100, 'beta stale duplicate');",
    )
    .unwrap();
    let queries = ["alpha", "beta", "gamma", "orphanonly"];
    let before: Vec<_> = queries
        .iter()
        .map(|query| matching_live_ids(&conn, query))
        .collect();
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM chunks_fts_docsize", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        4
    );

    run(&conn).unwrap();

    let after: Vec<_> = queries
        .iter()
        .map(|query| matching_live_ids(&conn, query))
        .collect();
    assert_eq!(
        after, before,
        "migration must preserve every live result set"
    );
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM chunks_fts_docsize", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2,
        "rebuild must index exactly the two live chunks"
    );
    assert!(fts_schema(&conn)
        .to_ascii_lowercase()
        .contains("content='chunks'"));
    assert_eq!(
        fts_migration_state(&conn).unwrap().as_deref(),
        Some(CHUNKS_FTS_COMPLETE),
        "startup must not serve before post-VACUUM FTS verification completes"
    );
}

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

#[cfg(feature = "extended-regression")]
#[test]
fn failed_legacy_fts_upgrade_rolls_back_to_the_searchable_old_index() {
    // Break caught: a non-transactional DROP/CREATE migration can strand a
    // killed or failed upgrade with neither a usable old nor new index.
    let conn = Connection::open_in_memory().unwrap();
    run(&conn).unwrap();
    conn.execute_batch(DROP_CURRENT_FTS).unwrap();
    conn.execute_batch(
        "ALTER TABLE chunks RENAME COLUMN content TO body;
             CREATE VIRTUAL TABLE chunks_fts
                 USING fts5(content, tokenize='porter unicode61');
             INSERT INTO chunks
                 (rowid, id, conversation_id, project_name, timestamp, body, message_count)
             VALUES (10, 'survivor', 'conv', 'p', '2026-08-12T00:00:00Z', 'stillsearchable', 1);
             INSERT INTO chunks_fts(rowid, content) VALUES (10, 'stillsearchable');",
    )
    .unwrap();

    run(&conn).expect_err("missing external content column must fail after the transactional DROP");

    let schema = fts_schema(&conn).to_ascii_lowercase();
    assert!(
        !schema.contains("content='chunks'"),
        "legacy schema must roll back: {schema}"
    );
    assert_eq!(
        matching_live_ids(&conn, "stillsearchable"),
        BTreeSet::from(["survivor".to_string()])
    );
}

#[cfg(feature = "extended-regression")]
#[test]
fn interrupted_post_vacuum_rebuild_is_repaired_before_reopen_returns() {
    // Break caught: after VACUUM, an implicit chunks.rowid may have moved.
    // A durable pending-rebuild marker must force reconstruction before a
    // restarted process can use the index.
    let conn = Connection::open_in_memory().unwrap();
    run(&conn).unwrap();
    conn.execute(
        "INSERT INTO chunks
                 (id, conversation_id, project_name, timestamp, content, message_count)
             VALUES ('restart', 'conv', 'p', '2026-08-12T00:00:00Z', 'restarttoken', 1)",
        [],
    )
    .unwrap();
    let rowid: i64 = conn
        .query_row("SELECT rowid FROM chunks WHERE id = 'restart'", [], |r| {
            r.get(0)
        })
        .unwrap();
    conn.execute(
        "INSERT INTO chunks_fts(chunks_fts, rowid, content)
             VALUES ('delete', ?1, 'restarttoken')",
        [rowid],
    )
    .unwrap();
    assert!(matching_live_ids(&conn, "restarttoken").is_empty());
    set_fts_migration_state(&conn, CHUNKS_FTS_PENDING_REBUILD).unwrap();

    run(&conn).expect("reopen must finish the interrupted rebuild");

    assert_eq!(
        matching_live_ids(&conn, "restarttoken"),
        BTreeSet::from(["restart".to_string()])
    );
    assert_eq!(
        fts_migration_state(&conn).unwrap().as_deref(),
        Some(CHUNKS_FTS_COMPLETE)
    );
}

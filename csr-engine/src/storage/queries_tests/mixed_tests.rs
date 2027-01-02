use super::*;

#[test]
fn unenriched_conversations_match_the_grouped_join_they_replace() {
    let conn = mem();
    // Nine conversations, one with two transcript files, one imported
    // but chunkless, and every enrichment status.
    for conv in 0..9 {
        // Newest chunk day 20 + 7c mod 9: distinct per conversation
        // (no ties to order arbitrarily), not insertion order.
        for (n, day) in [(0, conv), (1, 20 + conv * 7 % 9)] {
            let mut chunk = test_chunk(&format!("c{conv}-{n}"), "content");
            chunk.conversation_id = format!("conv-{conv}");
            chunk.timestamp = format!("2026-08-{:02}T00:00:00Z", 1 + day);
            insert_chunk(&conn, &chunk, &[0.1; 4]).unwrap();
        }
        upsert_import_state_explicit(
            &conn,
            &format!("/p/conv-{conv}.jsonl"),
            &format!("conv-{conv}"),
            2,
            "2026-09-01T00:00:00Z",
        )
        .unwrap();
    }
    upsert_import_state_explicit(&conn, "/p/sub/conv-4.jsonl", "conv-4", 1, "x").unwrap();
    upsert_import_state_explicit(&conn, "/p/empty.jsonl", "empty", 0, "x").unwrap();
    mark_enrichment_completed(&conn, "conv-1", "extracted_v3", "r1").unwrap();
    mark_enrichment_failed(&conn, "conv-2", "extracted_v3", "boom").unwrap();
    mark_enrichment_completed(&conn, "conv-5", "ratification", "r5").unwrap();
    conn.execute(
        "INSERT INTO enrichment_state (conversation_id, enrichment_type, status)
             VALUES ('conv-7', 'extracted_v3', 'unavailable')",
        [],
    )
    .unwrap();

    for kind in ["extracted_v3", "ratification", "ai_narrative"] {
        for limit in [1, 3, 5, 50] {
            let oracle: Vec<(String, String)> = conn
                .prepare(UNENRICHED_ORACLE)
                .unwrap()
                .query_map(params![kind, limit as i64], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let rewritten = get_unenriched_conversations(&conn, kind, limit).unwrap();
            // Dedupe before LIMIT so duplicate paths cannot displace a
            // different conversation from the requested batch size.
            let order = |rows: &[(String, String)]| -> Vec<String> {
                rows.iter().map(|(conv, _)| conv.clone()).collect()
            };
            assert_eq!(order(&rewritten), order(&oracle), "{kind} limit {limit}");
            let mut rows = rewritten.clone();
            let mut expected = oracle.clone();
            rows.sort();
            expected.sort();
            assert_eq!(rows, expected, "{kind} limit {limit}");
        }
    }
    let all = get_unenriched_conversations(&conn, "extracted_v3", 50).unwrap();
    assert!(all
        .iter()
        .all(|(conv, _)| conv != "conv-1" && conv != "conv-7"));
    assert!(
        all.iter().any(|(conv, _)| conv == "conv-2"),
        "failed retries"
    );
    assert!(all.iter().all(|(conv, _)| conv != "empty"), "needs chunks");
    assert_eq!(all.iter().filter(|(conv, _)| conv == "conv-4").count(), 1);
}

#[test]
fn first_chunk_prefixes_matches_the_correlated_query() {
    let conn = mem();
    // (id, conversation, seq): out-of-order numbers, a numbered row inserted
    // after unnumbered ones, an all-unnumbered conversation, a single chunk.
    let rows: [(&str, &str, Option<i64>); 9] = [
        ("a3", "conv-a", Some(3)),
        ("a1", "conv-a", Some(1)),
        ("a2", "conv-a", Some(2)),
        ("b-null-1", "conv-b", None),
        ("b-null-2", "conv-b", None),
        ("c-null", "conv-c", None),
        ("c-num", "conv-c", Some(7)),
        ("d-only", "conv-d", Some(0)),
        ("e-tie-1", "conv-e", Some(5)),
    ];
    for (id, conversation, seq) in rows {
        let mut chunk = test_chunk(id, &format!("opening of {id} with a long enough text"));
        chunk.conversation_id = conversation.into();
        insert_chunk(&conn, &chunk, &[0.1; 4]).unwrap();
        conn.execute("UPDATE chunks SET seq = ?1 WHERE id = ?2", params![seq, id])
            .unwrap();
    }
    let mut chunk = test_chunk("e-tie-2", "second at the same seq");
    chunk.conversation_id = "conv-e".into();
    insert_chunk(&conn, &chunk, &[0.1; 4]).unwrap();
    conn.execute("UPDATE chunks SET seq = 5 WHERE id = 'e-tie-2'", [])
        .unwrap();

    let asked: Vec<String> = [
        "conv-a",
        "conv-b",
        "conv-c",
        "conv-d",
        "conv-e",
        "conv-none",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for prefix_chars in [5usize, 512] {
        let mut got = first_chunk_prefixes(&conn, &asked, prefix_chars).unwrap();
        got.sort();
        assert_eq!(
            got,
            first_chunk_prefixes_oracle(&conn, &asked, prefix_chars)
        );
        assert_eq!(got.len(), 5, "an unknown conversation is absent: {got:?}");
    }
    let got = first_chunk_prefixes(&conn, &asked, 512).unwrap();
    let by_conv: std::collections::HashMap<_, _> = got.into_iter().collect();
    assert!(by_conv["conv-a"].starts_with("opening of a1"));
    assert!(by_conv["conv-b"].starts_with("opening of b-null-1"));
    assert!(by_conv["conv-c"].starts_with("opening of c-num"));
    // A conversation named twice is read once.
    let twice = vec!["conv-a".to_string(), "conv-a".to_string()];
    assert_eq!(first_chunk_prefixes(&conn, &twice, 512).unwrap().len(), 1);
}

use super::*;

#[test]
fn get_chunk_provenance_many_matches_single_row_reads() {
    let conn = mem();
    for (id, author, supersedes) in [
        ("p1", Speaker::User, Some("older".to_string())),
        ("p2", Speaker::Assistant, None),
    ] {
        insert_chunk(&conn, &test_chunk(id, "body"), &[0.0; 4]).unwrap();
        insert_chunk_provenance(
            &conn,
            id,
            &ChunkProvenance {
                author,
                source_conv_id: format!("conv-{id}"),
                supersedes,
            },
        )
        .unwrap();
    }
    insert_chunk(&conn, &test_chunk("p3", "no provenance row"), &[0.0; 4]).unwrap();
    // An unknown author token degrades to ToolResult in both readers.
    conn.execute(
        "UPDATE chunk_provenance SET author = 'martian' WHERE chunk_id = 'p2'",
        [],
    )
    .unwrap();

    let ids = ["p1", "p2", "p3", "missing", "p1"];
    let many = get_chunk_provenance_many(&conn, &ids).unwrap();
    for id in ids {
        assert_eq!(
            many.get(id),
            get_chunk_provenance(&conn, id).unwrap().as_ref(),
            "{id}"
        );
    }
    assert_eq!(many.len(), 2);
    assert_eq!(many["p2"].author, Speaker::ToolResult);
    assert!(get_chunk_provenance_many(&conn, &[]).unwrap().is_empty());
}

use super::*;

#[test]
fn backfill_repoint_dedupe_merges_weight_and_earliest_provenance_into_surviving_row() {
    // MANDATED TEST (Codex round 4 adversarial review, Finding 4): the
    // pre-fix version deleted the stale row on collision and left the
    // surviving (target) row completely untouched — silently discarding
    // whatever the stale row alone carried. This test gives the two
    // colliding rows DISTINCT weight/conv_id/session_id/callee_kind so
    // the merge (not "delete and ignore") is directly observable:
    // weight SUMS (additive, per `add_edge`'s own established
    // semantics), conv_id/session_id keep the EARLIEST-inserted row's
    // own pairing (never split across rows), and callee_kind/evidence
    // are refreshed from the CURRENT fresh extraction on the
    // surviving row regardless of which branch touches it.
    //
    // Codex round 7: content unchanged since recording — same
    // content-identity gate note as the dedupe test above (this test's
    // stale edge now carries its OWN stamped hash, not the src node's).
    let source =
        "function Component() {\n    useEffect(() => {\n        helper();\n    }, []);\n}\n";
    let tmp = tempfile::tempdir().unwrap();
    let file_path = tmp.path().join("a.tsx");
    std::fs::write(&file_path, source).unwrap();
    let file_str = file_path.to_string_lossy().to_string();

    let shadow = Arc::new(Storage::open_memory().unwrap());
    let module_id = crate::extraction::codegraph::node_id("repo", &file_str, "module", &file_str);
    shadow
        .upsert_code_node(&NodeRow {
            id: module_id.clone(),
            repo: "repo".into(),
            project: "proj".into(),
            file: file_str.clone(),
            lang: "tsx".into(),
            kind: "module".into(),
            name: file_str.clone(),
            first_conv_id: "c".into(),
            last_conv_id: "c".into(),
            ..NodeRow::default()
        })
        .unwrap();
    let component_id =
        crate::extraction::codegraph::node_id("repo", &file_str, "function", "Component");
    seed_backfill_node(&shadow, &component_id, &file_str, "Component");
    // Stale row inserted FIRST (smaller `rowid` — "earliest") with its
    // OWN distinct weight/conv/session; target row inserted SECOND.
    // Both carry a deliberately WRONG `callee_kind` ("method") to prove
    // the surviving row's callee_kind is refreshed from the fresh
    // extraction (a real "direct" call), not merely preserved from
    // either historical row.
    shadow
        .replace_code_file_edges(
            "proj",
            &file_str,
            &[
                EdgeRow {
                    src_id: module_id.clone(),
                    dst_id: "name:helper".into(),
                    kind: "calls".into(),
                    src_file: file_str.clone(),
                    resolved: 0,
                    weight: 3.0,
                    conv_id: "conv-old".into(),
                    session_id: "sess-old".into(),
                    callee_kind: "method".into(),
                    src_content_hash: crate::extraction::codegraph::body_hash(source),
                    ..EdgeRow::default()
                },
                EdgeRow {
                    src_id: component_id.clone(),
                    dst_id: "name:helper".into(),
                    kind: "calls".into(),
                    src_file: file_str.clone(),
                    resolved: 0,
                    weight: 5.0,
                    conv_id: "conv-new".into(),
                    session_id: "sess-new".into(),
                    callee_kind: "method".into(),
                    ..EdgeRow::default()
                },
            ],
        )
        .unwrap();

    backfill_wcr_witnesses(&shadow).expect("must not abort on collision");

    let (surviving_count, weight, conv_id, session_id, callee_kind): (
        i64,
        f64,
        String,
        String,
        String,
    ) = shadow
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*), MAX(weight), MAX(conv_id), MAX(session_id), MAX(callee_kind)
                     FROM code_edges WHERE src_id = ?1 AND dst_id = 'name:helper'",
                [&component_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(surviving_count, 1, "exactly one surviving row");
    assert_eq!(
        weight, 8.0,
        "weight must SUM (3.0 stale + 5.0 target), not be discarded"
    );
    assert_eq!(
        conv_id, "conv-old",
        "conv_id/session_id pairing from the EARLIEST-inserted (stale) row must survive"
    );
    assert_eq!(session_id, "sess-old");
    assert_eq!(
        callee_kind, "direct",
        "callee_kind must be refreshed from the CURRENT fresh extraction on the surviving row"
    );

    let stale_row_count: i64 = shadow
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM code_edges WHERE src_id = ?1 AND dst_id = 'name:helper'",
                [&module_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(
        stale_row_count, 0,
        "the stale row is deleted after its data is merged"
    );
}

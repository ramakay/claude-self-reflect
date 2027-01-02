use super::*;

// ─── attribution-skewed re-point (Codex round 3 adversarial review) ───

#[test]
fn backfill_repoints_closure_call_from_stale_module_src_instead_of_drifting() {
    // MANDATED REGRESSION TEST (Codex round 3): an UNCHANGED closure-
    // nested call whose historical edge carries the OLD module-src
    // attribution (pre-commit-92179d1 behavior, when a closure-nested
    // call fell back to the synthetic module node rather than walking
    // out to its enclosing named def) must be RE-POINTED to the fresh,
    // correctly-attributed def-node src — never drift-classified. The
    // call site itself never changed; only the RULE deciding which
    // node "owns" it did. Before this fix, `can_drift` would have been
    // satisfied here (def_names non-empty, parse_clean, and
    // `src_name == src_file` since the stale edge's own src IS the
    // module node) and the edge would wrongly drift, manufacturing
    // gate credit while silently discarding the call/import site.
    //
    // Codex round 7 adversarial review: re-pointing now additionally
    // requires the historical EDGE's own stamped `src_content_hash` to
    // equal the fresh re-parse's whole-file hash — i.e. this file's
    // content must be PROVABLY UNCHANGED since the edge was recorded,
    // proven from the edge's own stamp, never the src node's mutable
    // `body_hash` (round 6's refuted mechanism — see
    // `historical_src_content_unchanged`'s doc comment). This is exactly
    // that positive case: `source` below is BOTH what's on disk AND what
    // the historical edge's stamp was computed from, so the gate must
    // pass and this MANDATED regression must stay green.
    let source =
        "function Component() {\n    useEffect(() => {\n        helper();\n    }, []);\n}\n";
    let tmp = tempfile::tempdir().unwrap();
    let file_path = tmp.path().join("a.tsx");
    std::fs::write(&file_path, source).unwrap();
    let file_str = file_path.to_string_lossy().to_string();

    let shadow = Arc::new(Storage::open_memory().unwrap());
    // OLD (pre-92179d1) attribution: the historical edge's src is the
    // MODULE node, not `Component` — exactly the shape 1480 live-corpus
    // edges carry per the truth-pass finding.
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
    // The `Component` FUNCTION node itself — unaffected by the
    // closure-attribution rule this finding is about (node creation
    // never depended on `nearest_def_node`'s edge-src walk), so it was
    // ALREADY correctly present in the live DB from whenever this file
    // was last extracted, same as `module_id` above. Codex round 3: the
    // re-point target MUST be resolved against this REAL, disk-verified
    // shadow id — never the throwaway fresh-fragment id
    // `extract_graph_fragment_for_file`'s OWN `repo = ""` backfill call
    // computes internally (see `shadow_name_to_id`'s doc comment) —
    // omitting this node from the shadow is exactly what would have
    // hidden the id-mismatch bug this test now guards against.
    let component_id =
        crate::extraction::codegraph::node_id("repo", &file_str, "function", "Component");
    shadow
        .upsert_code_node(&NodeRow {
            id: component_id.clone(),
            repo: "repo".into(),
            project: "proj".into(),
            file: file_str.clone(),
            lang: "tsx".into(),
            kind: "function".into(),
            name: "Component".into(),
            first_conv_id: "c".into(),
            last_conv_id: "c".into(),
            ..NodeRow::default()
        })
        .unwrap();
    shadow
        .replace_code_file_edges(
            "proj",
            &file_str,
            &[EdgeRow {
                src_id: module_id.clone(),
                dst_id: "name:helper".into(),
                kind: "calls".into(),
                src_file: file_str.clone(),
                resolved: 0,
                weight: 1.0,
                callee_kind: "direct".into(),
                // Content-identity gate (Codex round 7): the historical
                // EDGE's own stamped hash must match `source`'s hash —
                // same content, computed the same way `extract_inner`
                // stamps every edge (`body_hash(source)`, the
                // WHOLE-FILE text).
                src_content_hash: crate::extraction::codegraph::body_hash(source),
                ..EdgeRow::default()
            }],
        )
        .unwrap();

    let (files, edges) = backfill_wcr_witnesses(&shadow).unwrap();
    assert_eq!(files, 1, "the on-disk file was re-extracted");
    assert_eq!(
        edges, 1,
        "a re-pointed edge counts as updated, same as a matched one"
    );

    // The stale (module_id, "name:helper") row must be GONE — re-pointed
    // in place, never left behind as a duplicate or a drifted ghost.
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
        "re-pointing must move the edge, not leave a stale module-src copy behind"
    );

    // Re-pointed to the REAL `Component` node already present in this
    // shadow's `code_nodes` (seeded above) — resolved via
    // `shadow_name_to_id`, never via the fresh fragment's own id.
    let (boundary, resolved, callee_kind, dst_id): (String, i64, String, String) = shadow
        .with_connection(|conn| {
            conn.query_row(
                "SELECT boundary, resolved, callee_kind, dst_id FROM code_edges
                     WHERE src_id = ?1 AND kind = 'calls'",
                [&component_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(
        boundary, "",
        "re-pointed edge is NOT drifted — it stays in the normal pending pool for the resolver"
    );
    assert_eq!(resolved, 0, "re-pointing never binds by itself");
    assert_eq!(
        callee_kind, "direct",
        "re-pointed edge's evidence is refreshed from the fresh edge"
    );
    assert_eq!(dst_id, "name:helper", "dst_id stays the placeholder");
}

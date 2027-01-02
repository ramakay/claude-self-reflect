use super::*;

#[test]
fn coedit_binds_on_strict_margin_and_refuses_without_it() {
    let conn = mem();
    // "bar": binds — x.rs shares 2 sessions with z.rs, y.rs shares 0.
    // 2 >= 2 and 2 >= 2*0 -> binds.
    upsert_node(&conn, &def("bar_x", "x.rs", "bar")).unwrap();
    upsert_node(&conn, &def("bar_y", "y.rs", "bar")).unwrap();
    upsert_node(&conn, &def("foo", "z.rs", "foo")).unwrap();
    codegraph::replace_file_edges(&conn, "proj", "z.rs", &[call_edge("foo", "bar", "z.rs")])
        .unwrap();
    for s in ["s1", "s2"] {
        insert_evolution(&conn, s, "z.rs");
        insert_evolution(&conn, s, "x.rs");
    }

    // "baz": refuses — x2.rs shares 3 sessions with z2.rs, y2.rs shares 2.
    // 3 >= 2 but 3 >= 2*2=4 is false -> must not guess.
    upsert_node(&conn, &def("baz_x", "x2.rs", "baz")).unwrap();
    upsert_node(&conn, &def("baz_y", "y2.rs", "baz")).unwrap();
    upsert_node(&conn, &def("foo2", "z2.rs", "foo2")).unwrap();
    codegraph::replace_file_edges(&conn, "proj", "z2.rs", &[call_edge("foo2", "baz", "z2.rs")])
        .unwrap();
    for s in ["t1", "t2", "t3"] {
        insert_evolution(&conn, s, "z2.rs");
        insert_evolution(&conn, s, "x2.rs");
    }
    for s in ["t1", "t2"] {
        insert_evolution(&conn, s, "y2.rs");
    }

    let stats = resolve_edges(&conn, "proj", &|_: &str| true).unwrap();

    let (bar_dst, bar_evidence): (String, String) = conn
        .query_row(
            "SELECT dst_id, evidence FROM code_edges WHERE src_id = 'foo' AND kind = 'calls'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        bar_dst, "bar_x",
        "2-vs-0 margin binds to the co-edited file"
    );
    assert_eq!(bar_evidence, "coedit:2");

    let (baz_resolved, baz_dst): (i64, String) = conn
        .query_row(
            "SELECT resolved, dst_id FROM code_edges WHERE src_id = 'foo2' AND kind = 'calls'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(baz_resolved, 0, "3-vs-2 margin (< 2x) must not guess");
    assert_eq!(baz_dst, "name:baz");

    assert_eq!(stats.ambiguous_remaining, 1, "only baz stays ambiguous");
}

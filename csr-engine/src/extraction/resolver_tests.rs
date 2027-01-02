use super::*;
use crate::storage::codegraph::{self, upsert_node, EdgeRow, NodeRow};
use crate::storage::migrations;

fn mem() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    migrations::run(&conn).unwrap();
    conn
}

fn def(id: &str, file: &str, name: &str) -> NodeRow {
    NodeRow {
        id: id.into(),
        repo: "r".into(),
        project: "proj".into(),
        file: file.into(),
        lang: "rust".into(),
        kind: "function".into(),
        name: name.into(),
        first_conv_id: "c".into(),
        last_conv_id: "c".into(),
        ..NodeRow::default()
    }
}

fn call_edge(src: &str, name: &str, file: &str) -> EdgeRow {
    EdgeRow {
        src_id: src.into(),
        dst_id: format!("name:{name}"),
        kind: "calls".into(),
        src_file: file.into(),
        resolved: 0,
        weight: 1.0,
        ..EdgeRow::default()
    }
}

fn insert_evolution(conn: &Connection, session_id: &str, file_path: &str) {
    conn.execute(
        "INSERT INTO code_evolution (id, session_id, file_path) VALUES (?1, ?2, ?3)",
        params![format!("{session_id}:{file_path}"), session_id, file_path],
    )
    .unwrap();
}

/// A graph that exercises every kind of verdict: same-file and unique-def
/// binds, a co-edit-broken ambiguity, an unbreakable one, an unexplained
/// name, and an edge whose source file is gone.
fn mixed_graph(conn: &Connection) {
    for (id, file, name) in [
        ("foo", "a.rs", "foo"),
        ("bar", "a.rs", "bar"),
        ("baz", "b.rs", "baz"),
        ("dup_x", "x.rs", "dup"),
        ("dup_y", "y.rs", "dup"),
        ("twin_x", "x.rs", "twin"),
        ("twin_y", "y.rs", "twin"),
        ("caller", "z.rs", "caller"),
        ("ghost", "gone.rs", "ghost"),
    ] {
        upsert_node(conn, &def(id, file, name)).unwrap();
    }
    codegraph::replace_file_edges(
        conn,
        "proj",
        "a.rs",
        &[
            call_edge("foo", "bar", "a.rs"),
            call_edge("foo", "baz", "a.rs"),
        ],
    )
    .unwrap();
    codegraph::replace_file_edges(
        conn,
        "proj",
        "z.rs",
        &[
            call_edge("caller", "dup", "z.rs"),
            call_edge("caller", "twin", "z.rs"),
            call_edge("caller", "mystery", "z.rs"),
        ],
    )
    .unwrap();
    codegraph::replace_file_edges(
        conn,
        "proj",
        "gone.rs",
        &[call_edge("ghost", "mystery", "gone.rs")],
    )
    .unwrap();
    // z.rs and x.rs were edited together twice; y.rs never.
    for session in ["s1", "s2"] {
        insert_evolution(conn, session, "z.rs");
        insert_evolution(conn, session, "x.rs");
    }
}

fn edge_dump(conn: &Connection) -> Vec<(String, String, String, i64, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT src_id, dst_id, kind, resolved, boundary, evidence FROM code_edges
                 ORDER BY src_id, dst_id, kind",
        )
        .unwrap();
    stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })
    .unwrap()
    .map(|r| r.unwrap())
    .collect()
}

#[path = "resolver_tests/tier_tests.rs"]
mod tier_tests;

#[path = "resolver_tests/chain_tests.rs"]
mod chain_tests;

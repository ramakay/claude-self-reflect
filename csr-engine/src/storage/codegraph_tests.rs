use super::*;

fn gen_of(conn: &Connection, key: &str) -> i64 {
    gen_row(conn, key).unwrap()
}

fn fresh_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::storage::migrations::run(&conn).unwrap();
    conn
}

fn plain_node(conn: &Connection, id: &str, project: &str, file: &str) {
    conn.execute(
        "INSERT INTO code_nodes (id, project, file, kind, name) VALUES (?1, ?2, ?3, 'function', ?1)",
        params![id, project, file],
    )
    .unwrap();
}

fn evolution(conn: &Connection, id: &str, file: &str) {
    conn.execute(
        "INSERT INTO code_evolution (id, session_id, project_name, file_path) VALUES (?1, 's', 'label', ?2)",
        params![id, file],
    )
    .unwrap();
}

/// A database on the first trigger revision (every project bumped by a
/// co-edit row or a dangling edge) gets the new bodies once, and its
/// dangling edges are deleted.
#[test]
fn a_database_on_the_old_triggers_is_upgraded_once() {
    let conn = fresh_db();
    let bump_all = "INSERT INTO code_graph_project_gen (project, gen) VALUES ('*', 1) \
                        ON CONFLICT(project) DO UPDATE SET gen = gen + 1;";
    for (name, event, table) in [
        ("code_evolution_gen_ai", "INSERT", "code_evolution"),
        ("code_edges_gen_ai", "INSERT", "code_edges"),
    ] {
        conn.execute_batch(&format!(
            "DROP TRIGGER {name}; CREATE TRIGGER {name} AFTER {event} ON {table} BEGIN {bump_all} END;"
        ))
        .unwrap();
    }
    conn.execute("DELETE FROM meta WHERE key = 'graph_gen_triggers_rev'", [])
        .unwrap();
    plain_node(&conn, "n1", "p", "a.rs");
    conn.execute(
        "INSERT INTO code_edges (src_id, dst_id, kind, src_file) VALUES ('ghost', 'name:x', 'calls', 'g.rs')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO code_edges (src_id, dst_id, kind, src_file) VALUES ('n1', 'name:x', 'calls', 'a.rs')",
        [],
    )
    .unwrap();
    let star_old = gen_of(&conn, "*");
    assert!(star_old > 0, "the old trigger bumps every project");

    crate::storage::migrations::run(&conn).unwrap();
    let edges: i64 = conn
        .query_row("SELECT COUNT(*) FROM code_edges", [], |r| r.get(0))
        .unwrap();
    assert_eq!(edges, 1, "the dangling edge is gone, the live one stays");
    evolution(&conn, "e1", "/r/unrelated.rs");
    conn.execute(
        "INSERT INTO code_edges (src_id, dst_id, kind, src_file) VALUES ('ghost', 'name:y', 'calls', 'g.rs')",
        [],
    )
    .unwrap();
    assert_eq!(
        gen_of(&conn, "*"),
        star_old,
        "the new triggers bump no every-project row"
    );

    // A second open changes nothing.
    let before = gen_of(&conn, "p");
    crate::storage::migrations::run(&conn).unwrap();
    assert_eq!(gen_of(&conn, "p"), before);
    let edges: i64 = conn
        .query_row("SELECT COUNT(*) FROM code_edges", [], |r| r.get(0))
        .unwrap();
    assert_eq!(edges, 2, "an up-to-date database is not swept again");
}

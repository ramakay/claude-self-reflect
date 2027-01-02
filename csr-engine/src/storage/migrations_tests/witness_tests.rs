use super::*;

#[test]
fn worktree_backfill_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main2");
    // Path must contain `/.claude/worktrees/` so the migration LIKE filter matches.
    let wt = tmp.path().join(".claude").join("worktrees").join("wt2");
    std::fs::create_dir_all(main.join("src")).unwrap();
    std::fs::create_dir_all(main.join(".git").join("worktrees").join("wt2")).unwrap();
    std::fs::create_dir_all(wt.join("src")).unwrap();

    let main_file = main.join("src").join("b.rs");
    std::fs::write(&main_file, "fn b() {}").unwrap();
    let gitdir_line = format!("gitdir: {}/.git/worktrees/wt2\n", main.display());
    std::fs::write(wt.join(".git"), gitdir_line).unwrap();

    let wt_file = wt.join("src").join("b.rs").to_string_lossy().to_string();

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    run(&conn).expect("first migrations::run");

    conn.execute(
        "INSERT INTO code_evolution (id, session_id, project_name, file_path, language, tool_name) \
             VALUES ('evo_2', 'sess', 'proj', ?1, 'rust', 'Write')",
        rusqlite::params![wt_file],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO code_nodes (id, repo, project, file, kind, name) \
             VALUES ('node_2', 'repo', 'proj', ?1, 'function', 'bar')",
        rusqlite::params![wt_file],
    )
    .unwrap();

    backfill_worktree_paths(&conn).unwrap();

    let count_evo_1: i64 = conn
        .query_row("SELECT COUNT(*) FROM code_evolution", [], |r| r.get(0))
        .unwrap();
    let count_nodes_1: i64 = conn
        .query_row("SELECT COUNT(*) FROM code_nodes", [], |r| r.get(0))
        .unwrap();
    let evo_path_1: String = conn
        .query_row(
            "SELECT file_path FROM code_evolution WHERE id = 'evo_2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let node_path_1: String = conn
        .query_row("SELECT file FROM code_nodes WHERE id = 'node_2'", [], |r| {
            r.get(0)
        })
        .unwrap();

    // Idempotence alone would also pass if the migration did nothing.
    assert_eq!(
        evo_path_1,
        main_file.canonicalize().unwrap().to_string_lossy()
    );
    assert_eq!(node_path_1, wt_file, "code nodes stay in their worktree");

    // Second pass, direct call (bypassing the one-shot `meta` gate on purpose,
    // to prove the underlying rewrite logic itself is idempotent).
    backfill_worktree_paths(&conn).unwrap();

    let count_evo_2: i64 = conn
        .query_row("SELECT COUNT(*) FROM code_evolution", [], |r| r.get(0))
        .unwrap();
    let count_nodes_2: i64 = conn
        .query_row("SELECT COUNT(*) FROM code_nodes", [], |r| r.get(0))
        .unwrap();
    let evo_path_2: String = conn
        .query_row(
            "SELECT file_path FROM code_evolution WHERE id = 'evo_2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let node_path_2: String = conn
        .query_row("SELECT file FROM code_nodes WHERE id = 'node_2'", [], |r| {
            r.get(0)
        })
        .unwrap();

    assert_eq!(
        count_evo_1, count_evo_2,
        "row count must be stable across repeated backfill passes"
    );
    assert_eq!(
        count_nodes_1, count_nodes_2,
        "row count must be stable across repeated backfill passes"
    );
    assert_eq!(
        evo_path_1, evo_path_2,
        "path must be stable across repeated backfill passes"
    );
    assert_eq!(
        node_path_1, node_path_2,
        "path must be stable across repeated backfill passes"
    );
}

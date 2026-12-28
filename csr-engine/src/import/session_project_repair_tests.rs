use super::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::super::{import_rollout, parse_rollout, RolloutFile};
use crate::embeddings::EmbeddingEngine;
use crate::engine::Engine;
use crate::import::{generate_chunk_id, ConversationChunk};
use crate::search::cross_project::resolve_verified_default_scope_project_at_root;
use crate::search::SearchEngine;

fn meta_line(id: &str, cwd: Option<&str>) -> String {
    let mut payload = serde_json::json!({ "id": id });
    if let Some(cwd) = cwd {
        payload["cwd"] = serde_json::json!(cwd);
    }
    serde_json::json!({"timestamp":"2026-08-06T12:00:00Z","type":"session_meta","payload":payload})
        .to_string()
}

fn user_line(i: usize) -> String {
    serde_json::json!({"timestamp":"2026-08-06T12:00:01Z","type":"response_item","payload":{
        "type":"message","id":format!("u{i}"),"role":"user",
        "content":[{"type":"input_text","text":format!("Check build failure number {i}")}]}})
    .to_string()
}

fn rollout(path: &Path, id: &str, cwd: Option<&str>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("{}\n{}\n", meta_line(id, cwd), user_line(0))).unwrap();
}

/// Rows as a build that used the last part of the folder left them.
fn stored(storage: &Storage, conversation: &str, project: &str, source: &str, rows: usize) {
    for seq in 0..rows {
        let chunk = ConversationChunk {
            id: generate_chunk_id(conversation, seq),
            conversation_id: conversation.to_string(),
            project_name: project.to_string(),
            timestamp: "2026-08-06T12:00:00Z".to_string(),
            content: format!("zebrafish passage {conversation} {seq}"),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq,
            is_sidechain: false,
        };
        storage
            .insert_chunk_with_source(&chunk, &[0.0; 384], source)
            .unwrap();
    }
}

fn recorded(storage: &Storage, path: &Path, conversation: &str) {
    storage
        .upsert_import_state_explicit(&path.to_string_lossy(), conversation, 1, "m")
        .unwrap();
}

fn projects_of(storage: &Storage, conversation: &str) -> Vec<(String, usize)> {
    storage
        .with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT project_name, count(*) FROM chunks WHERE conversation_id=?1
                 GROUP BY 1 ORDER BY 1",
            )?;
            let rows = stmt
                .query_map([conversation], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap()
}

fn one(project: &str, rows: usize) -> Vec<(String, usize)> {
    vec![(project.to_string(), rows)]
}

fn count(storage: &Storage, sql: &str) -> i64 {
    storage
        .with_connection(|conn| Ok(conn.query_row(sql, [], |r| r.get(0))?))
        .unwrap()
}

#[test]
fn a_codex_session_and_a_search_from_its_folder_meet() {
    let root = tempfile::tempdir().unwrap();
    for (folder, project) in [
        ("/Users/n/projects/repo", "repo"),
        ("/Users/n/projects/repo/csr-engine", "repo"),
        ("/Users/n/projects/repo/.testbed/feat/10.1.6-x", "repo"),
        ("/Users/n/build/handed", "handed"),
    ] {
        let path = root.path().join("rollout-meet.jsonl");
        rollout(&path, "meet", Some(folder));
        let filed = parse_rollout(&path).unwrap().unwrap().project_name;
        assert_eq!(filed, project, "{folder}");
        let scope = resolve_verified_default_scope_project_at_root(
            folder,
            std::slice::from_ref(&filed),
            root.path(),
        );
        assert_eq!(scope, Some(filed), "{folder}");
    }
    let path = root.path().join("rollout-nofolder.jsonl");
    rollout(&path, "nofolder", None);
    assert_eq!(
        parse_rollout(&path).unwrap().unwrap().project_name,
        "_unscoped"
    );
}

#[test]
fn appended_lines_move_the_conversation_without_embedding_old_text_again() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rollout-append.jsonl");
    let mut lines = vec![meta_line("append", Some("/Users/n/projects/repo/sub"))];
    lines.extend((0..3).map(user_line));
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = Engine::from_parts(
        storage.clone(),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(tokio::sync::RwLock::new(SearchEngine::new(64))),
        root.path().to_path_buf(),
    );
    let import = |lines: &[String]| {
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let file = RolloutFile {
            path: path.clone(),
            mtime: lines.len().to_string(),
        };
        import_rollout(&engine, &file, &mut |_| {})
            .unwrap()
            .unwrap();
    };
    import(&lines);
    assert_eq!(projects_of(&storage, "codex:append"), one("repo", 3));
    storage
        .with_connection(|c| {
            c.execute("UPDATE chunks SET project_name='sub'", [])?;
            c.execute_batch(
                "CREATE TEMP TABLE embed_writes(id TEXT);
                 CREATE TEMP TRIGGER after_vector AFTER INSERT ON chunk_embeddings
                 BEGIN INSERT INTO embed_writes VALUES(NEW.chunk_id); END;
                 CREATE TEMP TRIGGER after_rewrite AFTER UPDATE ON chunk_embeddings
                 BEGIN INSERT INTO embed_writes VALUES(NEW.chunk_id); END;",
            )?;
            Ok(())
        })
        .unwrap();
    lines.push(user_line(3));
    import(&lines);
    assert_eq!(projects_of(&storage, "codex:append"), one("repo", 4));
    assert_eq!(count(&storage, "SELECT count(*) FROM embed_writes"), 1);
}

#[test]
fn repair_moves_known_folders_once_and_leaves_every_unknown_one() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join(".codex");
    let day = home.join("sessions/2026/08/06");
    let file = |name: &str| day.join(format!("rollout-{name}.jsonl"));
    let storage = Storage::open_memory().unwrap();
    let folder = Some("/Users/n/projects/repo/sub");
    let codex = |name: &str| format!("codex:{name}");
    for name in [
        "plain", "zst", "archived", "gone", "nofolder", "other", "two",
    ] {
        stored(&storage, &codex(name), "sub", "codex_rollout", 2);
        recorded(&storage, &file(name), &codex(name));
    }
    rollout(&file("plain"), "plain", folder);
    rollout(&file("zst"), "zst", folder);
    let packed = zstd::encode_all(&std::fs::read(file("zst")).unwrap()[..], 1).unwrap();
    std::fs::write(day.join("rollout-zst.jsonl.zst"), packed).unwrap();
    std::fs::remove_file(file("zst")).unwrap();
    rollout(
        &home.join("archived_sessions/rollout-archived.jsonl"),
        "archived",
        folder,
    );
    rollout(&file("nofolder"), "nofolder", None);
    rollout(&file("other"), "someone-else", folder);
    rollout(&file("two"), "two", folder);
    let second: PathBuf = day.join("rollout-two-again.jsonl");
    rollout(&second, "two", Some("/Users/n/projects/elsewhere"));
    recorded(&storage, &second, "codex:two");

    stored(&storage, "agy:known", "sub", "agy_conversation", 2);
    stored(&storage, "agy:unknown", "sub", "agy_conversation", 2);
    storage
        .set_meta("agent_workspace:agy:known", "/Users/n/projects/repo/sub")
        .unwrap();
    stored(&storage, "claude-session", "sub", "conversation", 2);

    let vectors_logged = count(
        &storage,
        "SELECT coalesce(max(seq),0) FROM embedding_changes",
    );
    let first = whole_pass(&storage);
    assert_eq!(
        first,
        Stats {
            conversations_moved: 4,
            rows_moved: 8,
            unknown_folder: 4,
        }
    );
    for moved in ["codex:plain", "codex:zst", "codex:archived", "agy:known"] {
        assert_eq!(projects_of(&storage, moved), one("repo", 2), "{moved}");
    }
    for left in [
        "codex:gone",
        "codex:nofolder",
        "codex:other",
        "codex:two",
        "agy:unknown",
        "claude-session",
    ] {
        assert_eq!(projects_of(&storage, left), one("sub", 2), "{left}");
    }
    assert_eq!(
        count(
            &storage,
            "SELECT coalesce(max(seq),0) FROM embedding_changes"
        ),
        vectors_logged
    );
    assert_eq!(
        count(
            &storage,
            "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'zebrafish'"
        ),
        20
    );

    // Nothing is left to move, with the done mark or without it.
    assert_eq!(whole_pass(&storage).rows_moved, 0);
    storage
        .with_connection(|c| {
            c.execute("DELETE FROM meta WHERE key=?1", [DONE_KEY])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(whole_pass(&storage).rows_moved, 0);
}

fn whole_pass(storage: &Storage) -> Stats {
    let mut pass = Pass::default();
    assert!(pass.run(storage, true, &mut || false).unwrap());
    pass.stats
}

/// A store with one Codex conversation of `rows` rows filed under `sub`, whose
/// rollout names `repo/sub`.
fn misfiled(root: &Path, name: &str, rows: usize) -> (Storage, PathBuf, String) {
    let storage = Storage::open_memory().unwrap();
    let path = root.join(format!("sessions/rollout-{name}.jsonl"));
    rollout(&path, name, Some("/Users/n/projects/repo/sub"));
    let conversation = format!("codex:{name}");
    stored(&storage, &conversation, "sub", CODEX, rows);
    recorded(&storage, &path, &conversation);
    (storage, path, conversation)
}

#[test]
fn a_half_moved_session_finishes_after_its_rollout_is_deleted() {
    let root = tempfile::tempdir().unwrap();
    let (storage, path, conversation) = misfiled(root.path(), "half", 1201);
    // `stop` is asked after a batch, so this run moves one.
    assert!(!Pass::default().run(&storage, true, &mut || true).unwrap());
    assert_eq!(projects_of(&storage, &conversation).len(), 2);
    std::fs::remove_file(path).unwrap();
    // A new process: nothing but the store knows where the rows were going.
    whole_pass(&storage);
    assert_eq!(projects_of(&storage, &conversation), one("repo", 1201));
    assert_eq!(
        count(
            &storage,
            "SELECT count(*) FROM meta WHERE key LIKE 'session_project_move:%'"
        ),
        0
    );
}

#[test]
fn a_session_an_older_build_imports_after_the_pass_is_filed_again() {
    let root = tempfile::tempdir().unwrap();
    let (storage, path, conversation) = misfiled(root.path(), "old", 2);
    whole_pass(&storage);
    // The older build rewrites its rows and its import row under its own name.
    stored(&storage, &conversation, "sub", CODEX, 3);
    recorded(&storage, &path, &conversation);
    whole_pass(&storage);
    assert_eq!(projects_of(&storage, &conversation), one("repo", 3));
    // A session not imported since the pass is not read again.
    storage
        .with_connection(|c| {
            c.execute(
                "UPDATE import_state SET imported_at = datetime('now', '-1 hour')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(rollouts_to_check(&storage).unwrap().is_empty());
}

#[test]
fn without_codex_import_only_agy_sessions_are_filed() {
    let root = tempfile::tempdir().unwrap();
    let (storage, _, conversation) = misfiled(root.path(), "off", 2);
    stored(&storage, "agy:a", "sub", AGY, 2);
    storage
        .set_meta("agent_workspace:agy:a", "/Users/n/projects/repo/sub")
        .unwrap();
    let mut pass = Pass::default();
    assert!(pass.run(&storage, false, &mut || false).unwrap());
    assert_eq!(projects_of(&storage, "agy:a"), one("repo", 2));
    assert_eq!(projects_of(&storage, &conversation), one("sub", 2));
    assert!(storage.get_meta(DONE_KEY).unwrap().is_none());
}

#[test]
fn a_folder_before_another_sessions_id_does_not_name_this_session() {
    let root = tempfile::tempdir().unwrap();
    let (storage, path, conversation) = misfiled(root.path(), "a", 2);
    let turn = serde_json::json!({"type":"turn_context",
        "payload":{"cwd":"/Users/n/projects/b/sub"}});
    std::fs::write(&path, format!("{turn}\n{}\n", meta_line("b", None))).unwrap();
    assert_eq!(whole_pass(&storage).unknown_folder, 1);
    assert_eq!(projects_of(&storage, &conversation), one("sub", 2));
    // With no id in the whole file, the importer files it by the file name.
    std::fs::write(&path, format!("{turn}\n{}\n", user_line(0))).unwrap();
    recorded(&storage, &path, &conversation);
    whole_pass(&storage);
    assert_eq!(projects_of(&storage, &conversation), one("b", 2));
}

#[test]
fn a_repair_stopped_between_batches_finishes_on_the_next_run() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open_memory().unwrap();
    for (name, rows) in [("big", 1201), ("small", 3)] {
        let path = root.path().join(format!("sessions/rollout-{name}.jsonl"));
        rollout(&path, name, Some("/Users/n/projects/repo/sub"));
        let conversation = format!("codex:{name}");
        stored(&storage, &conversation, "sub", "codex_rollout", rows);
        recorded(&storage, &path, &conversation);
    }
    let mut pass = Pass::default();
    assert!(!pass.run(&storage, true, &mut || true).unwrap());
    assert_eq!(pass.stats.rows_moved, BATCH_ROWS);
    assert_eq!(
        projects_of(&storage, "codex:big"),
        vec![
            ("repo".to_string(), BATCH_ROWS),
            ("sub".to_string(), 1201 - BATCH_ROWS)
        ]
    );
    assert_eq!(projects_of(&storage, "codex:small"), one("sub", 3));
    assert!(storage.get_meta(DONE_KEY).unwrap().is_none());

    assert!(pass.run(&storage, true, &mut || false).unwrap());
    assert_eq!(pass.stats.rows_moved, 1201 + 3);
    assert_eq!(pass.stats.conversations_moved, 2);
    assert_eq!(projects_of(&storage, "codex:big"), one("repo", 1201));
    assert_eq!(projects_of(&storage, "codex:small"), one("repo", 3));
    // The mark is the time the pass began, not the time it ended.
    assert_eq!(storage.get_meta(DONE_KEY).unwrap(), pass.began);
}

#[test]
fn a_pass_stopped_after_every_step_still_reaches_every_session() {
    let root = tempfile::tempdir().unwrap();
    let (storage, _, conversation) = misfiled(root.path(), "steps", 1201);
    // Settled sessions come first: checking them again on each run would end
    // no pass on a large store.
    for (id, project) in [("a", "repo"), ("b", "repo"), ("c", "sub")] {
        stored(&storage, &format!("agy:{id}"), project, AGY, 2);
        let key = format!("agent_workspace:agy:{id}");
        storage
            .set_meta(&key, "/Users/n/projects/repo/sub")
            .unwrap();
    }
    for codex in [false, true] {
        let mut pass = Pass::default();
        let runs = (1..20).find(|_| pass.run(&storage, codex, &mut || true).unwrap());
        assert!(runs.is_some(), "codex {codex}");
        assert_eq!(projects_of(&storage, "agy:c"), one("repo", 2));
    }
    assert_eq!(projects_of(&storage, &conversation), one("repo", 1201));
}

#[test]
fn a_recorded_move_stops_when_another_process_gave_it_a_new_target() {
    let root = tempfile::tempdir().unwrap();
    let (storage, _, conversation) = misfiled(root.path(), "raced", 1201);
    assert!(!Pass::default().run(&storage, true, &mut || true).unwrap());
    // Another process files the session as `other` and finishes.
    relabel(&storage, &conversation, CODEX, "other", &mut || false).unwrap();
    let resumed = move_rows(&storage, &conversation, CODEX, "repo", true, &mut || false);
    assert_eq!(resumed.unwrap(), (0, false));
    assert_eq!(projects_of(&storage, &conversation), one("other", 1201));
}

#[test]
fn two_rollouts_that_disagree_leave_a_session_alone_after_the_first_pass_too() {
    let root = tempfile::tempdir().unwrap();
    let (storage, path, conversation) = misfiled(root.path(), "pair", 2);
    let second = path.with_file_name("rollout-pair-again.jsonl");
    rollout(&second, "pair", Some("/Users/n/projects/elsewhere"));
    recorded(&storage, &second, &conversation);
    whole_pass(&storage);
    // Only one of the two was imported since.
    recorded(&storage, &second, &conversation);
    storage
        .with_connection(|c| {
            c.execute(
                "UPDATE import_state SET imported_at = datetime('now', '-1 hour')
                 WHERE file_path = ?1",
                [path.to_string_lossy().as_ref()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(rollouts_to_check(&storage).unwrap()[&conversation].len(), 2);
    assert_eq!(whole_pass(&storage).unknown_folder, 1);
    assert_eq!(projects_of(&storage, &conversation), one("sub", 2));
}

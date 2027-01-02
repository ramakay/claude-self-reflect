use super::*;

// ─── WP2 Stage 2: attribution backfill ───

use crate::storage::codegraph::{upsert_node as codegraph_upsert_node, NodeRow};

fn attr_node(id: &str, file: &str, name: &str) -> NodeRow {
    NodeRow {
        id: id.into(),
        repo: "repo".into(),
        project: "proj".into(),
        file: file.into(),
        lang: "rust".into(),
        kind: "function".into(),
        name: name.into(),
        first_conv_id: "legacy".into(),
        last_conv_id: "legacy".into(),
        ..NodeRow::default()
    }
}

// ─── stamp-spans backfill (v10 "dreaming" substrate) ───

/// A `git -C <repo>` command with the hook-time environment stripped.
/// When this suite runs under a `git commit` hook (our pre-commit runs
/// `cargo test --lib`), git exports `GIT_DIR`/`GIT_INDEX_FILE`/... —
/// absolute paths in a linked worktree — which would silently redirect
/// these temp-repo commands at the REAL repository (staging test files
/// into the actual index). Strip every `GIT_*` var so the command only
/// ever sees the temp repo.
fn git_in(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    cmd.arg("-C").arg(repo);
    cmd
}

fn init_git_repo(repo: &Path) -> bool {
    let git = |args: &[&str]| git_in(repo).args(args).status();
    if git(&["init", "-q"]).map(|s| !s.success()).unwrap_or(true) {
        return false; // git unavailable — fail-soft skip, matches repo_root.rs precedent
    }
    git(&["config", "user.email", "t@example.com"]).unwrap();
    git(&["config", "user.name", "Test"]).unwrap();
    true
}

fn git_head(repo: &Path) -> String {
    String::from_utf8(
        git_in(repo)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string()
}

#[test]
fn stamp_spans_mints_committed_witnesses_matching_head_and_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    if !init_git_repo(repo) {
        return;
    }

    let file = repo.join("lib.rs");
    std::fs::write(&file, "fn foo() {\n    1\n}\n\nfn bar() {\n    2\n}\n").unwrap();
    git_in(repo).args(["add", "lib.rs"]).status().unwrap();
    git_in(repo)
        .args(["commit", "-q", "-m", "init"])
        .status()
        .unwrap();
    let head = git_head(repo);

    let file_path = file.to_string_lossy().to_string();
    let repo_root = repo.to_string_lossy().to_string();

    let storage = Storage::open_memory().unwrap();
    storage
        .insert_chunk(
            &crate::import::ConversationChunk {
                id: "chunk-foo-edit".into(),
                conversation_id: "conv".into(),
                project_name: "proj".into(),
                timestamp: "2026-08-09T00:00:00Z".into(),
                content: "edited foo".into(),
                message_count: 1,
                summary: None,
                author: crate::provenance::Speaker::Assistant,
                seq: 0,
                is_sidechain: false,
            },
            &[0.0; 4],
        )
        .unwrap();
    storage
        .with_connection(|conn| {
            let foo_id =
                crate::extraction::codegraph::node_id("proj", &file_path, "function", "foo");
            let mut foo = attr_node(&foo_id, &file_path, "foo");
            foo.repo_root = Some(repo_root.clone());
            foo.span_start = 0;
            foo.span_end = 2;
            codegraph_upsert_node(conn, &foo).unwrap();
            crate::storage::codegraph::set_last_chunk_id(conn, &foo_id, "chunk-foo-edit")?;

            let bar_id =
                crate::extraction::codegraph::node_id("proj", &file_path, "function", "bar");
            let mut bar = attr_node(&bar_id, &file_path, "bar");
            bar.repo_root = Some(repo_root.clone());
            bar.span_start = 4;
            bar.span_end = 6;
            codegraph_upsert_node(conn, &bar).unwrap();
            Ok(())
        })
        .unwrap();

    let stats = stamp_spans_into(&storage, false).unwrap();
    assert_eq!(stats.files_processed, 1);
    assert_eq!(stats.spans_stamped, 2, "foo + bar");
    assert_eq!(
        stats.whole_files_stamped, 0,
        "spans exist, no whole-file fallback"
    );

    let rows = storage.witnesses_for_file("proj", &file_path).unwrap();
    assert_eq!(rows.len(), 2);
    for r in &rows {
        assert_eq!(r.tier, "committed");
        assert_eq!(r.at_oid.as_deref(), Some(head.as_str()));
        assert_eq!(r.source_kind, "backfill_rederived_v2");
    }

    // Stamps must match codewitness's own `stamp_at` output exactly.
    let auditor = codewitness::Auditor::discover(&repo_root).unwrap();
    let head_oid: codewitness::ObjectId = head.parse().unwrap();
    let foo_anchor = codewitness::Anchor::new("lib.rs")
        .with_symbol("foo")
        .with_span(1, 3);
    let expected_foo = auditor.stamp_at(&foo_anchor, head_oid).unwrap();
    let foo_row = rows
        .iter()
        .find(|r| r.symbol.as_deref() == Some("foo"))
        .unwrap();
    assert_eq!(foo_row.stamp, expected_foo.stamp().as_str());
    assert_eq!(foo_row.span_start, Some(0));
    assert_eq!(foo_row.span_end, Some(2));
    storage
        .with_connection(|conn| {
            let bound_chunk: String = conn.query_row(
                "SELECT chunk_id FROM witness_chunk_bindings WHERE witness_id = ?1",
                rusqlite::params![foo_row.id],
                |row| row.get(0),
            )?;
            assert_eq!(bound_chunk, "chunk-foo-edit");
            let bar_bindings: i64 = conn.query_row(
                "SELECT COUNT(*) FROM witness_chunk_bindings b
                     JOIN witness_ledger w ON w.id = b.witness_id
                     WHERE w.symbol = 'bar'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(bar_bindings, 0, "unattributed sibling must stay unbound");
            Ok(())
        })
        .unwrap();

    // Idempotency plus cadence short-circuit: rerunning at the same HEAD
    // and extractor version must do no blob parsing or span stamping.
    let stats2 = stamp_spans_into(&storage, false).unwrap();
    assert_eq!(stats2.files_processed, 0);
    assert_eq!(stats2.spans_stamped, 0);
    assert_eq!(stats2.skipped_complete_generation, 1);
    let rows_after = storage.witnesses_for_file("proj", &file_path).unwrap();
    assert_eq!(rows_after.len(), 2, "rerun must not add new rows");
}

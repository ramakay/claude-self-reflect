use super::*;

/// Through the production adapter: a real repository on disk, real `git`,
/// decode from `/`, several `import_state` rows for one id.
#[tokio::test]
async fn the_production_rule_recalls_a_subdirectory_session_of_a_real_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let (repo, tools) = (root.join("projects/repo"), root.join("projects/repo-tools"));
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    let git_init = |dir: &Path| {
        let mut cmd = std::process::Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&k);
            }
        }
        cmd.arg("init")
            .arg("-q")
            .arg(dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !git_init(&repo) || !git_init(&tools) {
        return; // git unavailable in this environment
    }
    let projects_dir = root.join("cc");
    let folder =
        |dir: &Path| crate::search::cross_project::encode_project_folder(&dir.to_string_lossy());
    let in_sub = |name: &str| {
        format!(
            "{}/{}/{name}",
            projects_dir.display(),
            folder(&repo.join("sub"))
        )
    };
    let in_tools = |name: &str| format!("{}/{}/{name}", projects_dir.display(), folder(&tools));

    let storage = std::sync::Arc::new(crate::storage::Storage::open_memory().unwrap());
    let mut search = crate::search::SearchEngine::new(8);
    for (id, conversation_id, label) in [
        ("root-chunk", "s-root", "repo"),
        ("sub-chunk", "s-sub", "repo-sub"),
        ("overwritten-chunk", "s-sub", "elsewhere"),
        ("tools-chunk", "s-tools", "repo-tools"),
        ("shared-stem-chunk", "journal", "repo-sub"),
    ] {
        let chunk = crate::import::ConversationChunk {
            id: id.into(),
            conversation_id: conversation_id.into(),
            project_name: label.into(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: format!("work recorded under {label}"),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq: 0,
            is_sidechain: false,
        };
        storage.insert_chunk(&chunk, &[1.0, 0.0]).unwrap();
        search.insert_chunk(chunk.id.clone(), vec![1.0, 0.0]);
    }
    for (file_path, conversation_id) in [
        (in_sub("s-sub.jsonl"), "s-sub"),
        (in_tools("s-tools.jsonl"), "s-tools"),
        (in_sub("w1/journal.jsonl"), "journal"),
        (in_tools("w2/journal.jsonl"), "journal"),
    ] {
        storage
            .upsert_import_state_explicit(&file_path, conversation_id, 1, "0")
            .unwrap();
    }
    let engine = crate::engine::Engine::from_parts(
        storage,
        std::sync::Arc::new(crate::embeddings::EmbeddingEngine::new().unwrap()),
        std::sync::Arc::new(tokio::sync::RwLock::new(search)),
        projects_dir,
    );
    let mut ids: Vec<String> = search_chunks_with_vec(
        &engine,
        "",
        &[1.0, 0.0],
        10,
        0.0,
        "repo",
        None,
        &repo.join("sub"),
        &mut SearchEvidence::default(),
    )
    .await
    .into_iter()
    .filter_map(|result| result.memory_id)
    .collect();
    ids.sort();
    assert_eq!(ids, ["root-chunk", "sub-chunk"]);
}

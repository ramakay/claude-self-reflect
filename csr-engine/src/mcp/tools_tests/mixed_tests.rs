use super::*;

#[tokio::test]
async fn project_scope_boosts_aliases_globally_and_excludes_foreign_hits_locally() {
    let temp = tempfile::tempdir().unwrap();
    let projects = temp.path().join("projects");
    let current = "scope-family-root";
    let alias = "scope-family-root-csr-engine";
    let cwd = projects.join(current).join("csr-engine");
    std::fs::create_dir_all(&cwd).unwrap();
    let resolved_current = cross_project::resolve_project_from_cwd(cwd.to_str().unwrap());

    let storage = Arc::new(Storage::open_memory().unwrap());
    let mut engine = SearchEngine::new(8);
    let rows = [
        ("alias-result", alias, vec![0.90, 0.435_889_9, 0.0, 0.0]),
        (
            "other-result",
            "unrelated-project",
            vec![0.95, 0.312_249_9, 0.0, 0.0],
        ),
    ];
    for (sequence, (id, project, vector)) in rows.into_iter().enumerate() {
        let chunk = crate::import::ConversationChunk {
            id: id.into(),
            conversation_id: format!("conv-{id}"),
            project_name: project.into(),
            timestamp: "2099-01-01T00:00:00Z".into(),
            content: format!("organic scope ranking claim {id}"),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq: sequence,
            is_sidechain: false,
        };
        storage.insert_chunk(&chunk, &vector).unwrap();
        engine.insert_chunk(chunk.id, vector);
    }
    let search = Arc::new(RwLock::new(engine));
    let without_current =
        SearchProjectScope::resolve_with(&storage, Some("all"), None, None, Some(&projects))
            .unwrap();
    let with_current = SearchProjectScope::resolve_with(
        &storage,
        Some("all"),
        resolved_current.as_deref(),
        None,
        Some(&projects),
    )
    .unwrap();

    assert_eq!(with_current.effective_project, None);
    assert_eq!(
        with_current.current_project_for_all_scope.as_deref(),
        Some(current)
    );
    assert!(with_current.family_projects.contains(alias));
    assert_eq!(
        project_scope_multiplier(alias, &with_current),
        CURRENT_PROJECT_ALL_SCOPE_BOOST
    );

    let query = [1.0, 0.0, 0.0, 0.0];
    let unboosted = reflect_on_past_with_vec_in_scope(
        &storage,
        &search,
        &query,
        "scope ranking",
        2,
        0.1,
        &without_current,
        0,
        false,
        ConsumptionMode::Off,
        false,
    )
    .await
    .unwrap();
    let boosted = reflect_on_past_with_vec_in_scope(
        &storage,
        &search,
        &query,
        "scope ranking",
        2,
        0.1,
        &with_current,
        0,
        false,
        ConsumptionMode::Off,
        false,
    )
    .await
    .unwrap();

    assert!(
        unboosted.find("other-result").unwrap() < unboosted.find("alias-result").unwrap(),
        "unboosted all-scope order:\n{unboosted}"
    );
    assert!(
        boosted.find("alias-result").unwrap() < boosted.find("other-result").unwrap(),
        "boosted all-scope order:\n{boosted}"
    );
    // In default scope the stronger unrelated hit must disappear, even
    // though it won the unboosted control above.
    let scoped =
        SearchProjectScope::resolve_with(&storage, None, None, Some(current), Some(&projects))
            .unwrap();
    let recall = reflect_on_past_with_vec_in_scope(
        &storage,
        &search,
        &query,
        "scope ranking",
        2,
        0.1,
        &scoped,
        0,
        false,
        ConsumptionMode::Off,
        false,
    )
    .await
    .unwrap();
    let quick =
        quick::quick_check_with_vec(&storage, &search, &query, "scope ranking", 0.1, Some(alias))
            .await
            .unwrap();
    for answer in [&recall, &quick] {
        assert!(
            answer.contains("alias-result"),
            "missing family hit: {answer}"
        );
        assert!(!answer.contains("other-result"), "foreign hit: {answer}");
    }

    // A real sibling directory is not an alias, even with the same prefix.
    std::fs::create_dir(projects.join(alias)).unwrap();
    assert!(!cross_project::same_project_family_at_root(
        current, alias, &projects
    ));
    let (project, _) = cross_project::normalize_project_scope_with(
        None,
        projects.join("my.repo_name").to_str(),
        &["my-repo-name".into()],
        Some(temp.path()),
    );
    assert_eq!(project.as_deref(), Some("my-repo-name"));
}

#[test]
fn without_a_live_session_the_rows_are_byte_identical() {
    let storage = Storage::open_memory().unwrap();
    let before = live_mix();
    let mut rows = live_mix();
    sink_session_hits(&mut rows, &storage, None, "how did we fix it");
    assert_eq!(row_ids(&rows), row_ids(&before));
    assert!(
        rows.iter()
            .zip(&before)
            .all(|(a, b)| a.score.to_bits() == b.score.to_bits()
                && a.chunk.content == b.chunk.content)
    );
    // A blank or unset variable reads as no session.
    assert_eq!(parse_live_session(None), None);
    assert_eq!(parse_live_session(Some(String::new())), None);
    assert_eq!(parse_live_session(Some("  \n".into())), None);
    assert_eq!(
        parse_live_session(Some(format!(" {LIVE}\n"))).as_deref(),
        Some(LIVE)
    );
    with_live_session(None, || assert_eq!(live_session_id(), None));
    // The `conv_` form of the id is the same session.
    let mut prefixed = vec![
        enriched_result_conv("self-p", &format!("conv_{LIVE}"), 0.9, 0),
        enriched_result_conv("other-p", "conv-other", 0.8, 1),
    ];
    sink_session_hits(&mut prefixed, &storage, Some(LIVE), "q");
    assert_eq!(row_ids(&prefixed), ["other-p", "self-p"]);
}

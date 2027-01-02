use super::*;

#[test]
fn kill_switch_matches_a_store_with_no_assertions_table() {
    let with_rules = Storage::open_memory().unwrap();
    with_rules
        .rebuild_assertions(&[assertion_decision()])
        .unwrap();
    let claims = with_rules.claim_assertions().unwrap();
    let without_table = Storage::open_memory().unwrap();
    without_table
        .with_connection(|conn| Ok(conn.execute_batch("DROP TABLE assertions")?))
        .unwrap();
    assert!(without_table.claim_assertions().unwrap().is_empty());
    assert!(without_table
        .assertions_for_targets(&["old"], &["convA"])
        .unwrap()
        .is_empty());

    let make = || {
        vec![assertion_row(
            "old",
            "convA",
            "merge needs a carrier branch for admin",
        )]
    };
    let session_keys = keys(&[("old", "convA")]);

    // Switch off: the stage is skipped, whatever the store holds.
    assert!(!assertions_partition::assertions_enabled_from(Some("1")));
    let mut off = make();
    let sunk_off =
        run_assertions_stage(&with_rules, &mut off, &session_keys, &HashMap::new(), false);
    // No table, switch on: nothing sinks, nothing is noted.
    let mut bare = make();
    let sunk_bare = run_assertions_stage_with(
        &without_table,
        &[],
        &mut bare,
        &session_keys,
        &HashMap::new(),
    );
    assert!(sunk_off.is_empty() && sunk_bare.is_empty());
    assert_eq!(off[0].resolution, bare[0].resolution);
    assert!(off[0].resolution.is_none());
    // The same rows with the switch on and rules present do sink.
    let mut on = make();
    let sunk_on = run_assertions_stage_with(
        &with_rules,
        &claims,
        &mut on,
        &session_keys,
        &HashMap::new(),
    );
    assert_eq!(sunk_on.len(), 1);
    assert!(on[0].resolution.is_some());
    // Switch off leaves the lists as they were.
    let order = ids(&["old", "x"]);
    assert_eq!(
        assertions_partition::sunk_to_tail(order.clone(), &sunk_off),
        order
    );
    assert_eq!(assertions_partition::without_sunk(&order, &sunk_off), order);
}

/// One passage whose function changed, one whose function is gone, one with no
/// mark, in the order the walk ranked them.
fn why_marked_items() -> Vec<crate::search::reinstatement::EvidenceItem> {
    let at = "2026-10-13T00:00:00Z";
    vec![
        why_item("evolved", "conv-annotated", 0.9, at),
        why_item("stale", "conv-demoted", 0.8, at),
        why_item("valid-1", "conv-clean-1", 0.7, at),
    ]
}

/// `CSR_DREAM_CONSUMPTION=off` hides both marks, as in search. `full` marks the
/// same passages in the same words. The switch is read from the process
/// environment, so the rendering with it off runs in a process of its own.
#[test]
fn why_marks_follow_the_dream_switch() {
    const CHILD: &str = "CSR_TEST_WHY_MARKS_OFF_CHILD";
    let (storage, _) = dream_consumption_fixture();
    if std::env::var_os(CHILD).is_some() {
        let rendered = render_why_evidence(
            &storage,
            "q",
            why_marked_items(),
            &HashSet::new(),
            &crate::search::reinstatement::ReinstateTrace::default(),
        )
        .unwrap();
        assert!(rendered.contains("conv_conv-annotated:"), "{rendered}");
        assert!(!rendered.contains("[evolved]"), "{rendered}");
        assert!(!rendered.contains("[stale anchor]"), "{rendered}");
        return;
    }
    let items = why_marked_items();
    let marks =
        |value| code_marks::evidence_marks(&storage, &items, dream_consumption_mode_from(value));
    assert_eq!(marks(None).len(), 2);
    assert_eq!(marks(Some("full")), marks(None));

    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "mcp::tools::tests::why_recency_tests::why_marks_follow_the_dream_switch",
        ])
        .env(CHILD, "1")
        .env("CSR_DREAM_CONSUMPTION", "off")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}

/// csr_why prints the mark search prints, under the passage that has one.
#[test]
fn why_marks_changed_and_removed_code_with_the_commit() {
    // Two other tests set the switches this reads, under the same guard.
    let _env = crate::daemon::dream_cadence::env_test_guard();
    let (storage, _) = dream_consumption_fixture();
    let rendered = render_why_evidence(
        &storage,
        "q",
        why_marked_items(),
        &HashSet::new(),
        &crate::search::reinstatement::ReinstateTrace::default(),
    )
    .unwrap();
    for entry in [
        "conv_conv-annotated: excerpt\n    [evolved] evolved_fn changed since this conversation (as of bbb)\n",
        "conv_conv-demoted: excerpt\n    [stale anchor] old_fn no longer in current code (receipt deadbee)\n",
        // No mark: the entry is followed by the blank line that ends its group.
        "conv_conv-clean-1: excerpt\n\n",
    ] {
        assert!(rendered.contains(entry), "{entry}\n{rendered}");
    }
    // A mark never moves an entry, not even a removed function's.
    let at = |conv: &str| rendered.find(&format!("conv_{conv}:\n")).unwrap();
    assert!(at("conv-annotated") < at("conv-demoted"), "{rendered}");
    assert!(at("conv-demoted") < at("conv-clean-1"), "{rendered}");
}

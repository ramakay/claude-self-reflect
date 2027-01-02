use super::*;

#[test]
fn cases_jsonl_expected_bytes_and_reasons_hold() {
    let assistant_wrapper = "<system-reminder>CSR PICKUP — relayed</system-reminder>";
    assert_eq!(
        expected_stored("assistant_text", assistant_wrapper),
        assistant_wrapper
    );
    let report = run_cases();
    assert!(
        report.failures.is_empty(),
        "{} of {} rows failed:\n{}",
        report.failures.len(),
        report.total,
        report.failures.join("\n")
    );
    assert_eq!(report.passed, report.total);
    assert!(report.total >= 62, "the Appendix C rows are all present");
    assert_eq!(report.labeled_rows + report.unlabeled_rows, report.total);
    // Label, never delete: host-memory envelopes are cut for both speakers, while
    // hook-labelled wrappers are cut only for the person's turn.
    assert!(cases()
        .iter()
        .all(|case| case.expected == expected_stored(&case.channel, &case.input)));
    assert!(cases()
        .iter()
        .filter(|case| {
            case.channel != "user_text"
                && !(case.channel == "assistant_text"
                    && matches!(&case.reason, Some(ContaminationReason::HostMemory)))
        })
        .all(|case| case.expected == case.input));
}

/// The matrix rows are generated from the production formatters. If this
/// fails, a formatter changed: regenerate with
/// `cargo test --release --lib regenerate_fixture_matrix -- --ignored`
/// and review the diff (the registry grammar may need to follow).
#[test]
fn stored_matrix_matches_the_production_formatters() {
    let stored: Vec<Case> = cases()
        .into_iter()
        .filter(|case| {
            case.id.starts_with(MATRIX_PREFIX) && !case.id.starts_with("matrix-host-memory-")
        })
        .collect();
    let current: Vec<Case> = expected_matrix()
        .into_iter()
        .filter(|case| !case.id.starts_with("matrix-host-memory-"))
        .collect();
    assert_eq!(stored.len(), current.len(), "matrix row count");
    for (stored, current) in stored.iter().zip(&current) {
        assert_eq!(stored, current, "row {}", current.id);
    }
}

#[test]
fn host_memory_canary_expectations_are_independent_literals() {
    let rows = cases()
        .into_iter()
        .filter(|case| {
            matches!(
                case.id.as_str(),
                "matrix-host-memory-raw"
                    | "matrix-host-memory-mixed"
                    | "matrix-host-memory-assistant-relay"
            )
        })
        .map(|case| (case.id, case.expected))
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(
        rows.get("matrix-host-memory-raw").map(String::as_str),
        Some("")
    );
    assert_eq!(
        rows.get("matrix-host-memory-mixed").map(String::as_str),
        Some("Please look at this.\n\nNow answer.")
    );
    assert_eq!(
        rows.get("matrix-host-memory-assistant-relay")
            .map(String::as_str),
        Some("")
    );
}

#[test]
fn canary_is_green_and_counts_every_output_and_mention() {
    let report = run_canary();
    assert!(report.failures.is_empty(), "{:#?}", report.failures);
    assert_eq!(report.generated, report.correctly_detected);
    assert_eq!(report.protected, report.correctly_unlabeled);
    assert_eq!(report.protected, report.generated * 6);
    require_green().unwrap();
    let result = emitter_canary();
    assert!(result.passed, "{}", result.detail);
    assert_eq!(result.name, "Emitter Contamination Canary");
    assert!(result.detail.contains("detected"), "{}", result.detail);
}

// --- the companion's agents envelope, from the real Python formatter ---

#[test]
fn plugin_agents_context_and_handoff_fixtures_are_detected() {
    let document = agents_document();
    assert_eq!(document.formatter, "plugin_agents_v1");
    let mut seen = Vec::new();
    for (name, fixture) in &document.fixtures {
        seen.push(name.as_str());
        let hits = detect(&fixture.text);
        assert_eq!(hits.len(), 1, "{name}: marker, JSON and marker are one hit");
        assert_eq!(hits[0].reason, ContaminationReason::PluginAgentsEnvelope);
        assert_eq!(
            (hits[0].start_byte, hits[0].end_byte),
            (0, fixture.text.len()),
            "{name}"
        );
    }
    assert_eq!(seen, ["context", "handoff"]);
    // the canary reports both
    let report = run_canary();
    assert_eq!((report.agents_generated, report.agents_correct), (2, 2));
    assert!(report.failures.is_empty(), "{:#?}", report.failures);
}

#[test]
fn the_canary_generates_every_dream_card_emitter() {
    let outputs = engine_outputs();
    let cards: Vec<&Output> = outputs
        .iter()
        .filter(|output| output.formatter == "dream_card_judgment")
        .collect();
    let ids: Vec<&str> = cards.iter().map(|output| output.id.as_str()).collect();
    // the dreams CLI's unfinished card, the strategy card, the two backfill cards
    assert_eq!(
        ids,
        [
            "dream-card-unfinished",
            "dream-card-strategy",
            "dream-card-supersession",
            "dream-card-unfinished-backfill"
        ]
    );
    let before = run_canary();
    assert!(before.failures.is_empty(), "{:#?}", before.failures);
    assert!(before.generated >= 4 && before.generated == before.correctly_detected);
}

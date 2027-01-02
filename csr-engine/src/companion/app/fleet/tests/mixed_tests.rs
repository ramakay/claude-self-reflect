use super::*;

#[tokio::test]
async fn reload_preserves_claimed_completions() {
    let rig = Rig::new();
    rig.spawn_a1("tu-1").await;
    rig.reported("a1", "turn-1", "The report.").await;
    let key = completion_key(SESSION, "a1", "turn-1");
    let mut ledger = Ledger::new();
    assert!(admit_completion(&mut ledger, &key).fresh);
    let due: Vec<String> = pending_completions(&rig.state(), &ledger)
        .into_iter()
        .map(|entry| entry.key)
        .collect();
    assert_eq!(due, std::slice::from_ref(&key));
    assert_eq!(
        claim_completions(&mut ledger, std::slice::from_ref(&key)),
        std::slice::from_ref(&key)
    );
    let mut state = rig.state();
    mark_disposition(&mut state, std::slice::from_ref(&key), Disposition::Claimed);
    // a reload: the state and the ledger come back from storage, and the module sees the
    // completion again
    state = serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    ledger = serde_json::from_value(serde_json::to_value(&ledger).unwrap()).unwrap();
    state = red(
        state,
        complete(T0 + 5, "a1", "turn-1", "answer", "The report."),
    );
    assert!(state.pending.is_empty()); // not pending again
    let disposition = state
        .rows
        .get("a1")
        .unwrap()
        .completion
        .as_ref()
        .map(|c| c.disposition);
    assert_eq!(disposition, Some(Disposition::Claimed));
    assert!(pending_completions(&state, &ledger).is_empty());
    assert!(claim_completions(&mut ledger, std::slice::from_ref(&key)).is_empty()); // never claimed twice
    let before = ledger.clone();
    let again = admit_completion(&mut ledger, &key);
    assert_eq!((again.fresh, again.full), (false, false)); // nor admitted twice
    assert_eq!(ledger, before);
    settle_completions(&mut ledger, std::slice::from_ref(&key), Disposition::Looked);
    assert_eq!(ledger[&key], Disposition::Looked);
    settle_completions(&mut ledger, std::slice::from_ref(&key), Disposition::Failed);
    // a final word stays final
    assert_eq!(ledger[&key], Disposition::Looked);
    // a full ledger refuses a new identity and evicts none
    let mut full: Ledger = (0..LEDGER_MAX)
        .map(|i| (format!("k{i}"), Disposition::Looked))
        .collect();
    assert!(admit_completion(&mut full, "new").full);
    assert_eq!(full.len(), LEDGER_MAX);
}

#[test]
fn the_envelope_is_read_taken_out_of_the_person_s_words_and_only_a_whole_valid_one() {
    let text = envelope_of(&context());
    assert_eq!(text.split('\n').count(), 4); // three lines and the final newline
    assert!(text.contains("\\u005b\\u005bCSR:AGENTS:v1\\u005d\\u005d"));
    assert_eq!(payload_of(&text), Some(context()));
    let reply = format!("Yes, do that.\n{text}And the importer too.");
    assert_eq!(
        pane::strip_envelopes(&reply),
        "Yes, do that.\nAnd the importer too."
    );
    // the dreamer's own words of a prompt that carries one: the envelope is the machine's
    assert_eq!(own_words(&reply), "Yes, do that.\nAnd the importer too.");
    assert_eq!(own_words(&text), "");
    assert_eq!(pane::parse_envelopes(&format!("{text}x\n{text}")).len(), 2);
    let handoff = handoff_payload();
    assert_eq!(payload_of(&envelope_of(&handoff)), Some(handoff.clone()));
    // CRLF and a byte-order mark are allowed; the rest is left where it is
    assert_eq!(payload_of(&text.replace('\n', "\r\n")), Some(context()));
    assert_eq!(payload_of(&format!("\u{feff}{text}")), Some(context()));
    let body = text.split('\n').nth(1).unwrap().to_string();
    let with = |extra: Value| merge(context(), extra);
    let kept = [
        format!("{}\nnot json\n{}\n", pane::OPEN, pane::CLOSE),
        format!("{}\n{body}\n", pane::OPEN),
        format!("  {text}"),
        format!("> {text}"),
        format!("x: {text}"),
        format!("{body}\n"),
        envelope_of(&with(json!({ "extra": 1 }))),
        envelope_of(&merge(
            handoff.clone(),
            json!({ "instruction": "Do something else." }),
        )),
        format!("{}\n{body}\n{body}\n{}\n", pane::OPEN, pane::CLOSE),
        text.replacen("v1]]", "v2]]", 1),
        envelope_of(&with(json!({ "pad": "x".repeat(20_000) }))),
    ];
    for text in kept {
        assert_eq!(pane::strip_envelopes(&text), text);
        assert_eq!(payload_of(&text), None);
    }
    let prose = "Mind [[CSR:AGENTS:v1]] in prose";
    assert_eq!(own_words(prose), prose);
}

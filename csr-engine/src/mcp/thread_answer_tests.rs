use super::*;
use joint_core7::Candidate;

#[test]
fn one_based_stage_ranks_match_probe_order() {
    let ids = ["c".to_owned(), "a".to_owned(), "b".to_owned()];
    let rank = ranks(&ids);
    assert_eq!(rank["c"], 1);
    assert_eq!(rank["b"], 3);
    assert_eq!(rank.get("absent"), None);
}

#[test]
fn protected_slot_is_not_shifted_by_joint_head_selection() {
    let row = |thread, literal| Candidate {
        thread,
        features: &[1.0],
        may_promote: true,
        literal,
    };
    let choices = [
        row(0, false),
        row(1, false),
        row(2, false),
        row(3, false),
        row(4, true),
        row(5, false),
    ];
    assert_eq!(
        original_slots(&choices, &[0, 1, 4, 5, 2]),
        Some(vec![0, 1, 5, 2, 4])
    );
}

#[test]
fn fixture_only_approves_assistant_bearing_roles_for_new_rows() {
    assert_eq!(fixture_role("assistant", 2).unwrap().eligibility, 2);
    assert_eq!(fixture_role("mixed", 1).unwrap().eligibility, 1);
    assert_eq!(fixture_role("unknown", 0).unwrap().eligibility, 0);
    assert!(fixture_role("tool", 2).is_none());
    assert!(fixture_role("assistant", 1).is_none());
    assert!(fixture_role("unknown", 3).is_none());
    assert!(has_exact("Updated API_Lane", &["api_lane".into()]));
}

#[test]
fn receipt_roles_protect_head_even_when_assistant_bearing() {
    for label in ["tool", "mixed"] {
        for eligibility in [0, 1] {
            assert!(role_pins_head(
                fixture_role(label, eligibility).unwrap(),
                "What happened?"
            ));
        }
    }
    let mixed = fixture_role("mixed", 2).unwrap();
    assert!(role_pins_head(mixed, "What happened?"));
    let user = fixture_role("user", 1).unwrap();
    assert!(!role_pins_head(user, "  How did we fix that?  "));
    assert!(!role_pins_head(user, "Can you reproduce this?\n"));
    for body in [
        "The staging server returned an error.",
        "Fix the rollback, can you?",
        "What failed? Please provide evidence.",
        "What failed?\nThe tests report 12 failures.",
        "Why? How?",
        "What happened to 'the exact error'?",
    ] {
        assert!(role_pins_head(user, body), "{body}");
    }
    assert!(!role_pins_head(
        fixture_role("assistant", 2).unwrap(),
        "Here is the answer."
    ));
}

#[test]
fn quoted_literals_do_not_require_exact_hints_or_all_query_bigrams() {
    for query in [
        "In which earlier discussion did someone mention \"ERR_BAD_STATE\" and what led to it?",
        "In which earlier discussion did someone mention 'ERR_BAD_STATE' and what led to it?",
        "In which earlier discussion did someone mention “ERR_BAD_STATE” and what led to it?",
        "In which earlier discussion did someone mention ‘ERR_BAD_STATE’ and what led to it?",
        "In which earlier discussion did someone mention `ERR_BAD_STATE` and what led to it?",
        "In which earlier discussion did someone mention ``ERR_BAD_STATE`` and what led to it?",
    ] {
        let terms = quoted_terms(query);
        assert_eq!(terms, ["err_bad_state"]);
        assert!(has_exact("Received ERR_BAD_STATE from the daemon.", &terms));
        assert!(!has_exact("Received ERR_STATE from the daemon.", &terms));
    }
    let terms = quoted_terms("What's the context for 'can't stop' and ‘user’s state’?");
    assert_eq!(terms, ["can't stop", "user’s state"]);
    assert!(quoted_terms("The users' notes are incomplete; what's missing?").is_empty());
    assert!(quoted_terms("Incomplete `literal and empty \"\" quotes").is_empty());
}

#[test]
fn new_receipt_pins_survive_joint_selection_and_same_thread_refinement() {
    let query =
        "In which earlier discussion did someone mention `ERR_BAD_STATE` and what led to it?";
    let terms = quoted_terms(query);
    let assistant = fixture_role("assistant", 2).unwrap();
    let mixed = fixture_role("mixed", 2).unwrap();
    let user = fixture_role("user", 1).unwrap();
    let tool = fixture_role("tool", 1).unwrap();
    let originals = [
        (assistant, "Received ERR_BAD_STATE."),
        (mixed, "Unrelated mixed assistant and tool content."),
        (tool, "Some program output."),
        (user, "The answer needs to include version 10."),
        (user, "What happened?"),
    ];
    let mut choices: Vec<_> = originals
        .iter()
        .enumerate()
        .map(|(thread, &(role, body))| Candidate {
            thread,
            features: &[0.0],
            may_promote: role.eligibility == 2,
            literal: receipt_pins_head(query, role, body, &terms),
        })
        .collect();
    assert!(choices[..4].iter().all(|choice| choice.literal));
    assert!(!choices[4].literal);
    choices.extend((0..HEAD).map(|thread| Candidate {
        thread,
        features: &[9.0],
        may_promote: true,
        literal: false,
    }));
    let selection = joint_core7::select(&choices, &[1.0], HEAD).unwrap();
    let mut page = original_slots(&choices, &selection).unwrap();
    rep8::refine(&choices, &[1.0], &mut page, |_| false).unwrap();
    assert_eq!(page, [0, 1, 2, 3, 9]);
}

use super::super::eligible::{judge, Judgment, ModelFacts};
use super::super::policy::Policy;
use super::*;

fn judged(policy: &Policy, model: Option<&str>, effort: Option<&str>) -> Judgment {
    judge(
        policy,
        &ModelFacts {
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
            source: "test",
        },
    )
}

fn base_inputs(quota_left_pct: Option<f64>, quota_floor_pct: f64) -> Inputs {
    Inputs {
        quota_left_pct,
        quota_floor_pct,
        quota_5h_left_pct: Some(80.0),
        quiet_secs: None,
        lease_secs: 900.0,
        holds_lead: false,
        live_runs_launched: 0,
        total_live_runs: 0,
        max_live_runs: 4,
        owner_window: false,
        context_used: Some(0.0),
    }
}

fn session_candidate(
    label: &str,
    provider: Provider,
    session: &str,
    model: Judgment,
    inputs: Inputs,
) -> Candidate {
    Candidate {
        origin: Some(Origin {
            provider,
            session: session.to_string(),
            worktree: "/repo".to_string(),
        }),
        seat_lane: None,
        label: label.to_string(),
        provider,
        mode: Mode::Interactive,
        model,
        filters: Filters::ok(),
        inputs,
        incumbent: false,
        incumbent_age_secs: None,
    }
}

fn seat_candidate(
    label: &str,
    provider: Provider,
    lane: &str,
    model: Judgment,
    inputs: Inputs,
) -> Candidate {
    Candidate {
        origin: None,
        seat_lane: Some(lane.to_string()),
        label: label.to_string(),
        provider,
        mode: Mode::Headless,
        model,
        filters: Filters::ok(),
        inputs,
        incumbent: false,
        incumbent_age_secs: None,
    }
}

fn assert_close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6);
}

#[test]
fn a_standing_lead_is_held_unless_its_model_or_week_rules_it_out() {
    let policy = Policy::default();
    let mut incumbent = session_candidate(
        "Incumbent",
        Provider::Codex,
        "inc",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(None, 10.0),
    );
    incumbent.incumbent = true;
    incumbent.incumbent_age_secs = Some(901.);
    let challenger = session_candidate(
        "Challenger",
        Provider::Claude,
        "challenger",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(90.0), 10.0),
    );
    let ordinary = elect(&[incumbent.clone(), challenger.clone()], &policy, 1);
    assert_eq!(ordinary.winner, Some(1));
    let held = elect_with_standing_lead(&[incumbent.clone(), challenger.clone()], &policy, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_live_lead);
    assert!(held.ranked[0].scores.is_none());
    assert_eq!(held.ranked[1], ordinary.ranked[0]);

    // None of these is a reason to replace a lead that stands.
    let mut low_five_hour = incumbent.clone();
    low_five_hour.inputs.quota_5h_left_pct = Some(9.);
    let mut unattended = incumbent.clone();
    unattended.filters.can_turn = Err("unattended for 60 min (limit 30 min)".into());
    let mut headless = incumbent.clone();
    headless.mode = Mode::Headless;
    for candidate in [low_five_hour, unattended, headless] {
        let candidates = [candidate, challenger.clone()];
        let held = elect_with_standing_lead(&candidates, &policy, 1, 5.);
        assert_eq!(held.winner, Some(0));
        assert!(held.held_by_live_lead);
        assert!(held.reason.contains("a live lead keeps its seat"));
        assert!(held.ranked[0].rejected.is_empty());
    }

    let mut cases = Vec::new();
    for left in [f64::NAN, 9.0, 10.0, 14.0] {
        let mut candidate = incumbent.clone();
        candidate.inputs.quota_left_pct = Some(left);
        cases.push(candidate);
    }
    for filters in [
        Filters {
            model: Err("model".into()),
            ..Filters::ok()
        },
        Filters {
            quota: Err("malformed meter".into()),
            ..Filters::ok()
        },
    ] {
        let mut candidate = incumbent.clone();
        candidate.filters = filters;
        cases.push(candidate);
    }
    for candidate in cases {
        let candidates = [candidate, challenger.clone()];
        let ordinary = elect(&candidates, &policy, 1);
        let challenged = elect_with_standing_lead(&candidates, &policy, 1, 5.);
        assert!(!challenged.held_by_live_lead);
        assert_eq!(challenged.winner, ordinary.winner);
        assert_eq!(challenged.reason, ordinary.reason);
        assert_eq!(challenged.ranked[1].rejected, ordinary.ranked[1].rejected);
    }

    let mut disabled = policy.clone();
    disabled.election.challenge = false;
    let candidates = [incumbent.clone(), challenger.clone()];
    let held = elect_with_standing_lead(&candidates, &disabled, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_live_lead);
    incumbent.incumbent_age_secs = Some(899.);
    let candidates = [incumbent.clone(), challenger.clone()];
    let held = elect_with_standing_lead(&candidates, &policy, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_live_lead);
}

#[test]
fn a_held_lead_keeps_its_scores_and_the_margin_ends_the_hold() {
    let policy = Policy::default();
    let mut incumbent = session_candidate(
        "Codex Astra",
        Provider::Codex,
        "inc",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(60.), 10.),
    );
    incumbent.incumbent = true;
    incumbent.incumbent_age_secs = Some(901.);
    let mut inputs = base_inputs(Some(89.), 15.);
    inputs.owner_window = true;
    let challenger = session_candidate(
        "Claude Fable",
        Provider::Claude,
        "challenge",
        judged(&policy, Some("claude-fable-5-2"), Some("high")),
        inputs,
    );
    let candidates = [incumbent.clone(), challenger.clone()];
    let ranked = elect(&candidates, &policy, 1);
    assert_eq!(ranked.winner, Some(1));
    let held = elect_with_standing_lead(&candidates, &policy, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_live_lead);
    assert_eq!(held.ranked[0], ranked.ranked[1]);
    assert_eq!(held.ranked[1], ranked.ranked[0]);
    assert_eq!(
        serde_json::to_value(&held).unwrap()["held_by_live_lead"],
        true
    );
    assert!(serde_json::to_value(&ranked)
        .unwrap()
        .get("held_by_live_lead")
        .is_none());

    incumbent.inputs.quota_left_pct = Some(15.);
    let candidates = [incumbent, challenger];
    assert!(elect_with_standing_lead(&candidates, &policy, 1, 5.).held_by_live_lead);
    assert_eq!(
        elect_with_standing_lead(&candidates, &policy, 1, 6.),
        elect(&candidates, &policy, 1)
    );
}

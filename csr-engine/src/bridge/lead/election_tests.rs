use super::super::eligible::{judge, Class, Judgment, ModelFacts};
use super::super::policy::{Policy, PreferMode};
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
        active_interactive_incumbent: false,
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
        active_interactive_incumbent: false,
    }
}

fn assert_close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6);
}

#[test]
fn case1_no_incumbent_16_2_weights_neon_wins() {
    let policy = Policy::default();

    let mut claude_in = base_inputs(Some(52.0), 10.0);
    claude_in.quiet_secs = Some(0.0);
    claude_in.lease_secs = 3600.0;
    claude_in.owner_window = true;
    claude_in.context_used = Some(0.22);

    let mut neon_in = base_inputs(Some(94.7), 15.0);
    neon_in.context_used = None;

    let mut codex_in = base_inputs(Some(47.0), 10.0);
    codex_in.quiet_secs = Some(1200.0);
    codex_in.lease_secs = 900.0;
    codex_in.context_used = None;

    let candidates = vec![
        session_candidate(
            "Claude Opus",
            Provider::Claude,
            "sess-claude",
            judged(&policy, Some("claude-opus-5-5"), Some("high")),
            claude_in,
        ),
        seat_candidate(
            "Seat neon-lead",
            Provider::Agy,
            "neon-lead",
            judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
            neon_in,
        ),
        session_candidate(
            "Codex Astra",
            Provider::Codex,
            "sess-codex",
            judged(&policy, Some("gpt-6.2-astra"), Some("high")),
            codex_in,
        ),
    ];

    let out = elect(&candidates, &policy, seed("room-1", 1));
    assert_eq!(out.winner, Some(1));
    assert_eq!(out.tie, None);
    assert!(!out.held_by_min_term);

    let neon_scores = out.ranked[0].scores.as_ref().unwrap();
    // 40 * (79.7/85) + 30*1.0 + 0 + 0 + 0 + 4*1.0 + 2*1.0 = 37.505882 + 30 + 4 + 2 = 73.505882
    assert_close(neon_scores.quota, 40.0 * (79.7 / 85.0));
    assert_close(neon_scores.capability, 30.0);
    assert_close(neon_scores.cache, 0.0);
    assert_close(neon_scores.holds, 0.0);
    assert_close(neon_scores.owner_window, 0.0);
    assert_close(neon_scores.context, 4.0);
    assert_close(neon_scores.load, 2.0);
    assert_close(neon_scores.incumbent, 0.0);
    assert_close(neon_scores.total, 40.0 * (79.7 / 85.0) + 36.0);

    let claude_scores = out.ranked[1].scores.as_ref().unwrap();
    // 40 * (42/90) + 30*0.5 + 10*1.0 + 0 + 6*1.0 + 4*0.78 + 2*1.0 = 18.666667 + 15 + 10 + 6 + 3.12 + 2 = 54.786667
    assert_close(claude_scores.quota, 40.0 * (42.0 / 90.0));
    assert_close(claude_scores.capability, 15.0);
    assert_close(claude_scores.cache, 10.0);
    assert_close(claude_scores.owner_window, 6.0);
    assert_close(claude_scores.context, 4.0 * 0.78);
    assert_close(claude_scores.load, 2.0);

    let codex_scores = out.ranked[2].scores.as_ref().unwrap();
    // 40 * (37/90) + 30*0.5 + 0 + 0 + 0 + 4*0.5 + 2*1.0 = 16.444444 + 15 + 2 + 2 = 35.444444
    assert_close(codex_scores.quota, 40.0 * (37.0 / 90.0));
    assert_close(codex_scores.capability, 15.0);
    assert_close(codex_scores.cache, 0.0);
    assert_close(codex_scores.context, 2.0);
    assert_close(codex_scores.load, 2.0);
}

#[test]
fn case2_standing_incumbent_holds_with_bonus_then_loses_when_quota_drops() {
    let policy = Policy::default();

    let mut neon_in = base_inputs(Some(70.0), 15.0);
    neon_in.context_used = None;

    let mut claude_in = base_inputs(Some(68.0), 10.0);
    claude_in.quiet_secs = Some(0.0);
    claude_in.lease_secs = 3600.0;
    claude_in.holds_lead = true;
    claude_in.owner_window = true;
    claude_in.context_used = Some(0.2);

    let mut claude = session_candidate(
        "Claude Opus",
        Provider::Claude,
        "sess-claude",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        claude_in,
    );
    claude.incumbent = true;
    claude.incumbent_age_secs = Some(1000.0);

    let neon = seat_candidate(
        "Seat neon-lead",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
        neon_in,
    );

    // Claude with incumbent +10 + holds +8 + cache +10 + window +6 beats neon (even though neon is rung 5).
    let hold_out = elect(&[claude.clone(), neon.clone()], &policy, seed("room-1", 2));
    assert_eq!(hold_out.winner, Some(0));

    // Drop Claude quota close to floor and remove cache/window edge vs high-quota rung-5 seat.
    claude.inputs.quota_left_pct = Some(12.0);
    claude.inputs.quiet_secs = Some(3600.0);
    claude.inputs.owner_window = false;
    claude.inputs.context_used = Some(0.9);
    let mut high_neon = neon;
    high_neon.inputs.quota_left_pct = Some(98.0);

    let lose_out = elect(&[claude, high_neon], &policy, seed("room-1", 3));
    assert_eq!(lose_out.winner, Some(1));
}

#[test]
fn weight_quota_moves_winner() {
    let policy = Policy::default();
    let a = session_candidate(
        "A",
        Provider::Claude,
        "a",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(90.0), 10.0),
    );
    let b = session_candidate(
        "B",
        Provider::Codex,
        "b",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(20.0), 10.0),
    );
    let out = elect(&[a, b], &policy, 1);
    assert_eq!(out.winner, Some(0));
}

#[test]
fn weight_capability_rung5_beats_rung4() {
    let policy = Policy::default();
    let a = session_candidate(
        "Rung4",
        Provider::Codex,
        "a",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(60.0), 10.0),
    );
    let b = session_candidate(
        "Rung5",
        Provider::Claude,
        "b",
        judged(&policy, Some("claude-fable-5-2"), None),
        base_inputs(Some(60.0), 10.0),
    );
    let out = elect(&[a, b], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert!(out.reason.contains("capability"));
}

#[test]
fn weight_warm_cache_moves_winner() {
    let policy = Policy::default();
    let mut a_in = base_inputs(Some(60.0), 10.0);
    a_in.quiet_secs = Some(890.0);
    let mut b_in = base_inputs(Some(60.0), 10.0);
    b_in.quiet_secs = Some(10.0);

    let a = session_candidate(
        "Cold",
        Provider::Codex,
        "a",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        a_in,
    );
    let b = session_candidate(
        "Warm",
        Provider::Claude,
        "b",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        b_in,
    );
    let out = elect(&[a, b], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert!(out.reason.contains("warm cache"));
}

#[test]
fn weight_holds_work_moves_winner() {
    let policy = Policy::default();
    let a_in = base_inputs(Some(60.0), 10.0);
    let mut b_in = base_inputs(Some(60.0), 10.0);
    b_in.holds_lead = true;

    let a = session_candidate(
        "Idle",
        Provider::Codex,
        "a",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        a_in,
    );
    let b = session_candidate(
        "Holds",
        Provider::Claude,
        "b",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        b_in,
    );
    let out = elect(&[a, b], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert!(out.reason.contains("holds the work"));
}

#[test]
fn weight_owner_window_moves_winner() {
    let policy = Policy::default();
    let a_in = base_inputs(Some(60.0), 10.0);
    let mut b_in = base_inputs(Some(60.0), 10.0);
    b_in.owner_window = true;

    let a = session_candidate(
        "Other",
        Provider::Codex,
        "a",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        a_in,
    );
    let b = session_candidate(
        "OwnerWin",
        Provider::Claude,
        "b",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        b_in,
    );
    let out = elect(&[a, b], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert!(out.reason.contains("owner window"));
}

#[test]
fn weight_context_headroom_moves_winner() {
    let policy = Policy::default();
    let mut a_in = base_inputs(Some(60.0), 10.0);
    a_in.context_used = Some(0.95);
    let mut b_in = base_inputs(Some(60.0), 10.0);
    b_in.context_used = None; // unknown session => 0.5 headroom

    let mut strict_policy = policy.clone();
    strict_policy.election.near_tie_points = 0.0;

    let a = session_candidate(
        "Used95",
        Provider::Codex,
        "a",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        a_in,
    );
    let b = session_candidate(
        "UnknownCtx",
        Provider::Claude,
        "b",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        b_in,
    );
    let out = elect(&[a, b], &strict_policy, 1);
    assert_eq!(out.winner, Some(1));
    assert_close(out.ranked[0].scores.as_ref().unwrap().context, 2.0);
    assert_close(out.ranked[1].scores.as_ref().unwrap().context, 0.2);

    // Fresh seat with context_used = None gets full 1.0 headroom (4.0 points), beating 0.90 used (0.4).
    let mut c_in = base_inputs(Some(60.0), 10.0);
    c_in.context_used = Some(0.90);
    let mut seat_in = base_inputs(Some(60.0), 10.0);
    seat_in.context_used = None;
    let c = session_candidate(
        "Used90",
        Provider::Codex,
        "c",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        c_in,
    );
    let seat = seat_candidate(
        "FreshSeat",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-4-neon-high"), None),
        seat_in,
    );
    let out2 = elect(&[c, seat], &Policy::default(), 1);
    assert_eq!(out2.winner, Some(1));
    assert_close(out2.ranked[0].scores.as_ref().unwrap().context, 4.0);
}

#[test]
fn weight_load_moves_winner() {
    let mut policy = Policy::default();
    policy.election.near_tie_points = 0.0;

    let mut a_in = base_inputs(Some(60.0), 10.0);
    a_in.live_runs_launched = 4;
    a_in.max_live_runs = 4;

    let mut b_in = base_inputs(Some(60.0), 10.0);
    b_in.live_runs_launched = 0;
    b_in.max_live_runs = 4;

    let a = session_candidate(
        "Busy",
        Provider::Codex,
        "a",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        a_in,
    );
    let b = session_candidate(
        "IdleLoad",
        Provider::Claude,
        "b",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        b_in,
    );
    let out = elect(&[a, b], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert_close(out.ranked[0].scores.as_ref().unwrap().load, 2.0);
    assert_close(out.ranked[1].scores.as_ref().unwrap().load, 0.0);
}

#[test]
fn incumbent_bonus_keeps_standing_lead() {
    let policy = Policy::default();
    let mut inc = session_candidate(
        "Standing",
        Provider::Claude,
        "inc",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(50.0), 10.0),
    );
    inc.incumbent = true;
    inc.incumbent_age_secs = Some(2000.0);

    let challenger = session_candidate(
        "Challenger",
        Provider::Codex,
        "chal",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(65.0), 10.0),
    );

    let out = elect(&[inc, challenger], &policy, 1);
    assert_eq!(out.winner, Some(0));
    assert_close(out.ranked[0].scores.as_ref().unwrap().incumbent, 10.0);
}

#[test]
fn rung_3_with_100_pct_quota_is_filtered_out() {
    let policy = Policy::default();
    let rung3 = session_candidate(
        "Sonnet High",
        Provider::Claude,
        "sonnet",
        judged(&policy, Some("claude-sonnet-5-5"), Some("high")),
        base_inputs(Some(100.0), 10.0),
    );

    // Alone: loses to nothing (winner is None, reason logged).
    let alone = elect(std::slice::from_ref(&rung3), &policy, 1);
    assert_eq!(alone.winner, None);
    assert_eq!(alone.ranked.len(), 1);
    assert!(alone.ranked[0].scores.is_none());
    assert!(alone.ranked[0]
        .rejected
        .iter()
        .any(|r| r.contains("rung 3") && r.contains("worker class")));
    assert!(alone.reason.contains("filtered"));

    // Against low-quota rung 4: rung 4 wins.
    let rung4 = session_candidate(
        "Opus Low",
        Provider::Claude,
        "opus",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(15.0), 10.0),
    );
    let vs = elect(&[rung3, rung4], &policy, 1);
    assert_eq!(vs.winner, Some(1));
    assert_eq!(vs.ranked[0].label, "Opus Low");
    assert_eq!(vs.ranked[1].label, "Sonnet High");
    assert!(!vs.ranked[1].rejected.is_empty());
}

#[test]
fn rungs_1_2_3_and_unknown_are_filtered_out() {
    let policy = Policy::default();
    let candidates = vec![
        session_candidate(
            "R1",
            Provider::Claude,
            "r1",
            judged(&policy, Some("claude-haiku-5-5"), None),
            base_inputs(Some(90.0), 10.0),
        ),
        session_candidate(
            "R2",
            Provider::Agy,
            "r2",
            judged(&policy, Some("gemini-4-hydrogen-medium"), None),
            base_inputs(Some(90.0), 10.0),
        ),
        session_candidate(
            "R3",
            Provider::Codex,
            "r3",
            judged(&policy, Some("gpt-6.2-sol"), Some("high")),
            base_inputs(Some(90.0), 10.0),
        ),
        session_candidate(
            "RUnknown",
            Provider::Claude,
            "ru",
            judged(&policy, None, None),
            base_inputs(Some(90.0), 10.0),
        ),
        session_candidate(
            "RUnlisted",
            Provider::Claude,
            "rl",
            judged(&policy, Some("mystery-model-1"), None),
            base_inputs(Some(90.0), 10.0),
        ),
    ];
    let out = elect(&candidates, &policy, 1);
    assert_eq!(out.winner, None);
    assert_eq!(out.ranked.len(), 5);
    for row in &out.ranked {
        assert!(row.scores.is_none());
        assert!(!row.rejected.is_empty());
    }
}

#[test]
fn worker_class_rejected_even_if_eligible_flag_flipped() {
    let policy = Policy::default();
    let mut judgment = judged(&policy, Some("claude-sonnet-5-5"), Some("high"));
    judgment.eligible = true;
    assert_eq!(judgment.class, Some(Class::Worker));

    let worker = session_candidate(
        "WorkerFlagFlipped",
        Provider::Claude,
        "wf",
        judgment,
        base_inputs(Some(100.0), 10.0),
    );
    let out = elect(&[worker], &policy, 1);
    assert_eq!(out.winner, None);
    assert!(!out.ranked[0].rejected.is_empty());
}

#[test]
fn hard_filters_each_remove_candidate_and_log_reason() {
    let policy = Policy::default();
    let opus = judged(&policy, Some("claude-opus-5-5"), Some("high"));
    let astra = judged(&policy, Some("gpt-6.2-astra"), Some("high"));
    let orch = judged(&policy, Some("gemini-pro-orchestrator-neon"), None);

    let mut c_live = session_candidate(
        "Dead",
        Provider::Claude,
        "s1",
        opus.clone(),
        base_inputs(Some(80.0), 10.0),
    );
    c_live.filters.live = Err("process dead".to_string());

    let mut c_turn = session_candidate(
        "Unattended",
        Provider::Claude,
        "s2",
        opus.clone(),
        base_inputs(Some(80.0), 10.0),
    );
    c_turn.filters.can_turn = Err("idle past attended window".to_string());

    let mut c_cmd = session_candidate(
        "Worker",
        Provider::Claude,
        "s3",
        opus.clone(),
        base_inputs(Some(80.0), 10.0),
    );
    c_cmd.filters.can_command = Err("worker session".to_string());

    let mut c_model = session_candidate(
        "BadModel",
        Provider::Claude,
        "s4",
        opus.clone(),
        base_inputs(Some(80.0), 10.0),
    );
    c_model.filters.model = Err("never-list model".to_string());

    let mut c_quota_err = session_candidate(
        "GateErr",
        Provider::Claude,
        "s5",
        opus.clone(),
        base_inputs(Some(80.0), 10.0),
    );
    c_quota_err.filters.quota = Err("quota gate blocked".to_string());

    let c_floor = session_candidate(
        "UnderFloor",
        Provider::Claude,
        "s6",
        opus,
        base_inputs(Some(10.0), 10.0),
    );

    let mut c_5h_in = base_inputs(Some(80.0), 10.0);
    c_5h_in.quota_5h_left_pct = Some(9.5);
    let c_5h = session_candidate("Under5h", Provider::Claude, "s7", astra.clone(), c_5h_in);

    let c_unk_quota = session_candidate(
        "UnknownQuota",
        Provider::Codex,
        "s8",
        astra.clone(),
        base_inputs(None, 10.0),
    );
    let c_valid = session_candidate(
        "Valid",
        Provider::Agy,
        "s9",
        orch,
        base_inputs(Some(75.0), 15.0),
    );

    let out = elect(
        &[
            c_live,
            c_turn,
            c_cmd,
            c_model,
            c_quota_err,
            c_floor,
            c_5h,
            c_unk_quota,
            c_valid,
        ],
        &policy,
        1,
    );
    assert_eq!(out.winner, Some(8));
    assert_eq!(out.ranked[0].label, "Valid");

    let by_label = |name: &str| out.ranked.iter().find(|r| r.label == name).unwrap();
    assert!(by_label("Dead").rejected[0].contains("process dead"));
    assert!(by_label("Unattended").rejected[0].contains("idle past attended window"));
    assert!(by_label("Worker").rejected[0].contains("worker session"));
    assert!(by_label("BadModel").rejected[0].contains("never-list model"));
    assert!(by_label("GateErr").rejected[0].contains("quota gate blocked"));
    assert!(by_label("UnderFloor").rejected[0].contains("weekly quota"));
    assert!(by_label("Under5h").rejected[0].contains("5h quota"));
    assert!(by_label("UnknownQuota").rejected[0].contains("weekly quota unknown"));

    // When NO candidate has a known quota reading, unknown quota does not filter.
    let only_unknown = session_candidate(
        "OnlyUnk",
        Provider::Codex,
        "s10",
        astra,
        base_inputs(None, 10.0),
    );
    let out_unk = elect(&[only_unknown], &policy, 1);
    assert_eq!(out_unk.winner, Some(0));
}

#[test]
fn t4_hold_preserves_other_hard_rejections_and_ordinary_elections() {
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
    incumbent.active_interactive_incumbent = true;
    let challenger = session_candidate(
        "Challenger",
        Provider::Claude,
        "challenger",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(90.0), 10.0),
    );
    let ordinary = elect(&[incumbent.clone(), challenger.clone()], &policy, 1);
    assert_eq!(ordinary.winner, Some(1));
    let held = elect_challenge(&[incumbent.clone(), challenger.clone()], &policy, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_active_turn);
    assert!(held.ranked[0].scores.is_none());
    assert_eq!(held.ranked[1], ordinary.ranked[0]);

    let mut cases = Vec::new();
    for left in [f64::NAN, f64::INFINITY, 9.0, 10.0, 14.0, 101.0] {
        let mut candidate = incumbent.clone();
        candidate.inputs.quota_left_pct = Some(left);
        cases.push(candidate);
    }
    for left in [f64::NAN, 9.0, 101.0] {
        let mut candidate = incumbent.clone();
        candidate.inputs.quota_5h_left_pct = Some(left);
        cases.push(candidate);
    }
    for filters in [
        Filters {
            live: Err("dead".into()),
            ..Filters::ok()
        },
        Filters {
            can_turn: Err("unattended".into()),
            ..Filters::ok()
        },
        Filters {
            can_command: Err("worker".into()),
            ..Filters::ok()
        },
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
    let mut idle = incumbent.clone();
    idle.active_interactive_incumbent = false;
    cases.push(idle);
    let mut headless = incumbent.clone();
    headless.mode = Mode::Headless;
    cases.push(headless);
    let mut seat = incumbent.clone();
    seat.seat_lane = Some("seat".into());
    cases.push(seat);
    for candidate in cases {
        let candidates = [candidate, challenger.clone()];
        let ordinary = elect(&candidates, &policy, 1);
        let challenged = elect_challenge(&candidates, &policy, 1, 5.);
        assert!(!challenged.held_by_active_turn);
        assert_eq!(challenged.winner, ordinary.winner);
        assert_eq!(challenged.reason, ordinary.reason);
        assert_eq!(challenged.ranked[1].rejected, ordinary.ranked[1].rejected);
    }

    let mut disabled = policy.clone();
    disabled.election.challenge = false;
    let candidates = [incumbent.clone(), challenger.clone()];
    let held = elect_challenge(&candidates, &disabled, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_active_turn);
    incumbent.incumbent_age_secs = Some(899.);
    let candidates = [incumbent.clone(), challenger.clone()];
    let held = elect_challenge(&candidates, &policy, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_active_turn);

    // With no known weekly reading, the existing unknown-quota scoring stays intact.
    incumbent.incumbent_age_secs = Some(901.);
    let alone = [incumbent];
    assert_eq!(
        elect_challenge(&alone, &policy, 1, 5.),
        elect(&alone, &policy, 1)
    );
}

#[test]
fn t4_healthy_hold_preserves_scores_and_existing_policy_holds() {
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
    incumbent.active_interactive_incumbent = true;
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
    let held = elect_challenge(&candidates, &policy, 1, 5.);
    assert_eq!(held.winner, Some(0));
    assert!(held.held_by_active_turn);
    assert_eq!(held.ranked[0], ranked.ranked[1]);
    assert_eq!(held.ranked[1], ranked.ranked[0]);
    assert_eq!(
        serde_json::to_value(&held).unwrap()["held_by_active_turn"],
        true
    );
    assert!(serde_json::to_value(&ranked)
        .unwrap()
        .get("held_by_active_turn")
        .is_none());

    let mut disabled = policy.clone();
    disabled.election.challenge = false;
    assert_eq!(
        elect_challenge(&candidates, &disabled, 1, 5.),
        elect(&candidates, &disabled, 1)
    );
    incumbent.incumbent_age_secs = Some(899.);
    let candidates = [incumbent.clone(), challenger.clone()];
    assert_eq!(
        elect_challenge(&candidates, &policy, 1, 5.),
        elect(&candidates, &policy, 1)
    );

    incumbent.incumbent_age_secs = Some(901.);
    incumbent.inputs.quota_left_pct = Some(15.);
    let candidates = [incumbent.clone(), challenger.clone()];
    assert!(elect_challenge(&candidates, &policy, 1, 5.).held_by_active_turn);
    assert_eq!(
        elect_challenge(&candidates, &policy, 1, 6.),
        elect(&candidates, &policy, 1)
    );

    incumbent.inputs.quota_left_pct = Some(99.);
    let candidates = [incumbent, challenger];
    assert_eq!(
        elect_challenge(&candidates, &policy, 1, 5.),
        elect(&candidates, &policy, 1)
    );
}

#[test]
fn min_term_blocks_challenge_at_899s_and_allows_at_900s() {
    let policy = Policy::default();

    let mut inc = session_candidate(
        "Incumbent",
        Provider::Claude,
        "inc",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(15.0), 10.0),
    );
    inc.incumbent = true;
    inc.incumbent_age_secs = Some(899.0);

    let challenger = seat_candidate(
        "Challenger",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
        base_inputs(Some(95.0), 15.0),
    );

    let blocked = elect(&[inc.clone(), challenger.clone()], &policy, 1);
    assert_eq!(blocked.winner, Some(0));
    assert!(blocked.held_by_min_term);
    assert!(blocked.reason.contains("min term"));

    inc.incumbent_age_secs = Some(900.0);
    let allowed = elect(&[inc, challenger], &policy, 1);
    assert_eq!(allowed.winner, Some(1));
    assert!(!allowed.held_by_min_term);
}

#[test]
fn min_term_ignored_when_incumbent_under_quota_floor() {
    let policy = Policy::default();
    let mut inc = session_candidate(
        "Incumbent",
        Provider::Claude,
        "inc",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(8.0), 10.0),
    );
    inc.incumbent = true;
    inc.incumbent_age_secs = Some(60.0);

    let challenger = seat_candidate(
        "Challenger",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
        base_inputs(Some(90.0), 15.0),
    );

    let out = elect(&[inc, challenger], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert!(!out.held_by_min_term);
}

#[test]
fn min_term_ignored_when_incumbent_drops_to_worker_rung() {
    let policy = Policy::default();
    let mut inc = session_candidate(
        "Incumbent",
        Provider::Claude,
        "inc",
        judged(&policy, Some("claude-sonnet-5-5"), Some("high")),
        base_inputs(Some(90.0), 10.0),
    );
    inc.incumbent = true;
    inc.incumbent_age_secs = Some(60.0);

    let challenger = session_candidate(
        "Challenger",
        Provider::Codex,
        "chal",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(50.0), 10.0),
    );

    let out = elect(&[inc, challenger], &policy, 1);
    assert_eq!(out.winner, Some(1));
    assert!(!out.held_by_min_term);
}

#[test]
fn challenge_disabled_keeps_eligible_incumbent() {
    let mut policy = Policy::default();
    policy.election.challenge = false;

    let mut inc = session_candidate(
        "Incumbent",
        Provider::Claude,
        "inc",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(15.0), 10.0),
    );
    inc.incumbent = true;
    inc.incumbent_age_secs = Some(5000.0);

    let challenger = seat_candidate(
        "Challenger",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
        base_inputs(Some(95.0), 15.0),
    );

    let out = elect(&[inc, challenger], &policy, 1);
    assert_eq!(out.winner, Some(0));
    assert!(!out.held_by_min_term);
    assert!(out.reason.contains("challenge disabled"));
}

#[test]
fn near_tie_tiebreak_uses_prefer_order() {
    let policy = Policy::default();
    // Same capability, slightly higher score for Claude, but within 3.0 near-tie band.
    // Default prefer is [Codex, Agy, Claude], so Codex wins the near-tie.
    let claude = session_candidate(
        "Claude",
        Provider::Claude,
        "c1",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(52.0), 10.0),
    );
    let codex = session_candidate(
        "Codex",
        Provider::Codex,
        "x1",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(50.0), 10.0),
    );
    let out = elect(&[claude, codex], &policy, seed("room-1", 1));
    assert_eq!(out.winner, Some(1));
    assert_eq!(out.tie, Some("prefer"));
    assert!(out.reason.contains("prefer order"));
}

#[test]
fn near_tie_outside_threshold_uses_score() {
    let policy = Policy::default();
    // Delta quota = 40 * (20 / 90) = 8.89 > 3.0: Claude wins on score despite prefer order.
    let claude = session_candidate(
        "Claude",
        Provider::Claude,
        "c1",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(70.0), 10.0),
    );
    let codex = session_candidate(
        "Codex",
        Provider::Codex,
        "x1",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(50.0), 10.0),
    );
    let out = elect(&[claude, codex], &policy, seed("room-1", 1));
    assert_eq!(out.winner, Some(0));
    assert_eq!(out.tie, None);
}

#[test]
fn near_tie_same_prefer_rank_uses_seeded_draw() {
    let policy = Policy::default();
    let astra = judged(&policy, Some("gpt-6.2-astra"), Some("high"));
    let c1 = session_candidate(
        "Codex A",
        Provider::Codex,
        "x1",
        astra.clone(),
        base_inputs(Some(50.0), 10.0),
    );
    let c2 = session_candidate(
        "Codex B",
        Provider::Codex,
        "x2",
        astra,
        base_inputs(Some(50.0), 10.0),
    );
    let s = seed("room-1", 7);
    let out1 = elect(&[c1.clone(), c2.clone()], &policy, s);
    let out2 = elect(&[c1, c2], &policy, s);
    assert_eq!(out1.winner, out2.winner);
    assert_eq!(out1.tie, Some("draw"));
    assert!(out1.reason.contains("seeded draw"));
}

#[test]
fn prefer_mode_order_puts_codex_first() {
    let mut policy = Policy::default();
    policy.election.prefer_mode = PreferMode::Order;

    let neon = seat_candidate(
        "Seat neon-lead",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
        base_inputs(Some(95.0), 15.0),
    );
    let codex = session_candidate(
        "Codex Astra",
        Provider::Codex,
        "x1",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(47.0), 10.0),
    );
    let out = elect(&[neon, codex], &policy, seed("room-1", 1));
    assert_eq!(out.winner, Some(1));
    assert!(out.reason.contains("prefer order"));
}

#[test]
fn prefer_mode_off_uses_seeded_draw() {
    let mut policy = Policy::default();
    policy.election.prefer_mode = PreferMode::Off;

    let claude = session_candidate(
        "Claude",
        Provider::Claude,
        "c1",
        judged(&policy, Some("claude-opus-5-5"), Some("high")),
        base_inputs(Some(50.0), 10.0),
    );
    let codex = session_candidate(
        "Codex",
        Provider::Codex,
        "x1",
        judged(&policy, Some("gpt-6.2-astra"), Some("high")),
        base_inputs(Some(50.0), 10.0),
    );
    let s = seed("room-1", 3);
    let out = elect(&[claude.clone(), codex.clone()], &policy, s);
    let out_rev = elect(&[codex, claude], &policy, s);
    assert_eq!(out.tie, Some("draw"));
    assert_eq!(out_rev.tie, Some("draw"));
    assert_eq!(
        out.ranked[0].session.as_deref(),
        out_rev.ranked[0].session.as_deref()
    );
}

#[test]
fn determinism_over_all_permutations() {
    let policy = Policy::default();
    let s = seed("room-perm", 12);
    let base = vec![
        session_candidate(
            "Claude",
            Provider::Claude,
            "s-claude",
            judged(&policy, Some("claude-opus-5-5"), Some("high")),
            base_inputs(Some(52.0), 10.0),
        ),
        session_candidate(
            "Codex",
            Provider::Codex,
            "s-codex",
            judged(&policy, Some("gpt-6.2-astra"), Some("high")),
            base_inputs(Some(51.0), 10.0),
        ),
        seat_candidate(
            "Neon",
            Provider::Agy,
            "neon-lead",
            judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
            base_inputs(Some(92.0), 15.0),
        ),
        session_candidate(
            "Sonnet",
            Provider::Claude,
            "s-sonnet",
            judged(&policy, Some("claude-sonnet-5-5"), Some("high")),
            base_inputs(Some(99.0), 10.0),
        ),
    ];

    let baseline = elect(&base, &policy, s);
    let baseline_order: Vec<&str> = baseline.ranked.iter().map(|r| r.label.as_str()).collect();
    let baseline_winner = baseline.winner.map(|idx| base[idx].label.clone());

    // All 24 permutations of 4 candidates.
    for a in 0..4 {
        for b in 0..4 {
            if b == a {
                continue;
            }
            for c in 0..4 {
                if c == a || c == b {
                    continue;
                }
                let d = 6 - a - b - c;
                let perm = vec![
                    base[a].clone(),
                    base[b].clone(),
                    base[c].clone(),
                    base[d].clone(),
                ];
                let out = elect(&perm, &policy, s);
                let order: Vec<&str> = out.ranked.iter().map(|r| r.label.as_str()).collect();
                let winner_label = out.winner.map(|idx| perm[idx].label.clone());
                assert_eq!(order, baseline_order);
                assert_eq!(winner_label, baseline_winner);
                assert_eq!(out.reason, baseline.reason);
            }
        }
    }
}

#[test]
fn seed_and_jitter_are_deterministic_and_bounded() {
    let s1 = seed("room-a", 5);
    let s2 = seed("room-a", 5);
    let s3 = seed("room-a", 6);
    assert_eq!(s1, s2);
    assert_ne!(s1, s3);

    let j1 = jitter_ms("room-a", 5, "sess-1");
    let j2 = jitter_ms("room-a", 5, "sess-1");
    assert_eq!(j1, j2);
    assert!(j1 < 2_000);
}

#[test]
fn table_and_scores_json_render_cleanly() {
    let policy = Policy::default();
    let good = seat_candidate(
        "Seat neon-lead",
        Provider::Agy,
        "neon-lead",
        judged(&policy, Some("gemini-pro-orchestrator-neon"), None),
        base_inputs(Some(90.0), 15.0),
    );
    let bad = session_candidate(
        "Worker Sonnet",
        Provider::Claude,
        "s-bad",
        judged(&policy, Some("claude-sonnet-5-5"), Some("high")),
        base_inputs(Some(99.0), 10.0),
    );
    let out = elect(&[bad, good], &policy, seed("room-tbl", 1));
    let rendered = table(&out);
    assert!(rendered.contains("Seat neon-lead"));
    assert!(rendered.contains("Worker Sonnet"));
    assert!(rendered.contains("filtered:"));
    assert!(rendered.contains("Winner: Seat neon-lead"));

    let json = scores_json(&out).unwrap();
    let parsed: Vec<Scored> = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.len(), 2);
}

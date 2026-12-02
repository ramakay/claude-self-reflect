use super::*;

#[test]
fn policy_defaults_match_design_16_and_9_4() {
    let policy = Policy::default();
    assert_eq!(policy.ladder.lead_min_rung, 4);
    assert_eq!(policy.ladder.default_effort, Effort::High);
    assert_eq!(policy.ladder.rules.len(), 18);

    assert_eq!(policy.lease.claude_1h, 3_600);
    assert_eq!(policy.lease.claude_5m, 300);
    assert_eq!(policy.lease.codex, 900);
    assert_eq!(policy.lease.agy, 900);
    assert_eq!(policy.lease.default, 900);

    assert_eq!(
        policy.election.prefer,
        vec![Provider::Codex, Provider::Agy, Provider::Claude]
    );
    assert_eq!(policy.election.prefer_mode, PreferMode::Tiebreak);
    assert_eq!(policy.election.near_tie_points, 3.0);
    assert_eq!(policy.election.min_term_secs, 900);
    assert_eq!(policy.election.attended_secs, 1_800);
    assert_eq!(policy.election.pickup_secs, 600);
    assert!(policy.election.challenge);

    let w = &policy.election.weights;
    assert_eq!(w.quota, 40.0);
    assert_eq!(w.capability, 30.0);
    assert_eq!(w.cache, 10.0);
    assert_eq!(w.holds, 8.0);
    assert_eq!(w.owner_window, 6.0);
    assert_eq!(w.context, 4.0);
    assert_eq!(w.load, 2.0);
    assert_eq!(w.incumbent, 10.0);
    let non_incumbent_sum =
        w.quota + w.capability + w.cache + w.holds + w.owner_window + w.context + w.load;
    assert_eq!(non_incumbent_sum, 100.0);

    assert_eq!(policy.seat.settle_secs, 20);
    assert_eq!(policy.seat.min_gap_secs, 60);
    assert_eq!(policy.seat.max_wakes_per_hour, 20);
    assert_eq!(policy.seat.loop_input_tokens, 600_000);
}

#[test]
fn load_missing_file_returns_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let policy = Policy::load(tmp.path()).unwrap();
    assert_eq!(policy, Policy::default());
}

#[test]
fn load_partial_override_preserves_other_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        path(tmp.path()),
        r#"
[lease]
codex = 1800

[election]
prefer_mode = "order"
challenge = false

[election.weights]
quota = 50
capability = 20
"#,
    )
    .unwrap();

    let policy = Policy::load(tmp.path()).unwrap();
    assert_eq!(policy.lease.codex, 1_800);
    assert_eq!(policy.lease.claude_1h, 3_600);
    assert_eq!(policy.lease.agy, 900);
    assert_eq!(policy.election.prefer_mode, PreferMode::Order);
    assert!(!policy.election.challenge);
    assert_eq!(policy.election.weights.quota, 50.0);
    assert_eq!(policy.election.weights.capability, 20.0);
    assert_eq!(policy.election.weights.cache, 10.0);
    assert_eq!(policy.ladder.rules.len(), 18);
    assert_eq!(policy.seat.max_wakes_per_hour, 20);
}

#[test]
fn load_full_custom_policy_parses_all_sections() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        path(tmp.path()),
        r#"
[ladder]
lead_min_rung = 5
default_effort = "xhigh"

[[ladder.rules]]
family = "hydrogen"
rung = 5
min_effort = "high"

[lease]
claude_1h = 7200
claude_5m = 600
codex = 1800
agy = 1200
default = 1500

[election]
prefer = ["agy", "claude"]
prefer_mode = "off"
near_tie_points = 5
min_term_secs = 1200
attended_secs = 3600
pickup_secs = 300
challenge = false

[election.weights]
quota = 35
capability = 35
cache = 10
holds = 6
owner_window = 6
context = 4
load = 4
incumbent = 15

[seat]
settle_secs = 15
min_gap_secs = 90
max_wakes_per_hour = 12
loop_input_tokens = 450000
"#,
    )
    .unwrap();

    let policy = Policy::load(tmp.path()).unwrap();
    assert_eq!(policy.ladder.lead_min_rung, 5);
    assert_eq!(policy.ladder.default_effort, Effort::Xhigh);
    assert_eq!(policy.ladder.rules.len(), 1);
    assert_eq!(policy.ladder.rules[0].family, "hydrogen");
    assert_eq!(policy.ladder.rules[0].rung, 5);
    assert_eq!(policy.ladder.rules[0].min_effort, Some(Effort::High));
    assert_eq!(policy.lease.claude_1h, 7_200);
    assert_eq!(policy.lease.claude_5m, 600);
    assert_eq!(policy.lease.codex, 1_800);
    assert_eq!(policy.lease.agy, 1_200);
    assert_eq!(policy.lease.default, 1_500);
    assert_eq!(
        policy.election.prefer,
        vec![Provider::Agy, Provider::Claude]
    );
    assert_eq!(policy.election.prefer_mode, PreferMode::Off);
    assert_eq!(policy.election.near_tie_points, 5.0);
    assert_eq!(policy.election.min_term_secs, 1_200);
    assert_eq!(policy.election.attended_secs, 3_600);
    assert_eq!(policy.election.pickup_secs, 300);
    assert!(!policy.election.challenge);
    assert_eq!(policy.election.weights.incumbent, 15.0);
    assert_eq!(policy.seat.settle_secs, 15);
    assert_eq!(policy.seat.min_gap_secs, 90);
    assert_eq!(policy.seat.max_wakes_per_hour, 12);
    assert_eq!(policy.seat.loop_input_tokens, 450_000);
}

#[test]
fn unknown_keys_error_with_policy_file_name() {
    let cases = [
        "bogus = 1\n",
        "[ladder]\nextra = true\n",
        "[[ladder.rules]]\nfamily = \"opus\"\nrung = 4\nextra = 1\n",
        "[lease]\nopenai = 900\n",
        "[election]\nunknown_flag = true\n",
        "[election.weights]\nneed = 4\n",
        "[seat]\nretry_cap = 3\n",
    ];
    for body in cases {
        let tmp = tempfile::tempdir().unwrap();
        let file = path(tmp.path());
        fs::write(&file, body).unwrap();
        let err = Policy::load(tmp.path()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(FILE_NAME));
    }
}

#[test]
fn invalid_semantic_values_error_with_policy_file_name() {
    let cases = [
        "[ladder]\nlead_min_rung = 0\n",
        "[ladder]\nlead_min_rung = 6\n",
        "[[ladder.rules]]\nfamily = \"   \"\nrung = 4\n",
        "[[ladder.rules]]\nfamily = \"opus\"\nrung = 6\n",
        "[[ladder.rules]]\nfamily = \"opus\"\nrung = 4\nmin_effort = \"high\"\nmax_effort = \"low\"\n",
        "[election]\nnear_tie_points = -1.0\n",
        "[election.weights]\nquota = -5.0\n",
    ];
    for body in cases {
        let tmp = tempfile::tempdir().unwrap();
        let file = path(tmp.path());
        fs::write(&file, body).unwrap();
        let err = Policy::load(tmp.path()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(FILE_NAME));
    }
}

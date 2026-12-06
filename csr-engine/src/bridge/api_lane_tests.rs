use super::*;

fn lane(extra: &str) -> Lane {
    toml::from_str(&format!(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"plain\"\nmax_live = 1\n{extra}"
    ))
    .unwrap()
}

#[test]
fn a_lane_bills_the_plan_unless_it_says_api() {
    let l = lane("model = \"opus\"\n");
    assert_eq!(l.billing, Billing::Plan);
    assert!(!is_api(&l));
    assert_eq!(problem(&l), None);
}

#[test]
fn an_api_lane_reads_billing_cap_and_takes_the_defaults() {
    let l = lane("billing = \"api\"\ncap_usd = 4.5\n");
    assert!(is_api(&l));
    assert_eq!(l.cap_usd, Some(4.5));
    assert_eq!(problem(&l), None);
    assert_eq!(literal_model(&l, ""), DEFAULT_MODEL);
    assert_eq!(advisor(&l).as_deref(), Some(DEFAULT_ADVISOR));
}

#[test]
fn an_api_lane_without_a_cap_is_refused() {
    for extra in [
        "billing = \"api\"\n",
        "billing = \"api\"\ncap_usd = 0\n",
        "billing = \"api\"\ncap_usd = -1\n",
    ] {
        assert_eq!(problem(&lane(extra)).map(|p| p.0), Some("cap_usd"));
    }
}

#[test]
fn advisor_none_turns_it_off_and_a_name_is_passed_on() {
    assert_eq!(
        advisor(&lane(
            "billing = \"api\"\ncap_usd = 1\nadvisor = \"none\"\n"
        )),
        None
    );
    let l = lane("billing = \"api\"\ncap_usd = 1\nadvisor = \"claude-opus-9\"\n");
    assert_eq!(advisor(&l).as_deref(), Some("claude-opus-9"));
}

#[test]
fn only_claude_api_lanes_with_clean_keys_pass() {
    let mut codex = lane("billing = \"api\"\ncap_usd = 1\n");
    codex.provider = Provider::Codex;
    assert_eq!(problem(&codex).map(|p| p.0), Some("billing"));
    let plan = lane("model = \"opus\"\ncap_usd = 2\n");
    assert_eq!(problem(&plan).map(|p| p.0), Some("billing"));
    let bad = lane("billing = \"api\"\ncap_usd = 1\nadvisor = \"-x y\"\n");
    assert_eq!(problem(&bad).map(|p| p.0), Some("advisor"));
    let half = lane("billing = \"api\"\ncap_usd = 1\napi_key_var = \"K\"\n");
    assert_eq!(problem(&half).map(|p| p.0), Some("api_key_var"));
    let none = lane("");
    assert_eq!(problem(&none).map(|p| p.0), Some("model"));
}

#[test]
fn an_api_lane_never_takes_the_lead_job() {
    let l = lane("billing = \"api\"\ncap_usd = 1\njob = \"lead\"\n");
    assert_eq!(problem(&l).map(|p| p.0), Some("job"));
}

#[test]
fn the_room_names_an_api_worker_with_its_lane_and_api() {
    let api = lane("billing = \"api\"\ncap_usd = 1\n");
    assert_eq!(label(&api, "api-sonnet", None), "api-sonnet (API)");
    assert_eq!(
        label(&api, "api-sonnet", Some("review")),
        "review (api-sonnet, API)"
    );
    let plan = lane("model = \"opus\"\n");
    assert_eq!(label(&plan, "writer", None), "writer");
    assert_eq!(label(&plan, "writer", Some("review")), "review");
}

#[test]
fn a_credit_gate_defaults_to_a_five_dollar_floor() {
    let g: Gate = toml::from_str("kind = \"credit\"").unwrap();
    assert!(matches!(g, Gate::Credit { min_left_usd } if min_left_usd == 5.));
    let g: Gate = toml::from_str("kind = \"credit\"\nmin_left_usd = 12.5").unwrap();
    assert!(matches!(g, Gate::Credit { min_left_usd } if min_left_usd == 12.5));
}

fn credit_dir(ledger: &str, live_cap: Option<f64>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    std::fs::write(
        p.join("credit.json"),
        r#"{"amount": 20, "since": "2000-01-01"}"#,
    )
    .unwrap();
    std::fs::write(p.join("ledger.jsonl"), ledger).unwrap();
    if let Some(cap) = live_cap {
        std::fs::create_dir_all(p.join("live")).unwrap();
        let live = format!(
            "{{\"run\":\"x\",\"pid\":{},\"workers\":{{\"w\":{{\"state\":\"running\",\"cap\":{cap}}}}}}}",
            std::process::id()
        );
        std::fs::write(p.join("live/x.json"), live).unwrap();
    }
    dir
}

const NOW: f64 = 1_000_000_000.;

#[test]
fn the_credit_gate_reads_the_ledger_less_running_caps_and_refuses_under_the_floor() {
    let row = format!("{{\"ts\":{},\"cost\":4}}\n", NOW - 100.);
    let none = credit_dir(&row, None);
    assert_eq!(credit_floor_in(none.path(), NOW), Some(16.));
    assert!(!reading_in(Some(none.path()), 5., NOW, 0.).0);
    let running = credit_dir(&row, Some(8.));
    assert_eq!(credit_floor_in(running.path(), NOW), Some(8.));
    assert!(!reading_in(Some(running.path()), 5., NOW, 0.).0);
    let (blocked, said) = reading_in(Some(running.path()), 5., NOW, 4.);
    assert!(blocked);
    assert!(said.contains("$4.00 left"));
}

#[test]
fn the_credit_gate_is_blocked_with_no_credit_on_record_and_names_setup() {
    let empty = tempfile::tempdir().unwrap();
    for dir in [None, Some(empty.path())] {
        let (blocked, said) = reading_in(dir, 5., NOW, 0.);
        assert!(blocked);
        assert!(said.contains("csr-engine companion api setup"));
    }
}

#[test]
fn the_launch_arguments_are_bare_with_a_cap_and_an_advisor() {
    let l = lane("billing = \"api\"\ncap_usd = 2.5\n");
    let mut cmd = Command::new("claude");
    add_args(&mut cmd, &l);
    let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
    assert_eq!(
        args,
        [
            "--bare",
            "--max-budget-usd",
            "2.5",
            "--advisor",
            DEFAULT_ADVISOR
        ]
    );
}

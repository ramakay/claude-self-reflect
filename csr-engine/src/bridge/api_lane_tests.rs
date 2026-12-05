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

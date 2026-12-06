//! An API worker is a managed headless Claude run: the election never counts it as a candidate.
use super::*;

fn api_run(conversation: &str) -> Run {
    serde_json::from_value(serde_json::json!({
        "id": "api1", "lane": "api-sonnet", "worktree": "/tmp/wt", "directory": "/tmp/wt/.csr/r",
        "label": "api-sonnet (API)", "room": "room",
        "lead": {"provider": "claude", "session": "lead", "worktree": "/tmp/wt"},
        "task_key": "k", "conversation": conversation, "provider": "claude",
        "model": "claude-sonnet-5-5", "created": 1.0, "pid": 4242, "start": 7, "argv": "",
        "state": "running", "detail": "", "last_item": "", "grants": [],
        "before": [], "after": [], "attempt": 1
    }))
    .unwrap()
}

#[test]
fn an_api_worker_is_not_an_election_candidate() {
    let runs = [api_run("api-session")];
    // Its session is a managed worker run, so `candidates` marks it "session is a managed worker
    // run" and the election drops it; any other session is not.
    assert!(worker_session(&runs, "api-session", &[]));
    assert!(!worker_session(&runs, "an-interactive-session", &[]));
    // So is its process, when the session id is not captured yet.
    let proc_chain = [scope::ProcInfo {
        pid: 4242,
        ppid: 1,
        started_at_us: 7,
        comm: "claude".into(),
    }];
    assert!(worker_session(&[api_run("")], "unknown", &proc_chain));
}

#[test]
fn a_lane_that_asks_an_api_worker_to_lead_is_refused() {
    let lane: crate::bridge::schema::Lane = toml::from_str(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"k\"\nmax_live = 1\n\
         billing = \"api\"\ncap_usd = 1\njob = \"lead\"\n",
    )
    .unwrap();
    assert_eq!(
        crate::bridge::api_lane::problem(&lane).map(|p| p.0),
        Some("job")
    );
}

fn lane(billing: &str) -> crate::bridge::schema::Lane {
    let cap = if billing == "api" {
        "cap_usd = 1\n"
    } else {
        ""
    };
    toml::from_str(&format!(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"k\"\nmax_live = 1\n\
         model = \"claude-sonnet-5-5\"\nbilling = \"{billing}\"\n{cap}"
    ))
    .unwrap()
}

#[test]
fn an_api_lane_reads_the_credit_not_the_plan_meter() {
    let keep = tempfile::tempdir().unwrap();
    let now = 1_800_000_000.;
    // The plan meter is nearly out (95% used); the credit is $150 of $200.
    std::fs::write(
        keep.path().join("usage-history.jsonl"),
        format!(
            "{{\"kind\":\"seven_day\",\"at\":{},\"used\":95,\"resets\":{}}}\n",
            now - 10.,
            now + 86_400.
        ),
    )
    .unwrap();
    let api = tempfile::tempdir().unwrap();
    std::fs::write(
        api.path().join("credit.json"),
        r#"{"amount": 200, "since": "2000-01-01"}"#,
    )
    .unwrap();
    std::fs::write(
        api.path().join("ledger.jsonl"),
        format!("{{\"ts\":{},\"cost\":50}}\n", now - 100.),
    )
    .unwrap();
    let plan = report::reading_for_lane_in(
        None,
        keep.path(),
        &lane("plan"),
        Provider::Claude,
        Some("claude-sonnet-5-5"),
        Some(api.path()),
        now,
    );
    assert_eq!(plan.weekly_left_pct, Some(5.));
    let api_read = report::reading_for_lane_in(
        None,
        keep.path(),
        &lane("api"),
        Provider::Claude,
        Some("claude-sonnet-5-5"),
        Some(api.path()),
        now,
    );
    assert_eq!(api_read.weekly_left_pct, Some(75.));
    assert!((api_read.weekly_floor_pct - 2.5).abs() < 1e-9);
    // No credit on record: unknown, and the plan meter is not used instead.
    let none = report::reading_for_lane_in(
        None,
        keep.path(),
        &lane("api"),
        Provider::Claude,
        Some("claude-sonnet-5-5"),
        None,
        now,
    );
    assert_eq!(none.weekly_left_pct, None);
    assert_eq!(
        report::quota_group_for_lane(&lane("api"), Provider::Claude, None),
        "API credit"
    );
    assert_eq!(
        report::quota_group_for_lane(&lane("plan"), Provider::Claude, None),
        "Claude"
    );
}

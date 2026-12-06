use super::*;
use chrono::Utc;

fn run(id: &str) -> Run {
    serde_json::from_value(json!({
        "id": id, "lane": "api-sonnet", "worktree": "/tmp/wt", "directory": "/tmp/wt/.csr/r",
        "label": "api-sonnet", "room": "room",
        "lead": {"provider": "claude", "session": "lead", "worktree": "/tmp/wt"},
        "task_key": "k", "conversation": null, "provider": "claude",
        "model": "claude-sonnet-5-5", "created": 1.0, "pid": 0, "start": 0, "argv": "",
        "state": "running", "detail": "", "last_item": "", "grants": [],
        "before": [], "after": [], "attempt": 1
    }))
    .unwrap()
}

fn lane() -> Lane {
    toml::from_str(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"plain\"\nmax_live = 1\nbilling = \"api\"\ncap_usd = 3\n",
    )
    .unwrap()
}

fn outcome() -> Outcome {
    let mut o = Outcome {
        exit: Some(0),
        ..Default::default()
    };
    o.see(&json!({"type": "assistant"}));
    o.see(&json!({
        "type": "result", "subtype": "success", "total_cost_usd": 1.23456,
        "duration_api_ms": 4400, "num_turns": 7,
        "modelUsage": {"claude-sonnet-5-5": {"costUSD": 0.5}, "claude-opus-5-5": {"costUSD": 0.73456}}
    }));
    o
}

#[test]
fn the_row_has_the_fields_of_lanes_py_in_its_order() {
    let row = row(&run("r1"), &lane(), &outcome(), 100., 460.4);
    let keys: std::collections::BTreeSet<_> = row.as_object().unwrap().keys().cloned().collect();
    let wanted: std::collections::BTreeSet<_> = [
        "ts", "run", "id", "lane", "exit", "subtype", "cost", "wall_s", "api_s", "turns", "cap",
        "report", "swept", "model", "advisor", "models", "runner", "tokens",
    ]
    .map(String::from)
    .into();
    assert_eq!(keys, wanted);
    assert_eq!(row["cost"], 1.2346);
    assert_eq!(row["wall_s"], 360);
    assert_eq!(row["api_s"], 4);
    assert_eq!(row["turns"], 7);
    assert_eq!(row["cap"], 3.0);
    assert_eq!(row["subtype"], "success");
    assert_eq!(row["advisor"], "claude-opus-5-5");
    assert_eq!(row["models"]["claude-opus-5-5"], 0.7346);
}

#[test]
fn a_worker_with_no_result_costs_nothing_and_says_why() {
    let o = Outcome {
        exit: Some(1),
        ..Default::default()
    };
    let r = row(&run("r2"), &lane(), &o, 0., 1.);
    assert_eq!(r["cost"], 0.0);
    assert_eq!(r["subtype"], "no-json");
}

#[test]
fn the_pane_reader_sees_the_row_and_the_running_cap() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("credit.json"),
        r#"{"amount": 10, "since": "2000-01-01"}"#,
    )
    .unwrap();
    let (r, l) = (run("r3"), lane());
    live_start(dir.path(), &r, &l, 100.).unwrap();
    let now = 1_000_000_000.;
    let live = crate::companion::api_credit::read_in(dir.path(), now, &Utc).unwrap();
    assert_eq!((live.active, live.running_caps), (1, 3.0));
    finish(dir.path(), &r, &l, &outcome(), now - 400., now - 40.).unwrap();
    let done = crate::companion::api_credit::read_in(dir.path(), now, &Utc).unwrap();
    assert_eq!(done.active, 0);
    assert!((done.left - (10. - 1.2346)).abs() < 1e-9);
    assert!((done.week - 1.2346).abs() < 1e-9);
}

#[test]
fn rows_append_one_line_each_and_leave_earlier_lines_alone() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ledger.jsonl"), "{\"ts\":1,\"cost\":2}\n").unwrap();
    let (r, l) = (run("r4"), lane());
    finish(dir.path(), &r, &l, &outcome(), 1., 2.).unwrap();
    finish(dir.path(), &r, &l, &outcome(), 1., 3.).unwrap();
    let text = std::fs::read_to_string(dir.path().join("ledger.jsonl")).unwrap();
    assert_eq!(text.lines().count(), 3);
    assert!(text
        .lines()
        .all(|l| serde_json::from_str::<Value>(l).is_ok()));
}

#[test]
fn a_bridge_row_gives_the_pane_the_figures_lanes_py_gives() {
    // `lanes.py credit 200 --since 2026-12-01` and this one row: `lanes.py status --json` said
    // credit_left 198.77, today 1.23, week 1.23 (Sat 2026-12-05).
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("credit.json"),
        "{\n \"amount\": 200.0,\n \"since\": \"2026-12-01\"\n}",
    )
    .unwrap();
    let now = 1_796_506_736.;
    let mut o = outcome();
    o.result.as_mut().unwrap()["total_cost_usd"] = json!(1.2345);
    let row = row(&run("r1"), &lane(), &o, now - 102., now - 60.);
    append(dir.path(), &row).unwrap();
    let c = crate::companion::api_credit::read_in(dir.path(), now, &Utc).unwrap();
    assert!((c.left - 198.7655).abs() < 1e-9);
    assert!((c.week - 1.2345).abs() < 1e-9);
    assert_eq!(c.active, 0);
}

use super::*;
use crate::companion::console_balance as cb;

const NOW: f64 = 1_800_000_000.;

/// A keep folder with the plan's weekly meter at `plan_used`% and agy's Claude/GPT pool at
/// `agy_left` (0..1), either optional.
fn keep(plan_used: Option<f64>, agy_left: Option<f64>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    if let Some(used) = plan_used {
        let line = format!(
            "{{\"kind\":\"seven_day\",\"at\":{},\"used\":{used},\"resets\":{}}}\n",
            NOW - 10.,
            NOW + 86_400.
        );
        std::fs::write(dir.path().join("usage-history.jsonl"), line).unwrap();
    }
    if let Some(left) = agy_left {
        let body = serde_json::json!({
            "at": NOW - 10.,
            "groups": [{"name": "Claude and GPT models",
                        "buckets": [{"window": "weekly", "left": left, "resets": NOW + 86_400.}]}]
        });
        std::fs::write(dir.path().join("agy-usage.json"), body.to_string()).unwrap();
    }
    dir
}

fn lanes(amount: f64, spent: f64) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("credit.json"),
        format!("{{\"amount\": {amount}, \"since\": \"2000-01-01\"}}"),
    )
    .unwrap();
    let row = if spent > 0. {
        format!("{{\"ts\":{},\"cost\":{spent}}}\n", NOW - 100.)
    } else {
        String::new()
    };
    std::fs::write(dir.path().join("ledger.jsonl"), row).unwrap();
    dir
}

fn read(keep: &Path, lanes: Option<&Path>, home: Option<&Path>) -> Capacity {
    read_in(
        None,
        keep,
        ApiSources {
            lanes_dir: lanes,
            home,
        },
        NOW,
    )
}

#[test]
fn the_line_names_the_plan_agy_and_the_api_credit() {
    let keep = keep(Some(84.), Some(0.82));
    let api = lanes(200., 0.);
    let c = read(keep.path(), Some(api.path()), None);
    assert!(
        c.line().as_deref()
            == Some(
                "Left: Claude plan 16% · agy Claude/GPT 82% · agy Gemini ? · Codex ? · API $200"
            ),
        "room capacity display"
    );
    assert!(!c.api.console);
}

#[test]
fn an_unread_source_says_a_question_mark_and_nothing_read_says_nothing() {
    let keep = keep(Some(50.), None);
    let c = read(keep.path(), None, None);
    assert!(
        c.line().as_deref()
            == Some("Left: Claude plan 50% · agy Claude/GPT ? · agy Gemini ? · Codex ? · API ?"),
        "room capacity display"
    );
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(read(empty.path(), None, None).line(), None);
    assert_eq!(read(empty.path(), None, None).words(), None);
}

#[test]
fn the_connected_console_wallet_beats_the_ledger() {
    let keep = keep(Some(84.), Some(0.82));
    let api = lanes(200., 150.);
    let home = tempfile::tempdir().unwrap();
    let pin = cb::Pin {
        uuid: "org-1".into(),
        name: "Acme".into(),
    };
    cb::save_pin(home.path(), &pin).unwrap();
    let cache = cb::Cache {
        attempted_at: NOW - 60.,
        fetched_at: NOW - 60.,
        state: cb::State::Connected,
        org_uuid: "org-1".into(),
        org_name: "Acme".into(),
        balance: cb::parse_credits(r#"{"amount":1842,"currency":"USD"}"#, NOW),
    };
    cb::write_cache(home.path(), &cache).unwrap();
    let c = read(keep.path(), Some(api.path()), Some(home.path()));
    assert_eq!(c.api.left, Some(18.42));
    assert!(c.api.console);
    assert!(c.line().unwrap().ends_with("API $18.42"));
    let ledger = read(keep.path(), Some(api.path()), None);
    assert_eq!(ledger.api.left, Some(50.));
}

#[test]
fn a_low_plan_names_agy_and_the_api_lane_before_another_vendor() {
    let keep = keep(Some(95.), Some(0.82));
    let api = lanes(200., 0.);
    let c = read(keep.path(), Some(api.path()), None);
    let advice = c.advice().unwrap();
    assert!(advice.contains("Claude plan is low (5% left"));
    let (agy, lane) = (
        advice
            .find("agy Opus (82% left) for a lead or interactive work")
            .unwrap(),
        advice
            .find("an API lane ($200 left) for headless workers")
            .unwrap(),
    );
    assert!(agy < lane);
    assert!(!advice.contains("Codex"));
    let words = c.words().unwrap();
    assert!(words.starts_with(
        "Left: Claude plan 5% · agy Claude/GPT 82% · agy Gemini ? · Codex ? · API $200. Claude plan is low"
    ));
}

#[test]
fn the_advice_follows_which_sources_have_room() {
    let api_only = read(
        keep(Some(95.), Some(0.04)).path(),
        Some(lanes(200., 0.).path()),
        None,
    );
    let said = api_only.advice().unwrap();
    assert!(said.contains("an API lane ($200 left) for headless workers"));
    assert!(!said.contains("agy Opus"));
    let agy_only = read(
        keep(Some(95.), Some(0.82)).path(),
        Some(lanes(200., 198.).path()),
        None,
    );
    let said = agy_only.advice().unwrap();
    assert!(said.contains("agy Opus (82% left)"));
    assert!(!said.contains("API lane"));
    let none = read(
        keep(Some(95.), Some(0.04)).path(),
        Some(lanes(200., 198.).path()),
        None,
    );
    assert!(none
        .advice()
        .unwrap()
        .contains("move work to Codex or Gemini"));
}

#[test]
fn a_plan_with_room_or_unread_gives_no_advice() {
    let ok = read(keep(Some(40.), Some(0.5)).path(), None, None);
    assert_eq!(ok.advice(), None);
    let unread = read(keep(None, Some(0.5)).path(), None, None);
    assert_eq!(unread.advice(), None);
}

#[test]
fn floors_come_from_the_configured_gates() {
    let gates: Gates = toml::from_str(
        r#"
[claude-week]
kind = "reading"
group = "Claude"
window = "weekly"
min_left_pct = 30
max_age_secs = 3600
[api-credit]
kind = "credit"
min_left_usd = 50
"#,
    )
    .unwrap();
    let keep = keep(Some(75.), Some(0.5));
    let api = lanes(200., 160.);
    let c = read_in(
        Some(&gates),
        keep.path(),
        ApiSources {
            lanes_dir: Some(api.path()),
            home: None,
        },
        NOW,
    );
    assert_eq!(c.plan.floor, 30.);
    assert_eq!(c.plan.has_room(), Some(false));
    assert_eq!(c.api.floor, 50.);
    assert_eq!(c.api.has_room(), Some(false));
}

#[test]
fn the_owners_eighty_percent_cap_makes_a_plan_at_84_percent_used_low() {
    // The owner's file: a command gate with `--cap 80` on the plan (floor 20% left).
    let keep = keep(Some(84.), Some(0.82));
    std::fs::write(
        keep.path().join("bridge.toml"),
        r#"
[gates.claude-cap]
kind = "command"
argv = ["/opt/bin/claude-usage.sh", "--cap", "80"]
block_exit = 1
unknown_exit = 2
on_unknown = "block"
when = ["before"]
"#,
    )
    .unwrap();
    let c = super::read(None, keep.path(), NOW);
    assert_eq!(c.plan.floor, 20.);
    assert_eq!(c.plan.has_room(), Some(false));
    let said = c.advice().unwrap();
    assert!(said.contains("Claude plan is low (16% left, floor 20%)"));
    assert!(said.contains("agy Opus (82% left)"));
    // Without the owner's file the default floor is 10%, and 16% left has room.
    let plain = self::keep(Some(84.), Some(0.82));
    assert_eq!(super::read(None, plain.path(), NOW).advice(), None);
}

#[test]
fn the_strictest_floor_for_the_plan_wins_and_other_groups_ignore_command_gates() {
    let gates: Gates = toml::from_str(
        r#"
[claude]
kind = "reading"
group = "Claude"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600
[claude-cap]
kind = "command"
argv = ["claude-usage.sh", "--cap", "70"]
block_exit = 1
unknown_exit = 2
on_unknown = "block"
when = ["before"]
[claude-pct]
kind = "command"
argv = ["/bin/true"]
min_left_pct = 12
block_exit = 1
unknown_exit = 2
on_unknown = "block"
when = ["before"]
"#,
    )
    .unwrap();
    assert_eq!(pct_floor(Some(&gates), "Claude"), 30.);
    assert_eq!(pct_floor(Some(&gates), "Claude and GPT models"), 10.);
    assert_eq!(pct_floor(None, "Claude"), 10.);
    assert_eq!(
        claude_command_floor(&["/bin/echo".into(), "--cap".into(), "80".into()], None),
        None
    );
    assert_eq!(
        claude_command_floor(
            &["claude-usage.sh".into(), "--cap".into(), "101".into()],
            None
        ),
        None
    );
}

#[test]
fn the_credit_gate_as_percent_of_the_credit() {
    let api = lanes(200., 150.);
    let (left, floor) = api_percent_in(None, api.path(), NOW).unwrap();
    assert!((left - 25.).abs() < 1e-9);
    assert!((floor - 2.5).abs() < 1e-9);
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(api_percent_in(None, empty.path(), NOW), None);
}

#[test]
fn dollars_are_whole_when_whole() {
    assert_eq!(dollars(200.), "$200");
    assert_eq!(dollars(18.42), "$18.42");
    assert_eq!(dollars(5.5), "$5.50");
    assert_eq!(dollars(-3.2), "-$3.20");
}

#[test]
fn all_five_pools_read_left_and_json_stays_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let history = format!(
        "{{\"kind\":\"seven_day\",\"at\":{},\"used\":8,\"resets\":{}}}\n\
         {{\"kind\":\"codex:weekly\",\"at\":{},\"used\":69,\"resets\":{}}}\n",
        NOW - 10.,
        NOW + 86_400.,
        NOW - 10.,
        NOW + 86_400.,
    );
    std::fs::write(dir.path().join("usage-history.jsonl"), history).unwrap();
    let agy = serde_json::json!({
        "at": NOW - 10.,
        "groups": [
            {"name": "Claude and GPT models", "buckets": [{"window": "weekly", "left": 0.82, "resets": NOW + 86_400.}]},
            {"name": "Gemini Models", "buckets": [
                {"window": "weekly", "left": 0.3079, "resets": NOW + 86_400.},
                {"window": "5h", "left": 0.9937, "resets": NOW + 3600.}]}
        ]
    });
    std::fs::write(dir.path().join("agy-usage.json"), agy.to_string()).unwrap();
    let api = lanes(23.80, 0.);
    let c = read(dir.path(), Some(api.path()), None);
    assert!(c.line().as_deref() == Some(
            "Left: Claude plan 92% · agy Claude/GPT 82% · agy Gemini 31% wk · 99% 5h · Codex 31% · API $23.80"
        ), "room capacity display");
    assert!(
        c.pane_line().as_deref()
            == Some("Left: plan 92 · agyC 82 · agyG wk31/5h99 · Cx 31 · API $23.80"),
        "room capacity display"
    );
    let json = serde_json::to_value(c).unwrap();
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert!(keys == ["agy", "api", "plan"], "room capacity display");
}

#[test]
fn only_the_current_five_hour_bucket_still_produces_a_capacity_line() {
    let dir = tempfile::tempdir().unwrap();
    let agy = serde_json::json!({"at": NOW, "groups": [{
        "name": "Gemini Models", "buckets": [
            {"window": "weekly", "left": 0.3079, "resets": NOW},
            {"window": "5h", "left": 0.9937, "resets": NOW + 60.}
        ]
    }]});
    std::fs::write(dir.path().join("agy-usage.json"), agy.to_string()).unwrap();
    let c = read(dir.path(), None, None);
    assert!(c.line().unwrap().contains("agy Gemini 99% 5h · Codex"));
    assert!(c.pane_line().unwrap().contains("agyG 5h99 · Cx"));
}

#[test]
fn used_messages_normalize_to_left_without_changing_already_left_ones() {
    assert_eq!(
        gates::normalize_used_to_left("codex: 69% of 7d window used; resets Wed"),
        "codex: 31% left; resets Wed"
    );
    assert_eq!(gates::normalize_used_to_left("69% used"), "31% left");
    assert_eq!(gates::normalize_used_to_left("≈69% used"), "≈31% left");
    assert_eq!(
        gates::normalize_used_to_left("réservé 69% used"),
        "réservé 31% left"
    );
    assert_eq!(gates::normalize_used_to_left("à69% used"), "à31% left");
    assert_eq!(
        gates::normalize_used_to_left("40% left (60% used)"),
        "40% left (60% used)"
    );
    assert_eq!(
        super::super::lead::report::percent_left("69% used"),
        Some(31.0)
    );
}

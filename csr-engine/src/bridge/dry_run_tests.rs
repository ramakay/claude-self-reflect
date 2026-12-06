use super::*;
use std::path::PathBuf;

const KEY: &str = "sk-ant-test-0123456789abcdef";

fn lane(model: &str, cap: f64) -> Lane {
    toml::from_str(&format!(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"plain\"\nmax_live = 1\n\
         billing = \"api\"\ncap_usd = {cap}\nmodel = \"{model}\"\n"
    ))
    .unwrap()
}

/// A `curl` that logs argv and stdin and answers with this body and status.
fn curl(dir: &Path, body: &str, status: &str) -> PathBuf {
    let path = dir.join("curl");
    let script = format!(
        "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"$@\" > \"$D/argv.txt\"\ncat > \"$D/stdin.txt\"\n\
printf '%s\\n%s' '{body}' {status}\n"
    );
    crate::exec_script::write_executable(&path, script);
    path
}

fn tools(dir: &Path, body: &str, status: &str) -> Tools {
    Tools {
        curl: curl(dir, body, status),
        security: dir.join("no-security"),
    }
}

#[test]
fn the_free_count_is_asked_with_the_key_on_stdin_and_the_text_in_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let t = tools(dir.path(), r#"{"input_tokens":5363}"#, "200");
    let n = count_tokens(&t, KEY, "claude-sonnet-5-5", "Kick off. \"Brief\" here.").unwrap();
    assert_eq!(n, 5_363);
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    assert!(!argv.contains(KEY));
    assert!(argv.contains("count_tokens"));
    assert!(argv.contains("claude-sonnet-5-5"));
    assert!(argv.contains("Brief"));
    let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    assert!(stdin.contains(&format!("x-api-key: {KEY}")));
}

#[test]
fn a_refused_count_says_the_status_and_never_the_body_or_key() {
    let dir = tempfile::tempdir().unwrap();
    for (status, phrase) in [
        ("400", "HTTP 400"),
        ("401", "HTTP 401"),
        ("529", "HTTP 529"),
    ] {
        let t = tools(dir.path(), r#"{"error":"secret detail"}"#, status);
        let e = count_tokens(&t, KEY, "claude-sonnet-5-5", "x")
            .unwrap_err()
            .to_string();
        assert!(e.contains(phrase));
        assert!(!e.contains("secret detail") && !e.contains(KEY));
    }
    let none = tools(dir.path(), "{}", "200");
    assert!(count_tokens(&none, KEY, "m", "x").is_err());
    let big = "x".repeat(MAX_BODY_BYTES + 1);
    assert!(count_tokens(&none, KEY, "m", &big)
        .unwrap_err()
        .to_string()
        .contains("too large"));
}

#[test]
fn the_report_gives_tokens_first_turn_cost_cap_credit_and_limit() {
    let limits = api_limits::from_headers(
        "anthropic-ratelimit-input-tokens-limit: 10000000\n",
        "claude-haiku-5-5",
        1.,
    );
    let said = lines(
        "api-sonnet",
        &lane("claude-sonnet-5-5", 5.),
        "claude-sonnet-5-5",
        5_363,
        Some(180.72),
        5.,
        limits.as_ref(),
    );
    assert_eq!(
        said[0],
        "Dry run of lane api-sonnet (claude-sonnet-5-5): nothing was started and nothing was spent."
    );
    assert_eq!(
        said[1],
        "First prompt (kickoff and brief): 5,363 input tokens, counted by count_tokens (free)."
    );
    assert!(said[2].starts_with(
        "First-turn input cost: about $0.0107 at $2.00 per MTok (prices of 2026-12-05"
    ));
    assert!(said[3].starts_with("The first turn is 0.21% of the cap."));
    assert_eq!(
        said[4],
        "Cap: $5.00 for the run (--max-budget-usd). It cannot spend more than that."
    );
    assert_eq!(
        said[5],
        "Credit left after running caps: $180.72. After a run at the cap: $175.72 (floor $5.00)."
    );
    assert_eq!(
        said[6],
        "Account limit: 10,000,000 input tokens a minute; this prompt is 0.054% of it."
    );
}

#[test]
fn an_unpriced_model_and_missing_credit_or_limits_still_give_the_cap() {
    let said = lines(
        "x",
        &lane("claude-nope-9", 2.5),
        "claude-nope-9",
        1_000,
        None,
        5.,
        None,
    );
    assert_eq!(said.len(), 4);
    assert!(said[2].starts_with("No price for claude-nope-9 in the table of 2026-12-05"));
    assert!(said[3].starts_with("Cap: $2.50 for the run"));
}

#[test]
fn a_plan_lane_is_not_sized() {
    let plan: Lane = toml::from_str(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"plain\"\nmax_live = 1\nmodel = \"claude-sonnet-5-5\"\n",
    )
    .unwrap();
    assert!(!super::super::api_lane::is_api(&plan));
}

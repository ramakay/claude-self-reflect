use super::*;
use serde_json::json;

fn usage(input: i64, cached: i64, out: i64) -> Value {
    json!({"input_tokens": input, "cache_read_input_tokens": cached, "output_tokens": out})
}

fn rows() -> Vec<Value> {
    vec![
        // Claude look: 1000 + 0.1 * 10000 + 5 * 100 = 2500
        json!({"kind":"look","session":"s","usage":usage(1000, 10000, 100)}),
        // Neon look: 300 + 200 + 100 raw Gemini tokens, and a Claude what-if after it (600)
        json!({"kind":"look","session":"s","reader":"neon","usage":usage(300, 200, 100),
            "dreamer_usage":usage(100, 0, 100)}),
        json!({"kind":"dream","session":"s","reader":"neon","usage":usage(1000, 0, 0)}),
        // Claude Code's own side agent: never CSR's.
        json!({"kind":"ysk","session":"s","usage":usage(5_000_000, 5_000_000, 5_000)}),
        // The summarizer's request: the measured check, not in the sum.
        json!({"kind":"compact","session":"s","usage":usage(10, 3000, 100)}),
        // Another session's rows are left out.
        json!({"kind":"look","session":"other","usage":usage(9_999_999, 0, 0)}),
    ]
}

#[test]
fn ysk_rows_and_gemini_tokens_never_join_the_claude_sum() {
    let log = Log::of(&rows(), "s");
    assert_eq!(log.claude, 2500. + 600.);
    assert_eq!(log.claude_looks, 2);
    assert!(!log.claude_lump);
    assert_eq!((log.neon_looks, log.gemini), (2, 1600));
    assert_eq!((log.ysk_rows, log.ysk_raw), (1, 10_005_000));
    assert_eq!((log.compact_requests, log.compact_raw), (1, 3110));
    let mut more = rows();
    more.push(json!({"kind":"ysk","session":"s","usage":usage(1, 1, 1)}));
    more.push(json!({"kind":"look","session":"s","reader":"neon","usage":usage(7, 7, 7)}));
    assert_eq!(Log::of(&more, "s").claude, log.claude);
}

#[test]
fn story_and_briefings_have_no_session_column_so_they_are_unknown_never_0() {
    let tally = json!({"by_csr": 2, "payback": 46_000_000, "gross": 48_200_000, "cost": 2_200_000});
    let v = SessionValue::of(&tally, Log::of(&rows(), "s"), Some(Provider::Claude));
    assert_eq!(v.story, Figure::UNKNOWN);
    assert_eq!(v.injected, Figure::UNKNOWN);
    assert_eq!(v.story.text(), "unknown");
    assert_eq!(v.unknown_costs(), 2);
    assert_eq!(v.saved.text(), "48M*");
    assert_eq!(v.compaction_cost.text(), "2.2M*");
    assert_eq!(v.net_compaction.text(), "46M*");
    assert_eq!(v.claude_looks.text(), "3.1k");
    let net = v.net_known();
    assert_eq!(net.value, Some(46_000_000. - 3100.));
    assert!(net.estimate);
    assert_eq!(v.gemini, Some(1600));
    assert_eq!(
        v.headline(),
        "CSR saved 46M* tokens after its known costs. 2 costs are unknown."
    );
}

#[test]
fn no_compaction_of_csrs_saves_a_measured_0_and_the_looks_still_cost() {
    let v = SessionValue::of(
        &Value::Null,
        Log::of(&rows()[..1], "s"),
        Some(Provider::Claude),
    );
    assert_eq!(v.saved.text(), "0");
    assert_eq!(v.net_compaction.text(), "0");
    assert_eq!(v.gemini, None);
    assert_eq!(v.net_known().text(), "\u{2212}2.5k");
    assert!(v
        .headline()
        .starts_with("CSR used 2.5k tokens more than it saved"));
}

#[test]
fn a_tally_without_its_split_shows_the_split_as_unknown() {
    let v = SessionValue::of(
        &json!({"by_csr": 1, "payback": 1000}),
        Log::default(),
        Some(Provider::Claude),
    );
    assert_eq!(v.saved, Figure::UNKNOWN);
    assert_eq!(v.compaction_cost, Figure::UNKNOWN);
    assert_eq!(v.net_compaction.text(), "1k*");
    assert_eq!(v.net_known().text(), "1k*");
}

#[test]
fn a_look_with_a_total_only_counts_at_input_price_as_an_estimate() {
    let log = Log::of(&[json!({"kind":"look","session":"s","tokens":4000})], "s");
    assert_eq!((log.claude, log.claude_lump), (4000., true));
    let v = SessionValue::of(&Value::Null, log, Some(Provider::Claude));
    assert_eq!(v.claude_looks.text(), "4k*");
}

#[test]
fn codex_shows_only_neon_usage_with_token_counts() {
    let reading = json!({"kind":"look","session":"codex:s","reader":"neon"});
    let value = |reading| {
        SessionValue::of(
            &Value::Null,
            Log::of(&[reading], "codex:s"),
            Some(Provider::Codex),
        )
    };
    assert_eq!(value(reading.clone()).gemini, None);
    let mut reading = reading;
    reading["usage"] = usage(100, 20, 30);
    let measured = value(reading);
    assert_eq!(measured.gemini, Some(150));
    assert_eq!(measured.net_known(), Figure::UNKNOWN);
    assert!(
        measured.headline() == "CSR measured only Neon looks in Gemini tokens.",
        "session value headline"
    );
}

#[test]
fn the_log_is_read_from_the_keep_and_kept_while_the_file_stays() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let text = rows()
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\nnot json\n";
    std::fs::write(paths.keep.join("dreams.jsonl"), text).unwrap();
    assert_eq!(log_of(&paths, "s"), Log::of(&rows(), "s"));
    assert_eq!(log_of(&paths, ""), Log::default());
}

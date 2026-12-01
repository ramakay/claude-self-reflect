//! 10.1.3 T3.5: what Self-Reflect used, by role and vendor.
use super::*;
use crate::companion::render::instrument::Composition;
use crate::companion::render::observation::{ObsCard, PopupAt};

const NOW: f64 = 1_800_000_000.;
const DAY: f64 = 86400.;

fn starts() -> Starts {
    Starts {
        claude: NOW - 2. * DAY,
        codex: NOW - 3. * DAY,
        gemini: NOW - 4. * DAY,
    }
}

#[test]
fn milestone_t3_5_tokens_are_fresh_cached_and_out_in_every_vendors_spelling() {
    // Claude: input leaves cache reads and writes out; a write is fresh input.
    let claude = json!({"input_tokens": 10, "cache_creation_input_tokens": 200,
                        "cache_read_input_tokens": 5000, "output_tokens": 70});
    assert_eq!(
        tokens(Shape::Claude, &claude),
        Some(Tokens {
            fresh: 210,
            cached: 5000,
            out: 70
        })
    );
    // Codex: input includes the cached part.
    let codex = json!({"input_tokens": 6_795_305, "cached_input_tokens": 6_641_152,
                       "cache_write_input_tokens": 0, "output_tokens": 25_261,
                       "reasoning_output_tokens": 10_053});
    assert_eq!(
        tokens(Shape::Codex, &codex),
        Some(Tokens {
            fresh: 154_153,
            cached: 6_641_152,
            out: 25_261
        })
    );
    // agy: cache reads apart; total_tokens is never recomputed.
    let agy = json!({"input_tokens": 112_442, "output_tokens": 10_527, "thinking_tokens": 7_462,
                     "cache_read_tokens": 840_743, "total_tokens": 122_969});
    assert_eq!(
        tokens(Shape::Agy, &agy),
        Some(Tokens {
            fresh: 112_442,
            cached: 840_743,
            out: 10_527
        })
    );
    assert_eq!(tokens(Shape::Agy, &Value::Null), None);
}

#[test]
fn milestone_t3_5_dreamer_and_compactions_are_counted_in_each_vendors_week() {
    let usage = json!({"input_tokens": 100, "output_tokens": 50,
                       "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 0});
    let lines = vec![
        // Claude's reader: two looks this week, one called a model; one look last week.
        json!({"kind": "look", "at": NOW - DAY, "usage": usage}),
        json!({"kind": "look", "at": NOW - DAY, "usage": null}),
        json!({"kind": "look", "at": NOW - 9. * DAY, "usage": usage}),
        // Neon: in Gemini's week (it began four days ago), one dream.
        json!({"kind": "dream", "at": NOW - 3. * DAY, "reader": "neon", "usage": usage}),
        // Two compactions this week: one with the summarizer's usage, one from before it was kept.
        json!({"kind": "compact", "at": NOW - DAY, "by": "ceiling", "ctx_before": 300_000,
               "usage": usage}),
        json!({"kind": "compact", "at": NOW - DAY, "by": "unattended", "ctx_before": 250_000,
               "usage": null}),
    ];
    let (dreamer, compactions) = dream_log(&lines, starts());
    assert_eq!(dreamer["claude"]["looks"], 2);
    assert_eq!(dreamer["claude"]["called"], 1);
    assert_eq!(dreamer["claude"]["tokens"]["cached"], 1000);
    assert_eq!(dreamer["neon"]["looks"], 1);
    assert_eq!(dreamer["neon"]["called"], 1);
    assert_eq!(compactions["count"], 2);
    assert_eq!(compactions["recorded"], 1);
    assert_eq!(compactions["ctx_before"], 550_000.);
    assert_eq!(compactions["by"]["ceiling"], 1);
    assert_eq!(compactions["tokens"]["out"], 50);
}

/// A bridge run under `d`'s home: its state and one log per `logs` entry; its id is its
/// conversation's too.
fn run(d: &Path, id: &str, provider: &str, lane: &str, model: &str, created: f64, logs: &[&str]) {
    let runs = d.join("runs").join(id);
    std::fs::create_dir_all(runs.join("log")).unwrap();
    for (i, log) in logs.iter().enumerate() {
        std::fs::write(runs.join("log").join(format!("agent-{}.jsonl", i + 1)), log).unwrap();
    }
    let control = Paths::new(d.to_path_buf())
        .keep
        .join("bridge-control")
        .join(id);
    std::fs::create_dir_all(&control).unwrap();
    let state = json!({"provider": provider, "lane": lane, "model": model,
                       "created": created, "directory": runs, "conversation": id});
    std::fs::write(control.join("state.json"), state.to_string()).unwrap();
}

#[test]
fn milestone_t3_5_a_codex_workers_tokens_come_from_its_own_session_record() {
    use chrono::{Datelike, Local, TimeZone};
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Its run folder is gone; Codex's own record of the session stays, a running total.
    let id = "01a22a3b-0094-75c3-831d-de12401161f7";
    run(d, id, "codex", "sol", "gpt-6.2-sol", NOW - DAY, &[]);
    let t = Local.timestamp_opt((NOW - DAY) as i64, 0).unwrap();
    let day = d.join(format!(
        ".codex/sessions/{:04}/{:02}/{:02}",
        t.year(),
        t.month(),
        t.day()
    ));
    std::fs::create_dir_all(&day).unwrap();
    let count = |input: i64, cached: i64, out: i64| {
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
            "total_token_usage": {"input_tokens": input, "cached_input_tokens": cached,
                                  "output_tokens": out, "reasoning_output_tokens": 0}}}})
        .to_string()
    };
    let record = [count(1000, 900, 10), count(9000, 8000, 70)].join("\n");
    std::fs::write(
        day.join(format!("rollout-2027-01-14T08-00-00-{id}.jsonl")),
        record,
    )
    .unwrap();
    let got = routed(&Paths::new(d.to_path_buf()), starts());
    assert_eq!(got[0]["lane"], "sol");
    assert_eq!(got[0]["runs"], 1);
    assert_eq!(got[0]["unread"], 0);
    assert_eq!(
        got[0]["tokens"],
        json!({"fresh": 1000, "cached": 8000, "out": 70})
    );
}

#[test]
fn milestone_t3_5_one_gathering_serves_a_minute_of_frames_even_with_no_plan_week() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let paths = Paths::new(d.to_path_buf());
    let s = starts();
    let first = gather(&paths, None, s, NOW, false);
    let log = r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":0,"output_tokens":1}}"#;
    run(d, "c9", "codex", "sol", "gpt-6.2-sol", NOW - DAY, &[log]);
    // With no plan week the start is `now - WEEK`: a frame a second on moves it a second.
    let later = Starts {
        claude: s.claude + 1.,
        ..s
    };
    assert_eq!(gather(&paths, None, later, NOW + 1., false), first);
    // A minute on, the run is read.
    assert_ne!(gather(&paths, None, later, NOW + 61., false), first);
    // A pane that keeps nothing leaves no file for `--json --cards`.
    assert!(kept(&paths, NOW + 62.).is_null());
}

#[test]
fn milestone_t3_5_cards_json_reads_what_the_live_pane_kept_without_gathering_a_week() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_path_buf());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let got = gather(&paths, None, starts(), NOW, true);
    assert_eq!(kept(&paths, NOW + 300.), got);
    // Stale after a quarter of an hour: "not gathered yet", never old figures as current.
    assert!(kept(&paths, NOW + 901.).is_null());
}

#[test]
fn milestone_t3_5_routed_runs_by_lane_and_vendor_from_each_runs_own_log() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Codex: two turns of one thread; the last turn.completed is the thread's total.
    let codex_log = [
        r#"{"type":"turn.completed","usage":{"input_tokens":1000,"cached_input_tokens":800,"output_tokens":10}}"#,
        r#"{"type":"item.completed"}"#,
        r#"{"type":"turn.completed","usage":{"input_tokens":3000,"cached_input_tokens":2500,"output_tokens":30}}"#,
    ]
    .join("\n");
    run(
        d,
        "c1",
        "codex",
        "sol",
        "gpt-6.2-sol",
        NOW - DAY,
        &[&codex_log],
    );
    // One run before Codex's week began: not counted.
    run(
        d,
        "c0",
        "codex",
        "sol",
        "gpt-6.2-sol",
        NOW - 5. * DAY,
        &[&codex_log],
    );
    // agy: a run with two logs gives a range, from the larger log to their sum.
    let agy_a = r#"{"type":"result","usage":{"input_tokens":100,"output_tokens":10,"cache_read_tokens":1000,"total_tokens":110}}"#;
    let agy_b = r#"{"type":"result","usage":{"input_tokens":300,"output_tokens":20,"cache_read_tokens":2000,"total_tokens":320}}"#;
    run(
        d,
        "a1",
        "agy",
        "neon",
        "gemini-pro-orchestrator-neon",
        NOW - DAY,
        &[agy_a, agy_b],
    );
    // A run whose log is gone: counted, its tokens not recorded.
    run(
        d,
        "a2",
        "agy",
        "neon",
        "gemini-pro-orchestrator-neon",
        NOW - DAY,
        &[],
    );
    let got = routed(&Paths::new(d.to_path_buf()), starts());
    let lanes = got.as_array().unwrap();
    assert_eq!(lanes.len(), 2, "{got:#}");
    let neon = &lanes[0];
    assert_eq!(neon["lane"], "neon");
    assert_eq!(neon["vendor"], "Gemini");
    assert_eq!(neon["runs"], 2);
    assert_eq!(neon["unread"], 1);
    assert_eq!(
        neon["tokens"],
        json!({"fresh": 300, "cached": 2000, "out": 20})
    );
    assert_eq!(
        neon["high"],
        json!({"fresh": 400, "cached": 3000, "out": 30})
    );
    let sol = &lanes[1];
    assert_eq!(
        (sol["lane"].as_str(), sol["vendor"].as_str()),
        (Some("sol"), Some("Codex"))
    );
    assert_eq!(sol["runs"], 1);
    assert_eq!(
        sol["tokens"],
        json!({"fresh": 500, "cached": 2500, "out": 30})
    );
    assert!(sol["high"].is_null());
}

#[test]
fn milestone_t3_5_injections_count_each_prompt_once_from_the_hooks_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("hook-timing.log");
    let lines = [
        "2027-01-10T00:00:00Z CSR session-start inject [p]: stories=0 sessions=0 stdout=9999B",
        "2027-01-14T10:00:00Z CSR session-start inject [p]: stories=0 sessions=0 stdout=2400B",
        "2027-01-14T10:01:00Z CSR hook prompt-submit [p]: prompt_id=a1 injected=1000 decided=block",
        "2027-01-14T10:01:00Z CSR hook prompt-submit [p]: prompt_id=a1 injected=1000 decided=block",
        "2027-01-14T10:02:00Z CSR hook prompt-submit [p]: prompt_id=b2 injected=0 decided=abstain",
    ];
    std::fs::write(&log, lines.join("\n")).unwrap();
    // 2027-01-12T00:00:00Z
    let got = injections(&log, 1_799_712_000.);
    assert_eq!(got["recap"], json!({"count": 1, "bytes": 2400}));
    assert_eq!(got["memory"], json!({"count": 1, "bytes": 1000}));
    assert_eq!(got["partial"], false);
}

fn uses() -> Value {
    json!({
        "dreamer": {"claude": {"looks": 204, "called": 0, "tokens": {"fresh": 0, "cached": 0, "out": 0}},
                    "neon": {"looks": 51, "dreams": 12, "called": 51,
                             "tokens": {"fresh": 1_025_767, "cached": 273_696, "out": 380_491}}},
        "compactions": {"count": 16, "by": {"ceiling": 10, "unattended": 4, "countdown": 2},
                        "ctx_before": 4_634_303., "recorded": 0, "tokens": null},
        "narratives": [{"site": "story", "calls": 17,
                        "tokens": {"fresh": 361_271, "cached": 16_035, "out": 20_489}}],
        "injections": {"recap": {"count": 23, "bytes": 42_616},
                       "memory": {"count": 20, "bytes": 27_891}, "partial": false},
        "lookups": [{"phase": "mcp_search", "items": 208, "sessions": 9}],
        "routed": [{"lane": "sol", "vendor": "Codex", "runs": 51, "models": ["gpt-6.2-sol"],
                    "tokens": {"fresh": 8_041_170, "cached": 529_044_096, "out": 1_418_454},
                    "high": null, "unread": 0}],
    })
}

#[test]
fn milestone_t3_5_the_popup_puts_dreamer_and_pane_runner_first_and_never_shows_a_silent_zero() {
    let mut c = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    c.csr_cost.uses = uses();
    c.csr_cost.share = Some(0.003);
    let v = view(&c);
    let headings: Vec<&str> = v.sections.iter().map(|s| s.heading.as_str()).collect();
    assert_eq!(
        headings,
        [
            "Dreamer",
            "Pane runner",
            "Narratives",
            "Compactions CSR started",
            "Injections",
            "Lookups",
            "Routed by CSR",
            "Self-Reflect's share",
        ]
    );
    assert_eq!(v.sections[0].meta, "primary role");
    assert_eq!(v.sections[1].meta, "primary role");
    let plain = v.plain_titled(TITLE);
    for want in [
        "Claude reader: 204 looks, none called a model (M)",
        "Neon on Gemini: 51 looks · 1M fresh · 274k cached · 380k out (M)",
        "No model calls",
        "Summarizer: not recorded",
        "Session start: 23 recaps · ~11k tokens (E: 4 bytes a token)",
        "MCP searches: 208 memories returned in 9 sessions (M)",
        "sol · Codex: 51 runs · gpt-6.2-sol · 8M fresh · 529M cached · 1.4M out (M)",
        "≈0.003% of Claude's week",
    ] {
        assert!(plain.contains(want), "{want:?} not in:\n{plain}");
    }
    // The tap-through as data carries the same words.
    let d = data(&c);
    assert_eq!(d["title"], TITLE);
    assert_eq!(d["sections"][1]["heading"], "Pane runner");
}

#[test]
fn milestone_t3_5_the_self_reflect_rows_popup_is_the_usage_view() {
    let mut c = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    c.csr_cost.uses = uses();
    c.more = vec![
        json!({"title": "In full", "line": "some cut row"}),
        json!({"title": TITLE, "line": "Self-Reflect this session"}),
    ];
    let at = |index| PopupAt {
        card: ObsCard::More,
        index,
        copied: false,
        note: None,
        scroll: 0,
    };
    let d = c.detail(at(1)).unwrap();
    assert_eq!(d.heading, TITLE);
    let (view, _) = d.handed.expect("the sectioned view");
    assert_eq!(view.sections[0].heading, "Dreamer");
    assert!(d.copy.starts_with(TITLE));
    // Any other cut row's popup stays its own words.
    assert!(c.detail(at(0)).unwrap().handed.is_none());
}

#[test]
fn milestone_t3_5_a_frame_with_no_figures_says_not_gathered_never_zero() {
    let c = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    let plain = view(&c).plain_titled(TITLE);
    assert!(plain.contains("not gathered yet"), "{plain}");
    assert!(plain.contains("No model calls"), "{plain}");
    for zero in ["0 looks", "No bridge runs", "None this week", "(M)\n"] {
        assert!(!plain.contains(zero), "{zero:?} in:\n{plain}");
    }
}

#[test]
fn milestone_t3_5_the_row_is_there_to_tap_even_before_anything_was_measured() {
    let mut c = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    assert!(crate::companion::contract::csr_row(&c).is_none());
    c.csr_cost.uses = uses();
    let row = crate::companion::contract::csr_row(&c).expect("a row to tap");
    assert_eq!(row.parts, ["What it used, by role"]);
}

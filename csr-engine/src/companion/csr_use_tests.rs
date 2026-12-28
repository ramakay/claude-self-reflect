//! 10.1.3 T3.5: what Self-Reflect used, by role and vendor.
use super::*;
use crate::companion::render::instrument::Composition;
use crate::companion::render::observation::{ObsCard, PopupAt};

const NOW: f64 = 1_800_000_000.;
const DAY: f64 = 86400.;

fn starts() -> Starts {
    Starts {
        claude: NOW - 2. * DAY,
        claude_rolling: false,
        codex: Some(NOW - 3. * DAY),
        gemini: Some(NOW - 4. * DAY),
        agy_partners: None,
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
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let starts = Starts {
        codex: Some(NOW - 6. * DAY),
        agy_partners: Some(NOW - 5. * DAY),
        ..starts()
    };
    let usage = json!({"input_tokens": 100, "output_tokens": 50,
                       "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 0});
    let lines = [
        // Claude's reader: two look records, one with measured usage and one with no counters.
        json!({"kind": "look", "at": NOW - DAY, "usage": usage}),
        json!({"kind": "look", "at": NOW - DAY, "usage": {}}),
        json!({"kind": "look", "at": NOW - 9. * DAY, "usage": usage}),
        json!({"kind": "looking", "at": NOW - DAY}),
        json!({"kind": "look", "outcome": "started", "at": NOW - DAY}),
        // The vendor pane writes a dream with the same usage as its terminal look.
        json!({"kind": "dream", "id": "neon-offer", "at": NOW - 3. * DAY,
               "session": "codex:demo", "reader": "neon", "outcome": "dream", "usage": usage}),
        json!({"kind": "look", "at": NOW - 3. * DAY, "session": "codex:demo",
               "reader": "neon", "outcome": "dream", "usage": usage}),
        // The relay emits only a dream for a successful offer. Count its usage in the
        // billing window even when it is outside the reader's look coverage.
        json!({"kind": "dream", "id": "relay-offer", "at": NOW - DAY, "every": 41,
               "reader": "neon", "usage": usage, "dreamer": "claude", "dreamer_usage": usage}),
        json!({"kind": "dream", "id": "host-offer", "at": NOW - DAY, "every": 41,
               "reader": "host", "tokens": "77"}),
        // Codex began earlier than either Claude or Gemini. AGY partners have their own week.
        json!({"kind": "look", "at": NOW - 6. * DAY, "reader": "codex-sol", "usage": usage}),
        json!({"kind": "look", "at": NOW - 5. * DAY, "reader": "agy-claude", "usage": usage}),
        // Two compactions this week: one with the summarizer's usage, one from before it was kept.
        json!({"kind": "compact", "event": "compact", "at": NOW - DAY, "by": "ceiling", "ctx_before": 300_000,
               "usage": usage}),
        json!({"kind": "compact", "event": "compact", "at": NOW - DAY, "by": "unattended", "ctx_before": 250_000,
               "usage": null}),
    ];
    let jsonl = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(paths.keep.join("dreams.jsonl"), jsonl).unwrap();
    let gathered = gather_now(&paths, None, starts, NOW);
    let (dreamer, compactions) = (&gathered["dreamer"], &gathered["compactions"]);
    assert_eq!(dreamer["claude"]["looks"], 2);
    assert_eq!(dreamer["claude"]["look_usage"], 1);
    assert_eq!(dreamer["claude"]["tokens"]["cached"], 1000);
    assert_eq!(dreamer["claude"]["lump_tokens"], 77);
    assert_eq!(dreamer["neon"]["looks"], 1);
    assert_eq!(dreamer["neon"]["look_usage"], 1);
    assert_eq!(dreamer["neon"]["relay_usage"], 1);
    assert_eq!(dreamer["neon"]["tokens"]["cached"], 2000);
    assert_eq!(dreamer["claude_followup"]["calls"], 1);
    assert_eq!(dreamer["claude_followup"]["tokens"]["cached"], 1000);
    assert_eq!(dreamer["fallbacks"]["codex-sol"]["looks"], 1);
    assert_eq!(dreamer["fallbacks"]["agy-claude"]["look_usage"], 1);
    let activity = &gathered["activity"];
    assert_eq!(
        activity["looks"],
        json!({"latest":5,"previous":1,"change":null})
    );
    assert_eq!(activity["usage_recorded"], 4);
    assert_eq!(activity["dreams"]["latest"], 3);
    assert_eq!(compactions["count"], 2);
    assert_eq!(compactions["recorded"], 1);
    assert_eq!(compactions["ctx_before"], 550_000.);
    assert_eq!(compactions["by"]["ceiling"], 1);
    assert_eq!(compactions["tokens"]["out"], 50);
    let week = super::super::value::week_value(
        &paths,
        &json!({"mode":"plan","start":starts.claude}),
        &json!({"usd":0.}),
        &Value::Null,
    );
    assert_eq!(
        week["looks"], 4,
        "weekly value still counts any usage object and both Claude relay rows"
    );
}

#[test]
fn reader_usage_requires_the_lanes_current_window_and_missing_logs_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let starts = Starts::of(
        &json!({
            "codex":{"week":{"resets_at": NOW - 1.}},
            "limits":{"agy":{"groups":[
                {"name":"Gemini Models","buckets":[{"window":"weekly","resets": NOW + 3. * DAY}]},
                {"name":"Claude and GPT models","buckets":[
                    {"window":"five_hour","resets": NOW + 60.},
                    {"window":"weekly","resets": NOW + 2. * DAY}
                ]}
            ]}}
        }),
        NOW,
    );
    assert_eq!(starts.gemini, Some(NOW - 4. * DAY));
    assert_eq!(starts.agy_partners, Some(NOW - 5. * DAY));
    let missing = gather_now(&paths, None, starts, NOW);
    assert!(missing["activity"]["looks"]["latest"].is_null());
    assert!(missing["activity"]["usage_recorded"].is_null());
    assert!(missing["dreamer"]["claude"].is_null());
    assert!(missing["compactions"]["count"].is_null());

    let look =
        |reader, at| json!({"kind":"look","reader":reader,"at":at,"usage":{"input_tokens":0}});
    let rows = [
        look("neon", NOW - 4. * DAY),
        look("neon", NOW - 4. * DAY - 1.),
        look("agy-gpt", NOW - 5. * DAY),
        look("agy-gpt", NOW - 5. * DAY - 1.),
        look("codex-sol", NOW - DAY),
    ];
    let jsonl = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(paths.keep.join("dreams.jsonl"), jsonl).unwrap();
    let gathered = gather_now(&paths, None, starts, NOW);
    assert_eq!(gathered["activity"]["usage_recorded"], 5);
    assert_eq!(gathered["dreamer"]["neon"]["look_usage"], 1);
    assert_eq!(gathered["dreamer"]["fallbacks"]["agy-gpt"]["look_usage"], 1);
    assert!(gathered["dreamer"]["fallbacks"]["codex-sol"].is_null());
    let no_windows = gather_now(&paths, None, Starts::of(&Value::Null, NOW), NOW);
    assert!(no_windows["dreamer"]["neon"].is_null());
    assert!(no_windows["dreamer"]["fallbacks"]["agy-gpt"].is_null());
}

#[test]
fn usage_corrections_relay_usage_survives_unknown_finished_look_history() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let relay = |reader, id, usage| json!({"kind":"dream","id":id,"at":NOW - DAY,"every":41,"reader":reader,"usage":usage});
    let rows = [
        relay("neon", "r1", json!({"input_tokens":10})),
        relay("agy-claude", "r2", Value::Null),
        relay("agy-gpt", "r3", json!({"input_tokens":20})),
    ];
    std::fs::write(
        paths.keep.join("dreams.jsonl"),
        rows.map(|r| r.to_string()).join("\n"),
    )
    .unwrap();
    let gathered = gather_now(
        &paths,
        None,
        Starts {
            agy_partners: Some(NOW - 5. * DAY),
            ..starts()
        },
        NOW,
    );
    let dreamer = &gathered["dreamer"];
    let neon = &dreamer["neon"];
    let gpt = &dreamer["fallbacks"]["agy-gpt"];
    for (reader, tokens) in [(neon, 10), (gpt, 20)] {
        assert!(reader["looks"].is_null());
        assert!(reader["look_usage"].is_null());
        assert_eq!(reader["relay_usage"], 1);
        assert_eq!(reader["tokens"]["fresh"], tokens);
    }
    assert!(dreamer["fallbacks"]["agy-claude"].is_null());
    let mut composition = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    composition.csr_cost.uses = gathered;
    let copy = view(&composition).plain_titled(TITLE);
    assert!(copy.contains("finished look history unknown · 1 relay dream record with usage (M)"));
    assert!(copy.contains("GPT via AGY: finished look history unknown"));
    assert!(!copy.contains("Claude via AGY:"));
    assert!(!copy.contains("0/0"));
}

#[test]
fn usage_corrections_adjacent_windows_include_now_and_count_distinct_offers_per_week() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let older = NOW - 15. * DAY;
    let prior = NOW - 13. * DAY;
    let rows = [
        json!({"kind":"batch","at":older,"dreams":[{"id":"a"}]}),
        json!({"kind":"batch","at":prior,"dreams":[{"id":"a"},{"id":"b"}]}),
        json!({"kind":"dream","at":prior,"id":"b"}),
        json!({"kind":"dream","at":NOW - 7. * DAY,"id":"a"}),
        json!({"kind":"dream","at":NOW,"id":"b"}),
        json!({"kind":"dream","at":NOW + 1.,"id":"future"}),
        json!({"kind":"look","at":NOW,"usage":{"input_tokens":10}}),
        json!({"kind":"look","at":NOW + 1.,"usage":{"input_tokens":20}}),
    ];
    std::fs::write(
        paths.keep.join("dreams.jsonl"),
        rows.map(|r| r.to_string()).join("\n"),
    )
    .unwrap();
    let got = gather_now(&paths, None, starts(), NOW);
    assert_eq!(
        got["activity"]["looks"],
        json!({"latest":1,"previous":0,"change":1})
    );
    assert_eq!(got["activity"]["usage_recorded"], 1);
    assert_eq!(got["dreamer"]["claude"]["look_usage"], 1);
    assert_eq!(
        got["activity"]["dreams"],
        json!({"latest":2,"previous":2,"change":0})
    );
}

#[test]
fn compares_adjacent_elapsed_weeks_and_counts_distinct_done_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let day = |n: f64| NOW - n * DAY;
    let look = |at| json!({"kind": "look", "at": at});
    let log = [
        look(day(15.)), // older than both windows, establishes earlier history
        look(day(14.)), // start of previous window
        look(day(7.)),  // start of latest window
        look(day(1.)),
        look(NOW + 1.),
        json!({"kind": "batch", "at": day(10.), "reader": "neon", "dreams": [
            {"id":"prior-a"}, {"id":"prior-b"}
        ]}),
        json!({"kind": "dream", "at": day(6.), "id": "prior-a"}),
        json!({"kind": "dream", "at": day(7.), "id": "recent"}),
        json!({"kind": "dream", "at": day(6.), "id": "recent"}),
    ];
    let write = |file: &str, rows: &[Value]| {
        let text = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(paths.keep.join(file), text).unwrap();
    };
    write("dreams.jsonl", &log);
    let missing = gather_now(&paths, None, starts(), NOW);
    assert_eq!(
        missing["activity"]["looks"],
        json!({"latest":2,"previous":1,"change":1})
    );
    assert_eq!(
        missing["activity"]["dreams"],
        json!({"latest":2,"previous":2,"change":0})
    );
    assert!(missing["lost_found"]["latest"].is_null());
    let done = |at, sid| json!({"answer": "done", "key": "k", "sid": sid, "at": at, "quote": "private sample"});
    write(
        "lost-found.jsonl",
        &[
            json!({"answer":"sent","key":"d","at":day(20.)}),
            done(day(10.), "a"),
            done(day(4.), "a"),
            done(day(3.), "a"),
            done(day(2.), "b"),
            json!({"answer":"done","key":"z","at":day(1.)}),
            json!({"answer":"done","key":"z","sid":"a","at":day(1.)}),
            done(NOW, "current-second"),
            done(NOW + 1., "c"),
        ],
    );
    let got = gather_now(&paths, None, starts(), NOW);
    assert_eq!(
        got["lost_found"],
        json!({"latest":3,"previous":1,"change":2})
    );
    assert!(!got.to_string().contains("private sample"));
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
    let got = routed(&Paths::new(d.to_path_buf()), starts(), NOW);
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
    let s = Starts {
        codex: starts().codex,
        ..Starts::of(&Value::Null, NOW)
    };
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
fn usage_corrections_a_reset_expires_kept_and_cached_billing_windows() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let reset = NOW + 1.;
    let s = Starts {
        codex: Some(reset - super::super::value::WEEK),
        ..starts()
    };
    let first = gather(&paths, None, s, NOW, true);
    assert_eq!(kept(&paths, NOW), first);
    assert!(kept(&paths, reset).is_null());
    assert!(gather(&paths, None, s, reset, false)["starts"]["codex"].is_null());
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
    let got = routed(&Paths::new(d.to_path_buf()), starts(), NOW);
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
fn usage_corrections_routed_roles_use_their_actual_windows() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    let rows = [
        ("partner", "agy", "claude-opus-5-5-high", NOW - 4.5 * DAY),
        ("partner-gpt", "agy", "agy-gpt-high", NOW - 4.5 * DAY),
        ("gemini-outside", "agy", "gemini-pro", NOW - 4.5 * DAY),
        ("gemini", "agy", "orchestrator-neon", NOW - 3. * DAY),
        ("codex", "codex", "gpt-sol", NOW - 5.5 * DAY),
        ("future", "agy", "gpt-high", NOW + 1.),
    ];
    for (id, provider, model, at) in rows {
        run(dir.path(), id, provider, id, model, at, &[]);
    }
    let windows = Starts {
        gemini: Some(NOW - 3. * DAY),
        agy_partners: Some(NOW - 5. * DAY),
        codex: Some(NOW - 6. * DAY),
        ..starts()
    };
    let lanes = |windows| {
        gather_now(&paths, None, windows, NOW)["routed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["lane"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lanes(windows),
        ["codex", "gemini", "partner", "partner-gpt"]
    );
    assert_eq!(
        lanes(Starts {
            codex: Some(NOW - 8. * DAY),
            gemini: None,
            ..windows
        }),
        ["partner", "partner-gpt"]
    );
}

#[test]
fn usage_corrections_labels_claude_rolling_activity_and_unknown_routed_windows() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let rows = [
        json!({"kind":"look","at":NOW - 8. * DAY,"usage":{"input_tokens":100}}),
        json!({"kind":"look","at":NOW - 7. * DAY,"usage":{"input_tokens":10}}),
        json!({"kind":"compact","event":"compact","at":NOW + 1.,"usage":{"input_tokens":20}}),
    ];
    std::fs::write(
        paths.keep.join("dreams.jsonl"),
        rows.map(|r| r.to_string()).join("\n"),
    )
    .unwrap();
    let mut data = json!({"limits": {}, "claude_fields": {}});
    super::super::value::week_data(
        (&paths, None, false),
        (&mut None, &mut None),
        &mut data,
        NOW,
    );
    assert_eq!(data["plan"]["mode"], "api");
    let gathered = &data["value"]["uses"];
    assert_eq!(gathered["starts"]["claude"], NOW - 7. * DAY);
    assert_eq!(gathered["starts"]["claude_rolling"], true);
    assert_eq!(gathered["dreamer"]["claude"]["tokens"]["fresh"], 10);
    assert_eq!(gathered["compactions"]["count"], 0);
    let mut composition = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    composition.csr_cost.uses = gathered.clone();
    let copy = view(&composition).plain_titled(TITLE);
    assert!(copy.contains("Claude reader · last 7 days"));
    assert!(copy.contains("Bridge run totals unknown"));
    assert!(copy.contains("Weekly windows unknown: Codex, Gemini, Claude/GPT via AGY"));
    assert!(!copy.contains("No bridge runs"));

    let meter = |reset| json!({"limits":{"seven_day":{"resets_at": reset}}});
    let expired = Starts::of(&meter(NOW), NOW);
    assert_eq!(expired.claude, NOW - 7. * DAY);
    assert!(expired.claude_rolling);
    let current = Starts::of(&meter(NOW + 5. * DAY), NOW);
    assert_eq!(current.claude, NOW - 2. * DAY);
    assert!(!current.claude_rolling);
}

#[test]
fn usage_corrections_popup_database_metrics_exclude_future_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "create table narrative_usage (ts, call_site, input_tokens, output_tokens, \
         cache_read_tokens, cache_creation_tokens);
         create table retrieval_events (retrieved_at, hook_phase, session_id);",
    )
    .unwrap();
    for (ts, count) in [
        (format!("{}.000Z", sqlite_time(NOW)), 10),
        (format!("{}.001Z", sqlite_time(NOW)), 100),
        (format!("{}Z", sqlite_time(NOW + 1.)), 1000),
    ] {
        conn.execute(
            "insert into narrative_usage values (?1, 'story', ?2, 0, 0, 0)",
            rusqlite::params![ts, count],
        )
        .unwrap();
        conn.execute(
            "insert into retrieval_events values (?1, 'mcp_search', 'demo')",
            rusqlite::params![ts],
        )
        .unwrap();
    }
    let db = Db::open_path(&path).unwrap();
    let start = NOW - DAY;
    assert_eq!(narratives(&db, start, NOW)[0]["tokens"]["fresh"], 10);
    assert_eq!(lookups(&db, start, NOW)[0]["items"], 1);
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
        "2027-01-16T00:00:00Z CSR session-start inject [p]: stories=1 sessions=1 stdout=3000B",
    ];
    std::fs::write(&log, lines.join("\n")).unwrap();
    // 2027-01-12T00:00:00Z
    let got = injections(&log, 1_799_712_000., NOW);
    assert_eq!(got["recap"], json!({"count": 1, "bytes": 2400}));
    assert_eq!(got["memory"], json!({"count": 1, "bytes": 1000}));
    assert_eq!(got["partial"], false);
}

fn uses() -> Value {
    json!({
        "activity": {"looks":{"latest": 255, "previous": 200, "change": 55}, "usage_recorded": 51,
                     "dreams":{"latest": 12, "previous": 8, "change": 4}},
        "lost_found": {"latest": 5, "previous": 3, "change": 2},
        "dreamer": {"claude": {"looks": 204, "look_usage": 0, "tokens": null},
                    "neon": {"looks": 51, "look_usage": 51,
                             "tokens": {"fresh": 1_025_767, "cached": 273_696, "out": 380_491}},
                    "fallbacks":{"codex-sol":{"looks":2,"look_usage":1}}},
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
            "Recorded activity",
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
        "7d usage coverage: 51/255 finished look records (M)",
        "Claude reader: 0/204 finished look records with usage (M)",
        "Neon on Gemini: 51/51 finished look records with usage (M) · 1M fresh · 274k cached · 380k out",
        "Codex Sol: 1/2 finished look records with usage (M)",
        "Distinct dreams offered: 12 / 8 · change +4",
        "Lost & Found · guessed done: 5 / 3 · change +2",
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
    assert_eq!(d["metrics"]["activity"]["usage_recorded"], 51);
    assert_eq!(d["metrics"]["lost_found"]["change"], 2);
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

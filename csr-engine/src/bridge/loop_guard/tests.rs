use super::*;
use serde_json::json;
use std::{
    fs::File,
    io::{BufRead, BufReader},
};

fn response(step: u64, text: &str, state: &str) -> Value {
    json!({"event":"step_update", "step_update":{
        "step_index":step, "step_type":"agent_response", "state":state, "text_delta":text,
    }})
}

#[test]
fn repetition_crosses_chunks_but_resets_between_responses() {
    let mut guard = Guard::new(LoopLimits {
        repeated_lines: 2,
        ..Default::default()
    });
    for (step, text, state) in [
        (12, "repeat\nrepeat", "DONE"),
        (13, "repeat\n\nre", "ACTIVE"),
        (13, "peat\n\nrepe", "ACTIVE"),
    ] {
        assert!(guard
            .event(Provider::Agy, &response(step, text, state))
            .is_none());
    }
    let trip = guard
        .event(Provider::Agy, &response(13, "at", "DONE"))
        .unwrap();
    assert_eq!(trip.step, Some(13));
    assert_eq!(trip.tokens, None);
    assert!(
        trip.repeated_line.as_deref() == Some("repeat"),
        "missing repeated line"
    );
}

#[test]
fn budget1_input_limit_uses_provider_accounting() {
    let mut guard = Guard::new(LoopLimits::default());
    let agy = json!({"event":"step_update","step_update":{
        "step_index": 12,
        "step_type": "agent_response",
        "usage": {"input_tokens": 40000, "cache_read_tokens": 120000}
    }});
    let trip = guard
        .event(Provider::Agy, &agy)
        .expect("160k crosses the limit");
    assert_eq!(trip.step, Some(12));
    assert!(trip
        .report("run", 1, "stopped")
        .contains("160000 input tokens"));

    let turn = json!({"type":"turn.completed","usage":{
        "input_tokens":17711500, "cached_input_tokens":17000000, "output_tokens":2000
    }});
    assert!(guard.event(Provider::Codex, &turn).is_none());
}

#[test]
fn usage_and_discard_ignore_tool_and_cumulative_result_text() {
    let mut guard = Guard::new(LoopLimits::default());
    for event in [
        json!({"event":"result","result":{"usage":{"output_tokens":50000},"response":"exceeded the output token limit"}}),
        json!({"event":"step_update","step_update":{"step_index":9,"step_type":"tool","usage":{"output_tokens":50000},"tool_info":{"output":"exceeded the output token limit"}}}),
    ] {
        assert!(
            guard.event(Provider::Agy, &event).is_none(),
            "unexpected guard hit"
        );
    }
}

fn replay(var: &str, expected: Option<u64>) {
    let path = std::env::var_os(var).expect("set the staged fixture path with Cargo --config env");
    let mut guard = Guard::new(LoopLimits::default());
    let mut rows = 0;
    for line in BufReader::new(File::open(path).unwrap()).lines() {
        let Ok(event) = serde_json::from_str::<Value>(&line.unwrap()) else {
            continue;
        };
        rows += 1;
        if let Some(trip) = guard.event(Provider::Agy, &event) {
            assert!(
                expected.is_some(),
                "unexpected guard hit at step {:?}",
                trip.step
            );
            assert_eq!(trip.step, expected);
            assert!(
                trip.repeated_line.is_some(),
                "incident must trip during repetition"
            );
            assert!(
                event["step_update"]["state"] == "ACTIVE",
                "guard must trip on an active step"
            );
            println!(
                "guard first tripped at step {} on JSON row {rows}",
                trip.step.unwrap()
            );
            return;
        }
    }
    assert!(rows > 0, "no JSON in staged replay");
    assert_eq!(expected, None, "guard never tripped");
    println!("no guard trip after {rows} JSON rows");
}

#[test]
#[ignore = "requires the separately staged Studio R12 stream"]
fn staged_r12_replay() {
    replay("CSR_LOOP1_R12", None);
}

#[test]
#[ignore = "requires the separately staged Studio incident stream"]
fn staged_incident_replay() {
    replay("CSR_LOOP1_INCIDENT", Some(795));
}

#[test]
#[ignore = "requires the separately staged Studio genie-world usage stream"]
fn budget1_genie_world_context_replay() {
    let path = std::env::var_os("CSR_BUDGET1_REPLAY").expect("set the staged fixture path");
    let mut default = Guard::new(LoopLimits::default());
    let mut diagnostic = Guard::new(LoopLimits {
        input_tokens: 75_000,
        ..LoopLimits::default()
    });
    let mut first = None;
    let mut rows = 0;
    for line in BufReader::new(File::open(path).unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        rows += 1;
        assert!(default.event(Provider::Agy, &event).is_none(), "row {rows}");
        if let Some(trip) = diagnostic.event(Provider::Agy, &event) {
            first.get_or_insert((rows, trip.step.unwrap(), trip.input_tokens.unwrap()));
        }
    }
    assert_eq!(rows, 174);
    let (row, step, input) = first.expect("75,000 diagnostic limit should trip");
    println!("150,000 default: no trip across {rows} rows");
    println!("75,000 diagnostic: first trip at row {row}, step {step}, {input} input tokens");
}

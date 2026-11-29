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
    assert_eq!(trip.repeated_line.as_deref(), Some("repeat"));
}

#[test]
fn usage_and_discard_ignore_tool_and_cumulative_result_text() {
    let mut guard = Guard::new(LoopLimits::default());
    for event in [
        json!({"event":"result","result":{"usage":{"output_tokens":50000},"response":"exceeded the output token limit"}}),
        json!({"event":"step_update","step_update":{"step_index":9,"step_type":"tool","usage":{"output_tokens":50000},"tool_info":{"output":"exceeded the output token limit"}}}),
    ] {
        assert!(guard.event(Provider::Agy, &event).is_none(), "{event}");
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
            assert_eq!(event["step_update"]["state"], "ACTIVE");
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

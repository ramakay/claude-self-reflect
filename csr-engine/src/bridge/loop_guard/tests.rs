use super::*;
use std::{
    fs::File,
    io::{BufRead, BufReader},
};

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

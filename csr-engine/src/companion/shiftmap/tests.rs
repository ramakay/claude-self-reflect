use super::*;
use serde_json::{json, Value};

const CASES: &str = include_str!("../../../tests/fixtures/companion/mapzoom/shiftmap-cases.json");

#[test]
fn test_shift_map_marked_equals_pane_py_for_every_shape_width_and_budget() {
    let data: Value = serde_json::from_str(CASES).unwrap();
    let cases = data["cases"].as_array().unwrap();
    assert!(cases.len() >= 300);
    for case in cases {
        let map = &data["maps"][case["name"].as_str().unwrap()]["map"];
        let (title, rows) = shift_map_marked(
            map,
            case["messages"].as_u64(),
            case["room"].as_u64().unwrap() as usize,
            case["shut"].as_bool().unwrap(),
            case["budget"].as_u64().map(|b| b as usize),
            case["source"].as_str(),
        );
        let rows: Vec<Value> = rows.iter().map(|(t, loud)| json!([t, loud])).collect();
        assert_eq!(
            (json!(title), json!(rows)),
            (case["title"].clone(), case["rows"].clone()),
            "{case}"
        );
        let (_, plain) = shift_map_rows(
            map,
            case["messages"].as_u64(),
            case["room"].as_u64().unwrap() as usize,
            case["source"].as_str(),
        );
        if !case["shut"].as_bool().unwrap() && case["budget"].is_null() {
            let wanted: Vec<&str> = case["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r[0].as_str().unwrap())
                .collect();
            assert_eq!(plain, wanted, "{case}");
        }
    }
}

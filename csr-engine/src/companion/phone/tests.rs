use crate::companion::pane::{legend_parts, Layout};
use serde_json::{json, Value};

const LEGENDS: &str = include_str!("../../../tests/fixtures/companion/mapzoom/legend-phone.json");

#[test]
fn test_the_legend_matches_live_labels_for_every_phone_column_and_zoom_state() {
    let mut cases: Vec<Value> = serde_json::from_str(LEGENDS).unwrap();
    assert_eq!(cases.len(), 256);
    for case in &mut cases {
        let (text, spans) = legend_parts(
            case["view"].as_str().unwrap(),
            case["width"].as_u64().unwrap() as usize,
            case["reload"].as_u64(),
            Layout {
                phone: case["phone"].as_bool().unwrap(),
                column: case["column"].as_bool().unwrap(),
                zoomed: case["zoomed"].as_bool().unwrap(),
            },
        );
        let spans: Vec<Value> = spans.iter().map(|(a, b, k)| json!([a, b, k])).collect();
        assert!(!crate::companion::render::text::plain(&text).contains("info"));
        if std::env::var_os("CSR_LEGEND_UPDATE").is_some() {
            case["text"] = json!(text);
            case["spans"] = json!(spans);
        }
        assert_eq!(
            (json!(text), json!(spans)),
            (case["text"].clone(), case["spans"].clone()),
            "{}",
            case.to_string().chars().take(160).collect::<String>()
        );
    }
    if std::env::var_os("CSR_LEGEND_UPDATE").is_some() {
        std::fs::write(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/companion/mapzoom/legend-phone.json"),
            serde_json::to_string_pretty(&cases).unwrap() + "\n",
        )
        .unwrap();
    }
}

//! 10.1.3 T3.3 and T3.4: every vendor's own meter, its warning and its week.
use super::*;
use crate::companion::contract;
use crate::companion::forecast::outlook_with;
use crate::companion::render::instrument::{text_rows, Composition, Open};
use crate::companion::string;
use serde_json::json;

const NOW: f64 = 1_800_000_000.;
const DAY: f64 = 86400.;

fn keep() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    std::fs::create_dir_all(&keep).unwrap();
    (dir, keep)
}

/// Claude's week at 20%, two days gone of seven: on pace for about 70%, calm.
fn claude_calm() -> Value {
    json!({"seven_day": {"used_percentage": 20., "resets_at": NOW + 5. * DAY}})
}

fn codex_week(percent: f64, resets_in: f64, read_ago: f64) -> Value {
    json!({"at": NOW - read_ago, "percent": percent, "resets_at": NOW + resets_in})
}

/// agy's kept reading: the Gemini group's week `left` (0..1) resetting in `resets_in`.
fn agy(left: f64, resets_in: f64, read_ago: f64) -> Value {
    json!({"agy": {"at": NOW - read_ago, "credits": null, "groups": [
        {"name": "Gemini Models", "models": ["Gemini 4 Neon"], "buckets": [
            {"window": "weekly", "left": left, "resets": NOW + resets_in},
            {"window": "5h", "left": 1.0, "resets": null}]},
        {"name": "Claude and GPT models", "models": [], "buckets": [
            {"window": "weekly", "left": 0.99, "resets": NOW + 3. * DAY}]}]}})
}

fn vendor<'a>(out: &'a Value, code: &str) -> &'a Value {
    out["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["code"] == code)
        .unwrap_or_else(|| panic!("no {code} in {out:#}"))
}

/// A composition whose figure carries `out`'s outlook as the pane hands it over.
fn composed(out: &Value, codex: Value, account: &Value) -> Composition {
    let mut c = Composition::build(&json!({}), &json!({"id": "t33"}), NOW);
    c.figure = json!({
        "outlook": {"headline": out["headline"], "windows": out["windows"]},
        "vendors": out["vendors"],
        "series": out["series"],
        "agy": account["agy"],
    });
    c.codex_week = codex;
    c
}

#[test]
fn milestone_t3_3_an_unknown_meter_says_unknown_never_zero() {
    let (_dir, keep) = keep();
    // Codex read last week (its reset has passed) and agy read 9 hours ago: both unknown now.
    record_codex(&keep, &codex_week(40., -DAY, 2. * DAY));
    record_agy(&keep, &agy(0.5, 3. * DAY, 9. * 3600.)["agy"]);
    let stale = agy(0.5, 3. * DAY, 9. * 3600.);
    let out = outlook_with(&keep, &claude_calm(), &stale, NOW);
    let cx = vendor(&out, "CX");
    assert_eq!(cx["known"], false);
    assert!(cx["used"].is_null());
    assert!(string(&cx["line"]).starts_with("meter unknown · last read 2d"));
    assert_eq!(vendor(&out, "AGY-GEMINI-7D")["known"], false);

    // Every output says unknown: the limits, the JSON card, the text rows.
    let c = composed(&out, Value::Null, &json!({}));
    let limits = contract::limits(&c);
    let codex = limits.iter().find(|l| l.code == "CX").unwrap();
    assert!(codex.unknown);
    assert_eq!(contract::used_text(codex), "unknown");
    assert!(
        codex.line.starts_with("Codex · meter unknown"),
        "{}",
        codex.line
    );
    assert!(limits
        .iter()
        .any(|l| l.code == "AGY-GEMINI-7D" && l.unknown));
    let card = contract::cards(&c)
        .into_iter()
        .find(|k| k.id == "limits")
        .unwrap();
    let row = card.rows.iter().find(|r| r.label == "Codex 7D").unwrap();
    assert_eq!(row.text, "unknown");
    assert_eq!(row.value, 0.);
    let usage = Open {
        usage: true,
        ..Open::default()
    };
    let rows = text_rows(&c, 60, 80, usage).join("\n");
    // The text rows match the Usage card: one row per window, "unknown" for a meter with no reading.
    assert!(rows.contains("Codex Weekly unknown"), "{rows}");
    assert!(rows.contains("agy Gemini Weekly unknown"), "{rows}");
    assert!(!rows.contains("Codex 7D · 0%"), "{rows}");
}

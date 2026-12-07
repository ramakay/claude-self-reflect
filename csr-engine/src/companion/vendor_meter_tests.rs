//! 10.1.3 T3.3 and T3.4: every vendor's own meter, its warning and its week.
use super::*;
use crate::companion::contract;
use crate::companion::forecast::{self, outlook_with};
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
fn milestone_t3_3_codex_close_to_the_limit_names_codex_from_its_own_meter() {
    let (_dir, keep) = keep();
    // 70% with two of seven days left: on pace for about 98% by its reset.
    record_codex(&keep, &codex_week(70., 2. * DAY, 60.));
    let out = outlook_with(&keep, &claude_calm(), &Value::Null, NOW);
    assert_eq!(
        out["headline"]["text"],
        "Close to the limit. Expect about 98% of the Codex weekly limit by reset."
    );
    assert_eq!(out["headline"]["sev"], "red");
    let cx = vendor(&out, "CX");
    assert_eq!(cx["known"], true);
    assert_eq!(cx["tick"], 98.);
    assert!(string(&cx["line"]).starts_with("On pace for about 98% by reset"));
    // Claude's own window is untouched: its line is Claude's.
    assert_eq!(out["windows"][0]["code"], "7D");
}

#[test]
fn milestone_t3_3_gemini_close_to_the_limit_reads_agy_usage() {
    let (_dir, keep) = keep();
    // 75% used with one of seven days left: on pace for about 88%.
    let account = agy(0.25, DAY, 120.);
    record_agy(&keep, &account["agy"]);
    let out = outlook_with(&keep, &claude_calm(), &account, NOW);
    assert_eq!(
        out["headline"]["text"],
        "Heading toward the limit: about 88% of the Gemini weekly limit by reset."
    );
    assert_eq!(out["headline"]["sev"], "amber");
    let gemini = vendor(&out, "AGY-GEMINI-7D");
    assert_eq!(gemini["vendor"], "Gemini");
    assert_eq!(gemini["used"], 75.);
    // agy's other group is its own meter, never folded into Claude's.
    assert_eq!(vendor(&out, "AGY-CLAUDE/GPT-7D")["vendor"], "Claude/GPT");
    // The history now holds agy's reading under its own kind.
    let kept = std::fs::read_to_string(keep.join(forecast::FILE)).unwrap();
    assert!(kept.contains("agy:Gemini Models:weekly"), "{kept}");
}

#[test]
fn milestone_t3_3_claude_sentences_stay_claudes_when_the_other_vendors_are_calm() {
    let (_dir, keep) = keep();
    record_codex(&keep, &codex_week(10., 2. * DAY, 60.));
    let alone = forecast::outlook(&keep, &claude_calm(), NOW);
    let both = outlook_with(&keep, &claude_calm(), &agy(0.9, 2. * DAY, 60.), NOW);
    assert_eq!(both["headline"], alone["headline"]);
    assert!(string(&both["headline"]["text"]).starts_with("On track."));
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

#[test]
fn milestone_t3_3_a_vendor_installed_but_never_read_is_unknown_not_missing() {
    let (_dir, keep) = keep();
    // No history and no reading of either vendor: the outlook knows nothing of them.
    let out = outlook_with(&keep, &claude_calm(), &Value::Null, NOW);
    assert_eq!(out["vendors"], json!([]));
    let mut c = composed(&out, Value::Null, &json!({}));
    assert!(contract::limits(&c).iter().all(|l| l.group == "Claude"));
    // The home has both: each shows, as unknown, never read.
    c.csr_cost.uses = json!({"installed": {"codex": true, "agy": true}});
    let limits = contract::limits(&c);
    let codex = limits.iter().find(|l| l.code == "CX").expect("Codex shows");
    assert!(codex.unknown);
    assert_eq!(codex.line, "Codex · meter unknown");
    let agy = limits
        .iter()
        .find(|l| l.code == "AGY-GEMINI-7D")
        .expect("Gemini shows");
    assert!(agy.unknown);
    assert_eq!(contract::used_text(agy), "unknown");
}

#[test]
fn milestone_t3_3_codex_pace_reaches_the_limits_chart_and_the_text_rows() {
    let (_dir, keep) = keep();
    record_codex(&keep, &codex_week(60., 2. * DAY, 60.));
    let out = outlook_with(&keep, &claude_calm(), &Value::Null, NOW);
    let c = composed(&out, codex_week(60., 2. * DAY, 60.), &json!({}));
    let limits = contract::limits(&c);
    let codex = limits.iter().find(|l| l.code == "CX").unwrap();
    assert!(!codex.unknown);
    assert_eq!(codex.tick, Some(84.));
    assert_eq!(codex.sev, "amber");
    assert!(
        codex
            .line
            .starts_with("Codex · On pace for about 84% by reset"),
        "{}",
        codex.line
    );
    let head = contract::headline(&c).unwrap();
    assert_eq!(
        head.0,
        "Heading toward the limit: about 84% of the Codex weekly limit by reset."
    );
}

#[test]
fn milestone_t3_4_series_has_one_week_per_vendor_with_its_reset() {
    let (_dir, keep) = keep();
    record_codex(&keep, &codex_week(30., 2. * DAY, 2. * 3600.));
    record_codex(&keep, &codex_week(40., 2. * DAY, 60.));
    let account = agy(0.6, 4. * DAY, 60.);
    record_agy(&keep, &account["agy"]);
    let out = outlook_with(&keep, &claude_calm(), &account, NOW);
    let series = out["series"].as_array().unwrap();
    let names: Vec<&str> = series.iter().map(|s| string(&s["vendor"])).collect();
    // Claude/GPT has used 1%: it is drawn; it never joins Claude's line.
    assert_eq!(names, ["Claude", "Codex", "Gemini", "Claude/GPT"]);
    let codex = &series[1];
    assert_eq!(codex["resets"], NOW + 2. * DAY);
    assert_eq!(codex["start"], NOW + 2. * DAY - 7. * DAY);
    assert_eq!(codex["points"].as_array().unwrap().len(), 2);
    assert_eq!(codex["seen"], 2);
    assert!(codex["at_reset"].as_f64().unwrap() > 40.);
    // Claude's week stands on the reading it has, even with no history line yet.
    assert_eq!(series[0]["seen"], 1);
    assert_eq!(series[0]["resets"], NOW + 5. * DAY);
}

#[test]
fn milestone_t3_4_a_long_history_is_thinned_and_keeps_its_newest_reading() {
    let (_dir, keep) = keep();
    for i in 0..200 {
        let ago = (200 - i) as f64 * 900.;
        record_codex(&keep, &codex_week(i as f64 / 5., 2. * DAY, ago));
    }
    let out = outlook_with(&keep, &claude_calm(), &Value::Null, NOW);
    let points = out["series"][1]["points"].as_array().unwrap();
    assert!(points.len() <= SERIES_POINTS + 1, "{}", points.len());
    assert_eq!(points.last().unwrap()[1], 39.8);
}

#[test]
fn calm_headline_leads_with_codex_or_agy_when_viewer_matches() {
    let (_dir, keep) = keep();
    record_codex(&keep, &codex_week(12.0, 2. * DAY, 300.0));
    let account = agy(0.90, 4. * DAY, 300.0);
    let claude_res = forecast::outlook_with_for(
        &keep,
        &claude_calm(),
        &account,
        NOW,
        crate::bridge::item::Provider::Claude,
    );
    let claude_head = claude_res["headline"]["text"].as_str().unwrap();

    let cx = forecast::outlook_with_for(
        &keep,
        &claude_calm(),
        &account,
        NOW,
        crate::bridge::item::Provider::Codex,
    );
    let cx_head = cx["headline"]["text"].as_str().unwrap();
    assert_ne!(
        cx_head, claude_head,
        "Codex reset (2d) differs from Claude (5d): {cx_head}"
    );

    let ag = forecast::outlook_with_for(
        &keep,
        &claude_calm(),
        &account,
        NOW,
        crate::bridge::item::Provider::Agy,
    );
    let ag_head = ag["headline"]["text"].as_str().unwrap();
    assert_ne!(
        ag_head, claude_head,
        "agy reset (4d) differs from Claude (5d): {ag_head}"
    );
    assert_ne!(
        ag_head, cx_head,
        "agy reset (4d) differs from Codex (2d): {ag_head}"
    );
}

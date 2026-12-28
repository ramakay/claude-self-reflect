//! S17: usage card head names every read vendor and states where work goes.
#[path = "support/pane_home.rs"]
mod pane_home;

use clap::Parser;
use csr_engine::companion::{
    cli::PaneArgs,
    contract,
    forecast::record,
    pane::Pane,
    paths::Paths,
    png::compose,
    render::{kitty::set_cell_override, theme::Theme},
    vendor_meter::{record_agy, record_codex},
};
use pane_home::*;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

const SID: &str = "sess-now";
const DAY: f64 = 86400.;

fn screenshot_now() -> f64 {
    chrono::DateTime::parse_from_rfc3339("2026-12-01T15:30:00-08:00")
        .unwrap()
        .timestamp() as f64
}

fn pane_args(page: &str, cols: usize, rows: usize) -> PaneArgs {
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    TestArgs::parse_from([
        "test",
        "--repo",
        repo().to_str().unwrap(),
        "--frame",
        "--page",
        page,
        "--cols",
        &cols.to_string(),
        "--rows",
        &rows.to_string(),
        "--sid",
        SID,
    ])
    .pane
}

fn json_cards_args() -> PaneArgs {
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    TestArgs::parse_from([
        "test",
        "--repo",
        repo().to_str().unwrap(),
        "--json",
        "--cards",
        "--sid",
        SID,
    ])
    .pane
}

fn iso(epoch: f64) -> String {
    chrono::DateTime::from_timestamp(epoch as i64, 0)
        .unwrap()
        .to_rfc3339()
}

fn clear_codex_rollouts(paths: &Paths) {
    let sessions = paths.home.join(".codex/sessions");
    if sessions.exists() {
        let _ = fs::remove_dir_all(&sessions);
    }
}

fn seed_codex_rollout(paths: &Paths, at: f64, used_pct: f64, resets_at: f64) {
    clear_codex_rollouts(paths);
    let dir = paths.home.join(".codex/sessions/2026/12/01");
    fs::create_dir_all(&dir).unwrap();
    let lines = [
        json!({
            "type": "session_meta",
            "timestamp": iso(at - 600.),
            "payload": {"id": "codex-s17", "timestamp": iso(at - 600.), "cwd": repo().to_string_lossy()}
        })
        .to_string(),
        json!({
            "type": "turn_context",
            "timestamp": iso(at - 300.),
            "payload": {"model": "gpt-6.2-sol", "effort": "high", "cwd": repo().to_string_lossy()}
        })
        .to_string(),
        json!({
            "type": "event_msg",
            "timestamp": iso(at),
            "payload": {
                "type": "token_count",
                "info": {"total_token_usage": {"total_tokens": 120000}},
                "rate_limits": {
                    "limit_id": "codex",
                    "primary": {
                        "window_minutes": 10080,
                        "used_percent": used_pct,
                        "resets_at": iso(resets_at)
                    }
                }
            }
        })
        .to_string(),
    ];
    fs::write(dir.join("rollout-s17.jsonl"), lines.join("\n") + "\n").unwrap();
}

fn seed_claude(
    paths: &Paths,
    now: f64,
    five_pct: f64,
    five_resets: f64,
    week_pct: f64,
    week_resets: f64,
) {
    let usage_dir = paths.keep.join("usage");
    if usage_dir.exists() {
        for entry in fs::read_dir(&usage_dir).unwrap().flatten() {
            let _ = fs::remove_file(entry.path());
        }
    }
    let usage = json!({
        "at": now - 30.,
        "context": {"percent": 20, "tokens": 200000, "window": 1000000},
        "rateLimits": [
            {"kind": "five_hour", "percentUsed": five_pct, "resetsAt": iso(five_resets)},
            {"kind": "seven_day", "percentUsed": week_pct, "resetsAt": iso(week_resets)}
        ],
        "cost": {"usd": 2.4}
    });
    write_json(&usage_dir.join(format!("{SID}.json")), &usage);
    record(
        &paths.keep,
        now - 30.,
        &json!({
            "five_hour": {"used_percentage": five_pct, "resets_at": five_resets},
            "seven_day": {"used_percentage": week_pct, "resets_at": week_resets}
        }),
    );
}

fn seed_fable(paths: &Paths, now: f64, fable_pct: f64, of_week: f64, resets: f64) {
    write_json(&paths.keep.join("model-limits.json"), &json!({"on": true}));
    write_json(
        &paths.keep.join("claude-usage.json"),
        &json!({
            "at": now - 30.,
            "scoped": [{
                "model": "Fable",
                "used": fable_pct,
                "resets": resets,
                "of_week": of_week,
                "allowance": 50.0
            }]
        }),
    );
}

fn seed_agy(paths: &Paths, agy: &Value) {
    // This integration target exercises written meter fixtures. Any attempted live probe
    // is directed to a no-op binary before enabling the fixture reader.
    std::env::set_var("CSR_AGY_BIN", "/usr/bin/false");
    std::env::set_var("BROWSER", "/usr/bin/false");
    std::env::remove_var("CSR_NO_AGY");
    write_json(&paths.keep.join("agy-usage.json"), agy);
    record_agy(&paths.keep, agy);
}

/// Fixture matching the 12-01 ~15:30 PST screenshot readings.
fn screenshot_fixture() -> (tempfile::TempDir, Paths, f64) {
    let (home, paths) = state_home("02-running");
    let now = screenshot_now();
    // Claude Weekly 47%, runs out ~Fri 8:58 pm (3d 5h 28m from Tue 15:30 = 278,880 s).
    let claude_week_resets = now + 357_491.;
    seed_claude(&paths, now, 12., now + 3.5 * 3600., 47., claude_week_resets);
    seed_fable(&paths, now, 19., 10., claude_week_resets);
    // Codex Weekly 53%, runs out ~Fri 1:52 am (2d 10h 22m from Tue 15:30 = 210,120 s), resets in 4d 6h.
    let codex_resets = now + 367_856.;
    seed_codex_rollout(&paths, now - 60., 53., codex_resets);
    record_codex(
        &paths.keep,
        &json!({"at": now - 60., "percent": 53., "resets_at": codex_resets}),
    );
    // agy Gemini: 5 Hour 10% (90% left), Weekly 5% (~47% at reset).
    // agy Claude/GPT: 5 Hour 0%, Weekly 5% (~7% at reset).
    let agy = json!({
        "at": now - 60.,
        "credits": null,
        "groups": [
            {
                "name": "Gemini Models",
                "models": ["Gemini 4 Neon", "Gemini 3.8 Flash"],
                "buckets": [
                    {"window": "5h", "left": 0.90, "resets": now + 16_500.},
                    {"window": "weekly", "left": 0.95, "resets": now + 540_460.}
                ]
            },
            {
                "name": "Claude and GPT models",
                "models": ["Claude Fable 4.7", "GPT-OSS 120B"],
                "buckets": [
                    {"window": "5h", "left": 1.00, "resets": null},
                    {"window": "weekly", "left": 0.95, "resets": now + 172_800.}
                ]
            }
        ]
    });
    seed_agy(&paths, &agy);
    (home, paths, now)
}

fn overlaps(runs: &[(f32, f32, f32, f32, String)]) -> usize {
    let mut bad = 0;
    for i in 0..runs.len() {
        for j in i + 1..runs.len() {
            let (a, b) = (&runs[i], &runs[j]);
            let w = a.2.min(b.2) - a.0.max(b.0);
            let h = a.3.min(b.3) - a.1.max(b.1);
            if w > 0.5 && h > 0.5 {
                bad += 1;
            }
        }
    }
    bad
}

#[test]
fn screenshot_readings_give_four_vendor_lines_and_direction_toward_agy() {
    let (_home, paths, now) = screenshot_fixture();
    let json = contract::pane_json(&paths, &json_cards_args(), SID, now);
    let limits_card = json["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "limits")
        .unwrap();

    // Multi-line head in the card contract: all 4 read vendors plus the direction line.
    let card_text: Vec<&str> = limits_card["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["text"].as_str())
        .collect();
    let title = limits_card["title"].as_str().unwrap();
    let combined = format!("{title}\n{}", card_text.join("\n"));

    assert!(combined.contains("Claude"));
    assert!(combined.contains("Codex"));
    assert!(combined.contains("agy Gemini"));
    assert!(combined.contains("agy Claude/GPT"));
    assert!(combined.contains("runs out"));
    assert!(combined.contains("est."));
    assert!(combined.contains("agy"));
    assert!(title.contains("95% weekly left"));
    assert!(!title.contains("90%"));
    assert!(!combined.contains("7D"));
    assert!(!combined.contains("5H"));
    assert!(!combined.contains("CX"));

    // Verify rendered Usage page at 35x30 pixels and text rows.
    set_cell_override(Some((26, 58)));
    let mut pane = Pane::new(paths.clone(), &pane_args("usage", 35, 30));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    let _lines = pane.frame(35, 30, now);
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    assert!(metrics.overdrawn.is_empty());
    assert_eq!(overlaps(&metrics.text_runs), 0);
    let dash = metrics.dash.as_ref().unwrap();
    // DESIGN §5 A: the card's headline is the direction alone. The four pace lines under it are
    // gone; each vendor is a column of the chart with its pace mark (DESIGN §5 C).
    let head_text = dash.headline.as_ref().unwrap().0.clone();
    assert!(head_text.contains("Send big jobs to agy"));
    assert!(head_text.contains("95% weekly left"));
    assert!(!head_text.contains("runs out"));
    assert!(!head_text.contains("7D"));
    assert!(!head_text.contains("5H"));
    assert!(!head_text.contains("CX"));
    let names: Vec<&str> = dash.limits.iter().map(|l| l.name.as_str()).collect();
    assert!(dash.limits.iter().any(|l| l.code == "5H"), "{names:?}");
    for vendor in ["Codex", "agy Gemini", "agy Claude/GPT"] {
        assert!(names.iter().any(|n| n.starts_with(vendor)), "{vendor}");
    }

    // Text mode (35 cols): the direction, then a row per vendor window in the card's words.
    pane.pixels = false;
    let text_frame = pane.frame(35, 30, now).join("\n");
    set_cell_override(None);
    assert!(text_frame.contains("Send big jobs to agy"));
    assert!(text_frame.contains("Vendors: % used"));
    assert!(text_frame.contains("Codex Weekly"));
    assert!(text_frame.contains("agy Gemini"));
    assert!(text_frame.contains("agy Claude/GPT"));
    assert!(!text_frame.contains("(est.)"));
}

#[test]
fn agy_near_limit_directs_work_away_from_agy() {
    let (_home, paths, now) = screenshot_fixture();
    // Put agy Gemini at 88% used (12% left, above 75% threshold) and agy Claude/GPT at 92% used.
    // Codex has plenty of headroom (20% used, ~40% at reset).
    let codex_resets = now + 3.5 * DAY;
    seed_codex_rollout(&paths, now - 60., 20., codex_resets);
    record_codex(
        &paths.keep,
        &json!({"at": now - 60., "percent": 20., "resets_at": codex_resets}),
    );
    seed_claude(&paths, now, 10., now + 3. * 3600., 30., now + 3.5 * DAY);
    let agy_hot = json!({
        "at": now - 60.,
        "credits": null,
        "groups": [
            {
                "name": "Gemini Models",
                "models": ["Gemini 4 Neon"],
                "buckets": [
                    {"window": "5h", "left": 0.12, "resets": now + 7200.},
                    {"window": "weekly", "left": 0.15, "resets": now + 3. * DAY}
                ]
            },
            {
                "name": "Claude and GPT models",
                "models": ["Claude Fable 4.7"],
                "buckets": [
                    {"window": "5h", "left": 0.08, "resets": now + 7200.},
                    {"window": "weekly", "left": 0.10, "resets": now + 3. * DAY}
                ]
            }
        ]
    });
    seed_agy(&paths, &agy_hot);

    let json = contract::pane_json(&paths, &json_cards_args(), SID, now);
    let limits_card = json["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "limits")
        .unwrap();
    let title = limits_card["title"].as_str().unwrap();
    assert!(!title.contains("big jobs to agy"));
    assert!(title.contains("near its limit"));
    assert!(title.contains("Codex") || title.contains("Claude"));

    // When ALL read vendors are near or over their limits, direction warns and sends work nowhere.
    // Later than the reading above: the history keeps no second one of the same second.
    seed_codex_rollout(&paths, now - 30., 92., now + 2. * DAY);
    record_codex(
        &paths.keep,
        &json!({"at": now - 30., "percent": 92., "resets_at": now + 2. * DAY}),
    );
    seed_claude(&paths, now, 90., now + 2. * 3600., 93., now + 2. * DAY);
    let json_all_hot = contract::pane_json(&paths, &json_cards_args(), SID, now);
    let card_hot = json_all_hot["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "limits")
        .unwrap();
    let hot_title = card_hot["title"].as_str().unwrap();
    assert!(!hot_title.contains("big jobs to agy"));
    // Fable Table 1 row 46: the words of this variant, a full stop in place of the `;`.
    assert!(
        hot_title.contains("Every plan is near its limit. Hold other work until a reset."),
        "{hot_title}"
    );
}

#[test]
fn unread_or_unknown_vendor_gets_no_head_line() {
    let (_home, paths) = state_home("02-running");
    let now = screenshot_now();
    // Make agy stale (9 hours old) and Codex past its reset (unknown).
    let stale_agy = json!({
        "at": now - 9. * 3600.,
        "credits": null,
        "groups": [{
            "name": "Gemini Models",
            "models": ["Gemini 4 Neon"],
            "buckets": [{"window": "weekly", "left": 0.50, "resets": now + 3. * DAY}]
        }]
    });
    write_json(&paths.keep.join("agy-usage.json"), &stale_agy);
    clear_codex_rollouts(&paths);
    seed_claude(&paths, now, 12., now + 3.5 * 3600., 20., now + 4. * DAY);
    record_codex(
        &paths.keep,
        &json!({"at": now - 2. * DAY, "percent": 40., "resets_at": now - DAY}),
    );
    record_agy(&paths.keep, &stale_agy);

    set_cell_override(Some((26, 58)));
    let mut pane = Pane::new(paths.clone(), &pane_args("usage", 35, 30));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(35, 30, now);
    set_cell_override(None);

    let head = pane
        .instrument_metrics
        .as_ref()
        .unwrap()
        .dash
        .as_ref()
        .unwrap()
        .headline
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert!(!head.contains("Codex"));
    assert!(!head.contains("agy Gemini"));
    assert!(!head.contains("agy Claude/GPT"));

    // When Claude and Codex are read while agy is stale, head lists both and omits agy.
    let (_home2, paths2) = state_home("02-running");
    write_json(&paths2.keep.join("agy-usage.json"), &stale_agy);
    seed_claude(&paths2, now, 12., now + 3.5 * 3600., 20., now + 4. * DAY);
    seed_codex_rollout(&paths2, now - 60., 35., now + 4. * DAY);
    record_codex(
        &paths2.keep,
        &json!({"at": now - 60., "percent": 35., "resets_at": now + 4. * DAY}),
    );
    record_agy(&paths2.keep, &stale_agy);
    set_cell_override(Some((26, 58)));
    let mut pane2 = Pane::new(paths2, &pane_args("usage", 35, 30));
    pane2.theme = Theme::Dark;
    pane2.pixels = true;
    pane2.enable_cards();
    pane2.frame(35, 30, now);
    set_cell_override(None);
    let dash2 = pane2
        .instrument_metrics
        .as_ref()
        .unwrap()
        .dash
        .as_ref()
        .unwrap();
    // DESIGN §5 A: the headline holds no vendor line; Claude and Codex are columns of the chart.
    let head2 = dash2.headline.as_ref().unwrap().0.clone();
    let dir2 = head2.lines().next().unwrap_or("");
    assert!(!dir2.contains("agy Gemini"));
    assert!(!dir2.contains("agy Claude/GPT"));
    assert!(!dir2.contains("big jobs to agy"));
    assert!(head2.contains("agyC ?") && head2.contains("agyG ?"));
    assert!(!head2.contains("agyG 50"));
    assert!(dash2.limits.iter().any(|l| l.code == "5H"));
    assert!(dash2.limits.iter().any(|l| l.name.starts_with("Codex")));
}

#[test]
fn a_plan_under_its_floor_puts_the_next_claude_source_in_the_headline_and_the_models_line_under_it()
{
    let (_home, paths, now) = screenshot_fixture();
    // The plan's week is 95% used: 5% left, under the default floor of 10%. A later sample, so it
    // is the history's last one (the plan's meter reads the last `seven_day` sample).
    let now = now + 120.;
    seed_claude(&paths, now, 10., now + 3. * 3600., 95., now + 3.5 * DAY);
    set_cell_override(Some((26, 58)));
    let mut pane = Pane::new(paths, &pane_args("usage", 35, 30));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(35, 30, now);
    let head = pane
        .instrument_metrics
        .as_ref()
        .unwrap()
        .dash
        .as_ref()
        .unwrap()
        .headline
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert!(
        head.starts_with("Claude plan is low (5% left, floor 10%)."),
        "the headline names the low plan first"
    );
    assert!(head.contains("Next Claude source with room:") || head.contains("move work to"));
    assert!(head.contains("Left: plan 5"));
    // The text rows say the same two things.
    pane.pixels = false;
    let text = pane.frame(35, 30, now).join("\n");
    set_cell_override(None);
    assert!(text.contains("Claude plan is low"));
    assert!(text.contains("Left: plan 5"));
}

#[test]
fn usage_head_fits_live_and_short_panes_without_overflow_or_overlap() {
    let (_home, paths, now) = screenshot_fixture();
    for (cols, rows, cell) in [(35, 30, (26, 58)), (35, 20, (26, 58)), (32, 16, (16, 34))] {
        set_cell_override(Some(cell));
        for theme in [Theme::Dark, Theme::Light] {
            let mut pane = Pane::new(paths.clone(), &pane_args("usage", cols, rows));
            pane.theme = theme;
            pane.pixels = true;
            pane.enable_cards();
            pane.frame(cols, rows, now);
            let m = pane.instrument_metrics.as_ref().unwrap();
            assert!(m.overdrawn.is_empty());
            assert_eq!(overlaps(&m.text_runs), 0);
            for run in &m.text_runs {
                assert!(run.3 <= m.limit + 0.5);
            }
        }
    }
    set_cell_override(None);
}

#[test]
fn direction_number_and_window_match_the_same_bucket() {
    let (_home, paths, now) = screenshot_fixture();
    let json = contract::pane_json(&paths, &json_cards_args(), SID, now);
    let card = json["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "limits")
        .unwrap();
    let title = card["title"].as_str().unwrap();
    assert!(title.contains("95% weekly left"));
    assert!(!title.contains("90%"));
    assert!(!title.contains("5 Hour"));

    // When agy Gemini only has a 5h bucket (no weekly bucket), the percentage and window label
    // both come from that 5 Hour bucket.
    let (_home2, paths2) = state_home("02-running");
    seed_claude(&paths2, now, 12., now + 3.5 * 3600., 52., now + 4. * DAY);
    clear_codex_rollouts(&paths2);
    let agy_5h_only = json!({
        "at": now - 60.,
        "credits": null,
        "groups": [{
            "name": "Gemini Models",
            "models": ["Gemini 4 Neon"],
            "buckets": [{"window": "5h", "left": 0.85, "resets": now + 10_000.}]
        }]
    });
    seed_agy(&paths2, &agy_5h_only);
    let json2 = contract::pane_json(&paths2, &json_cards_args(), SID, now);
    let card2 = json2["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "limits")
        .unwrap();
    let title2 = card2["title"].as_str().unwrap();
    assert!(title2.contains("85% 5 Hour left"));
    assert!(!title2.contains("weekly"));
}

#[test]
#[ignore]
fn s17_render_usage_head_shots() {
    let dir = std::env::var_os("CSR_SHOTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/s17-shots"));
    fs::create_dir_all(&dir).unwrap();
    let (_home, paths, now) = screenshot_fixture();
    // Use Pacific time so the rendered PNG matches the owner's timezone.
    std::env::set_var("TZ", "America/Los_Angeles");

    set_cell_override(Some((26, 58)));
    let mut pane = Pane::new(paths, &pane_args("usage", 35, 30));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    let lines = pane.frame(35, 30, now);
    let pane_img = compose(&lines, &pane.placed, 35, 30, (26, 58), Theme::Dark).unwrap();
    pane_img.save(dir.join("pane-35x30.png")).unwrap();
    if let Some(first) = pane.placed.first() {
        fs::write(dir.join("card.png"), &first.png).unwrap();
    }
    if let Some(head) = pane
        .instrument_metrics
        .as_ref()
        .and_then(|m| m.dash.as_ref())
        .and_then(|d| d.headline.as_ref())
    {
        fs::write(dir.join("head.txt"), format!("{}\n({})\n", head.0, head.1)).unwrap();
    }
    set_cell_override(None);
}

#[test]
fn print_pane_frames_for_review() {
    let (_home, paths, now) = screenshot_fixture();
    let now = now + 120.;
    seed_claude(&paths, now, 10., now + 3. * 3600., 95., now + 3.5 * DAY);
    set_cell_override(Some((26, 58)));
    let mut pane = Pane::new(paths, &pane_args("usage", 35, 30));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    let _ = pane.frame(35, 30, now);
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    let dash = metrics.dash.as_ref().unwrap();
    println!("=== PIXEL DASHBOARD 35x30 ===");
    println!("headline:\n{}", dash.headline.as_ref().unwrap().0);
    let mut left_runs = 0;
    for run in &metrics.text_runs {
        if run.4.contains("Left:") {
            println!("drawn Left run: {:?}", run.4);
            assert!(!run.4.ends_with('…'), "pixel Left run truncated");
            left_runs += 1;
        }
    }
    assert!(left_runs >= 1);
    pane.pixels = false;
    let text_lines = pane.frame(35, 30, now);
    set_cell_override(None);
    println!("=== TEXT USAGE PAGE 35x30 ({} rows) ===", text_lines.len());
    for (i, line) in text_lines.iter().enumerate() {
        println!("{:>2}: {line}", i + 1);
    }
    let left_start = text_lines
        .iter()
        .position(|l| l.contains("Left:"))
        .expect("Left line in text frame");
    let ctx_start = text_lines
        .iter()
        .position(|l| l.contains("CTX "))
        .expect("CTX line in text frame");
    assert!(
        ctx_start - left_start <= 2,
        "left quota line exceeds the row limit"
    );
}

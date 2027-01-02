//! S17: usage card head names every read vendor and states where work goes.
#[path = "support/pane_home.rs"]
mod pane_home;

use clap::Parser;
use csr_engine::companion::{
    cli::PaneArgs,
    forecast::record,
    pane::Pane,
    paths::Paths,
    render::{kitty::set_cell_override, theme::Theme},
    vendor_meter::{record_agy, record_codex},
};
use pane_home::*;
use serde_json::json;
use std::fs;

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

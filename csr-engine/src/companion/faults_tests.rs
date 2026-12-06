use super::*;
use chrono::{DateTime, SecondsFormat};
use serde_json::json;
use std::fs;
use std::time::Instant;

const NOW: f64 = 1_796_526_000.0;

fn iso(ts: f64) -> String {
    DateTime::from_timestamp(ts as i64, 0)
        .unwrap()
        .to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn setup_dirs() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("csr-companion");
    let logs = dir.path().join("logs");
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&logs).unwrap();
    (dir, keep, logs)
}

#[test]
fn quiet_dirs_and_fresh_feeds_emit_no_faults() {
    let (_dir, keep, logs) = setup_dirs();
    assert!(read(&keep, &logs, NOW).is_empty());

    fs::write(
        keep.join("claude-usage.json"),
        json!({
            "at": NOW - 60.0,
            "scoped": [{"model": "Fable", "used": 50.0}]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        keep.join("usage-history.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"at": NOW - 120.0, "kind": "seven_day", "used": 40.0, "resets": NOW + 86400.0}),
            json!({"at": NOW - 3600.0, "kind": "codex:weekly", "used": 20.0, "resets": NOW + 86400.0}),
        ),
    )
    .unwrap();
    fs::write(
        keep.join("agy-usage.json"),
        json!({
            "at": NOW - 1800.0,
            "groups": [{"name": "Gemini Models", "buckets": []}]
        })
        .to_string(),
    )
    .unwrap();
    // Only 4 warnings in the last 30 min (below threshold of 5) and 6 INFO lines.
    let mut lines = Vec::new();
    for i in 0..4 {
        lines.push(format!(
            "{}  WARN csr_engine::bridge: bridge retention maintenance failed error=disk I/O error",
            iso(NOW - 600.0 + i as f64 * 60.0)
        ));
    }
    for i in 0..6 {
        lines.push(format!(
            "{}  INFO csr_engine::daemon: periodic tick",
            iso(NOW - 300.0 + i as f64 * 30.0)
        ));
    }
    fs::write(logs.join("daemon.err.log"), lines.join("\n")).unwrap();

    assert!(read(&keep, &logs, NOW).is_empty());
}

#[test]
fn detects_repeated_ansi_daemon_bridge_disk_io_fault() {
    let (_dir, keep, logs) = setup_dirs();
    let oldest = NOW - 2.0 * 3600.0;
    let mut lines = vec![format!(
        "\x1b[2m{}\x1b[0m \x1b[33m WARN\x1b[0m \x1b[2mcsr_engine::bridge\x1b[0m\x1b[2m:\x1b[0m bridge retention maintenance failed \x1b[3merror\x1b[0m\x1b[2m=\x1b[0mdisk I/O error",
        iso(oldest)
    )];
    for i in 0..5 {
        lines.push(format!(
            "\x1b[2m{}\x1b[0m \x1b[33m WARN\x1b[0m \x1b[2mcsr_engine::bridge\x1b[0m\x1b[2m:\x1b[0m bridge retention maintenance failed \x1b[3merror\x1b[0m\x1b[2m=\x1b[0mdisk I/O error",
            iso(NOW - 1200.0 + i as f64 * 60.0)
        ));
    }
    fs::write(logs.join("daemon.err.log"), lines.join("\n")).unwrap();

    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    let f = &faults[0];
    assert_eq!(f.kind, FaultKind::DaemonLog);
    assert_eq!(f.count, 5);
    assert_eq!(f.since, oldest);
    assert_eq!(f.action, "csr-engine status --deep");
    assert!(f.words.contains("Bridge"));
    assert!(f.words.contains("2 h"));
    assert!(f.words.contains("disk I/O"));
    assert!(f.words.chars().count() <= WORDS_MAX);
}

#[test]
fn detects_repeated_file_is_not_a_database_fault() {
    let (_dir, keep, logs) = setup_dirs();
    let mut lines = Vec::new();
    for i in 0..5 {
        lines.push(format!(
            "{} ERROR csr_engine::bridge: bridge retention maintenance failed error=file is not a database",
            iso(NOW - 900.0 + i as f64 * 60.0)
        ));
    }
    fs::write(logs.join("daemon.err.log"), lines.join("\n")).unwrap();

    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::DaemonLog);
    assert_eq!(faults[0].count, 5);
    assert!(faults[0].words.contains("not a DB"));
    assert_eq!(faults[0].action, "csr-engine status --deep");
    assert!(faults[0].words.chars().count() <= WORDS_MAX);
}

#[test]
fn normalization_strips_timestamps_uuids_and_ids() {
    let (_dir, keep, logs) = setup_dirs();
    let mut lines = Vec::new();
    for i in 0..5 {
        let ts = iso(NOW - 600.0 + i as f64 * 60.0);
        let uuid = format!("11111111-2222-3333-4444-55555555555{i}");
        let pid = 10000 + i;
        lines.push(format!(
            "{ts} WARN csr_engine::storage: write failed sid=sess-{pid} id={uuid} pid={pid} took={i}4ms error=database is locked"
        ));
    }
    fs::write(logs.join("daemon.err.log"), lines.join("\n")).unwrap();

    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].count, 5);
    assert!(faults[0].words.contains("Store"));
    assert!(faults[0].words.contains("DB locked"));
    assert!(faults[0].words.chars().count() <= WORDS_MAX);
}

#[test]
fn old_daemon_warnings_outside_thirty_min_window_do_not_trigger() {
    let (_dir, keep, logs) = setup_dirs();
    let mut lines = Vec::new();
    for i in 0..10 {
        lines.push(format!(
            "{} WARN csr_engine::bridge: bridge retention maintenance failed error=disk I/O error",
            iso(NOW - 3600.0 + i as f64 * 60.0)
        ));
    }
    fs::write(logs.join("daemon.err.log"), lines.join("\n")).unwrap();

    assert!(read(&keep, &logs, NOW).is_empty());
}

#[test]
fn bounded_tail_read_ignores_bytes_beyond_256kib_and_runs_under_20ms() {
    let (_dir, keep, logs) = setup_dirs();
    let warn_line = format!(
        "{} WARN csr_engine::bridge: bridge retention maintenance failed error=disk I/O error\n",
        iso(NOW - 300.0)
    );
    let info_line = format!(
        "{} INFO csr_engine::daemon: steady heartbeat padding line for bounded tail check\n",
        iso(NOW - 60.0)
    );

    // Case 1: 6 recent WARNs buried behind > 270 KiB of later INFO lines are outside the 256 KiB tail.
    let mut content = String::new();
    for _ in 0..6 {
        content.push_str(&warn_line);
    }
    while content.len() < (MAX_LOG_BYTES as usize) + 16 * 1024 {
        content.push_str(&info_line);
    }
    fs::write(logs.join("daemon.err.log"), &content).unwrap();
    assert!(read(&keep, &logs, NOW).is_empty());

    // Case 2: > 300 KiB of INFO lines followed by 5 recent WARNs in the tail finishes quickly.
    let mut tail_content = String::new();
    while tail_content.len() < 300 * 1024 {
        tail_content.push_str(&info_line);
    }
    for _ in 0..5 {
        tail_content.push_str(&warn_line);
    }
    fs::write(logs.join("daemon.err.log"), &tail_content).unwrap();

    let start = Instant::now();
    let faults = read(&keep, &logs, NOW);
    let elapsed = start.elapsed();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].count, 5);
    assert!(elapsed < std::time::Duration::from_millis(20));
}

#[test]
fn detects_claude_seven_day_missing_or_stale_and_stays_quiet_when_healthy() {
    let (_dir, keep, logs) = setup_dirs();

    // Fresh claude-usage.json with only scoped row and no seven_day history -> missing fault.
    fs::write(
        keep.join("claude-usage.json"),
        json!({"at": NOW - 60.0, "scoped": [{"model": "Fable", "used": 50.0}]}).to_string(),
    )
    .unwrap();
    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::ClaudeFeed);
    assert_eq!(faults[0].words, "Claude 7d row missing");
    assert_eq!(faults[0].action, "reopen the pane");
    assert!(faults[0].words.chars().count() <= WORDS_MAX);

    // Fresh claude-usage.json with only scoped row + 45 min old seven_day in history -> partial/stale.
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"at": NOW - 2700.0, "kind": "seven_day", "used": 87.0, "resets": NOW + 86400.0})
            .to_string(),
    )
    .unwrap();
    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::ClaudeFeed);
    assert!(faults[0].words.contains("45 m"));
    assert_eq!(faults[0].action, "reopen the pane");
    assert!(faults[0].words.chars().count() <= WORDS_MAX);

    // Fresh seven_day in history -> quiet.
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"at": NOW - 300.0, "kind": "seven_day", "used": 87.0, "resets": NOW + 86400.0})
            .to_string(),
    )
    .unwrap();
    assert!(read(&keep, &logs, NOW).is_empty());

    // Stale seven_day in history with no fresh claude-usage.json -> stale feed fault.
    fs::remove_file(keep.join("claude-usage.json")).unwrap();
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"at": NOW - 7200.0, "kind": "seven_day", "used": 87.0, "resets": NOW + 86400.0})
            .to_string(),
    )
    .unwrap();
    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::ClaudeFeed);
    assert!(faults[0].words.contains("2 h"));
    assert!(faults[0].words.chars().count() <= WORDS_MAX);

    // Fresh claude-usage.json carrying its own seven_day object -> quiet.
    fs::remove_file(keep.join("usage-history.jsonl")).unwrap();
    fs::write(
        keep.join("claude-usage.json"),
        json!({"at": NOW - 120.0, "seven_day": {"used_percentage": 50.0}}).to_string(),
    )
    .unwrap();
    assert!(read(&keep, &logs, NOW).is_empty());
}

#[test]
fn detects_stale_codex_weekly_reading_and_accepts_fresh_reading() {
    let (_dir, keep, logs) = setup_dirs();
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"at": NOW - 15.0 * 3600.0, "kind": "codex:weekly", "used": 48.0, "resets": NOW + 86400.0})
            .to_string(),
    )
    .unwrap();

    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::CodexFeed);
    assert!(faults[0].words.contains("Codex"));
    assert!(faults[0].words.contains("15 h"));
    assert_eq!(faults[0].action, "reopen the pane");
    assert!(faults[0].words.chars().count() <= WORDS_MAX);

    // Fresh Codex reading (1 h old) -> quiet.
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"at": NOW - 3600.0, "kind": "codex:weekly", "used": 48.0, "resets": NOW + 86400.0})
            .to_string(),
    )
    .unwrap();
    assert!(read(&keep, &logs, NOW).is_empty());
}

#[test]
fn detects_stale_or_partial_agy_feed_and_accepts_fresh_reading() {
    let (_dir, keep, logs) = setup_dirs();
    fs::write(
        keep.join("agy-usage.json"),
        json!({
            "at": NOW - 3.0 * 3600.0,
            "groups": [{"name": "Gemini Models", "buckets": []}]
        })
        .to_string(),
    )
    .unwrap();

    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::AgyFeed);
    assert!(faults[0].words.contains("agy"));
    assert!(faults[0].words.contains("3 h"));
    assert_eq!(faults[0].action, "reopen the pane");
    assert!(faults[0].words.chars().count() <= WORDS_MAX);

    // Fresh agy file with missing/empty groups -> partial fault.
    fs::write(
        keep.join("agy-usage.json"),
        json!({"at": NOW - 60.0, "groups": []}).to_string(),
    )
    .unwrap();
    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].kind, FaultKind::AgyFeed);
    assert_eq!(faults[0].words, "agy usage groups missing");
    assert!(faults[0].words.chars().count() <= WORDS_MAX);

    // Fresh agy file with groups -> quiet.
    fs::write(
        keep.join("agy-usage.json"),
        json!({
            "at": NOW - 1800.0,
            "groups": [{"name": "Gemini Models", "buckets": []}]
        })
        .to_string(),
    )
    .unwrap();
    assert!(read(&keep, &logs, NOW).is_empty());
}

#[test]
fn faults_are_ordered_capped_at_34_chars_and_format_needs_you_lines() {
    let (_dir, keep, logs) = setup_dirs();
    let mut lines = Vec::new();
    for i in 0..5 {
        lines.push(format!(
            "{} ERROR csr_engine::daemon: catastrophic failure with an extraordinarily verbose unexpected subsystem error=something_extremely_long_that_exceeds_thirty_four_characters",
            iso(NOW - 600.0 + i as f64 * 60.0)
        ));
    }
    fs::write(logs.join("daemon.err.log"), lines.join("\n")).unwrap();
    fs::write(
        keep.join("claude-usage.json"),
        json!({"at": NOW - 60.0, "scoped": []}).to_string(),
    )
    .unwrap();
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"at": NOW - 15.0 * 3600.0, "kind": "codex:weekly", "used": 48.0, "resets": NOW + 86400.0})
            .to_string(),
    )
    .unwrap();
    fs::write(
        keep.join("agy-usage.json"),
        json!({"at": NOW - 3.0 * 3600.0, "groups": [{"name": "Gemini Models"}]}).to_string(),
    )
    .unwrap();

    let faults = read(&keep, &logs, NOW);
    assert_eq!(faults.len(), 4);
    assert_eq!(
        faults.iter().map(|f| f.kind).collect::<Vec<_>>(),
        vec![
            FaultKind::DaemonLog,
            FaultKind::ClaudeFeed,
            FaultKind::CodexFeed,
            FaultKind::AgyFeed,
        ]
    );
    for f in &faults {
        assert!(!f.words.is_empty());
        assert!(f.words.chars().count() <= WORDS_MAX);
        assert!(!f.action.is_empty());
        for banned in ["~", "est.", "lasts", "\u{2264}", "ends in"] {
            assert!(!f.words.contains(banned));
        }
    }
    assert!(faults[0]
        .needs_you_line()
        .contains("Run: csr-engine status --deep"));
    assert!(faults[1].needs_you_line().ends_with("Reopen the pane."));
}

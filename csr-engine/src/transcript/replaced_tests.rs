//! `replaced_turns`: the turn range a compact's summary replaced.

use super::*;
use std::io::Write;

fn user(n: usize) -> String {
    format!(
        r#"{{"type":"user","timestamp":"2026-11-01T10:00:{n:02}Z","uuid":"u{n}","message":{{"role":"user","content":"question number {n}"}}}}"#
    )
}

fn assistant(n: usize) -> String {
    format!(
        r#"{{"type":"assistant","timestamp":"2026-11-01T10:00:{n:02}Z","uuid":"a{n}","message":{{"role":"assistant","content":[{{"type":"text","text":"answer number {n}"}}]}}}}"#
    )
}

fn boundary(n: usize) -> String {
    format!(
        r#"{{"type":"system","subtype":"compact_boundary","timestamp":"2026-11-01T10:00:{n:02}Z","uuid":"b{n}","content":"Conversation compacted"}}"#
    )
}

/// The user row Claude Code writes after a compact boundary.
fn summary(n: usize) -> String {
    format!(
        r#"{{"type":"user","timestamp":"2026-11-01T10:00:{n:02}Z","uuid":"s{n}","isCompactSummary":true,"message":{{"role":"user","content":"This session is being continued from a previous conversation. Summary number {n}."}}}}"#
    )
}

/// A harness attachment row. It is metadata and takes no turn number.
fn attachment() -> String {
    r#"{"type":"attachment","timestamp":"2026-11-01T10:00:00Z","attachment":{"type":"hook_success","hookName":"SessionStart"}}"#
        .to_string()
}

fn noise() -> String {
    r#"{"type":"queue-operation","operation":"dequeue","timestamp":"2026-11-01T10:00:00Z"}"#
        .to_string()
}

fn write(dir: &Path, name: &str, lines: &[String]) -> std::path::PathBuf {
    let path = dir.join(name);
    let mut f = std::fs::File::create(&path).unwrap();
    for line in lines {
        writeln!(f, "{line}").unwrap();
    }
    path
}

/// A prompt typed in Remote Control (origin `bridge`).
fn remote_prompt(n: usize) -> String {
    format!(
        r#"{{"type":"user","timestamp":"2026-11-01T10:00:{n:02}Z","uuid":"r{n}","origin":{{"kind":"bridge"}},"message":{{"role":"user","content":"phone prompt number {n}"}}}}"#
    )
}

/// Fixture sets that cover boundaries, harness rows and queued duplicates.
fn scan_fixtures() -> Vec<Vec<String>> {
    let queued_op = r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2026-11-01T10:00:09Z","content":"look at the second file"}"#;
    let queued_att = r#"{"type":"attachment","timestamp":"2026-11-01T10:00:09Z","attachment":{"type":"queued_command","prompt":"look at the second file","humanTurn":true}}"#;
    let delta = r#"{"type":"file-history-delta","trackingPath":"/made/up/file.rs","timestamp":"2026-11-01T10:00:10Z"}"#;
    vec![
        vec![],
        vec![user(1), noise(), assistant(2), user(3)],
        vec![user(1), assistant(2), boundary(3), user(4), assistant(5)],
        vec![user(1), assistant(2), boundary(3), summary(4), user(5)],
        vec![
            user(1),
            assistant(2),
            boundary(3),
            summary(4),
            remote_prompt(5),
        ],
        vec![
            user(1),
            assistant(2),
            user(3),
            boundary(4),
            attachment(),
            summary(5),
        ],
        vec![boundary(1), boundary(2), boundary(3)],
        vec![
            user(1),
            queued_op.to_string(),
            queued_att.to_string(),
            delta.to_string(),
            assistant(2),
            boundary(3),
            summary(4),
            "{not json".to_string(),
            r#"{"type":"mystery"}"#.to_string(),
        ],
    ]
}

#[test]
fn the_range_scan_numbers_equal_a_full_parse() {
    let dir = tempfile::tempdir().unwrap();
    for (i, lines) in scan_fixtures().iter().enumerate() {
        let path = write(dir.path(), &format!("scan{i}.jsonl"), lines);
        let parsed = parse_transcript(&path).unwrap();
        let scan = scan_range(&path).expect("scan");
        assert_eq!(scan, RangeScan::of_entries(&parsed.entries), "fixture {i}");
        // Numbers read straight off the parsed entries, not through the scan.
        let boundaries: Vec<usize> = parsed
            .entries
            .iter()
            .filter(|e| e.is_compact_boundary())
            .map(|e| e.turn)
            .collect();
        assert_eq!(scan.entries, parsed.entries.len(), "fixture {i}");
        assert_eq!(
            scan.last_boundary,
            boundaries.last().copied(),
            "fixture {i}"
        );
        let before_last = boundaries.len().checked_sub(2).map(|n| boundaries[n]);
        assert_eq!(scan.previous_boundary, before_last, "fixture {i}");
        let after = scan.last_boundary.unwrap_or(usize::MAX);
        let live = parsed
            .entries
            .iter()
            .any(|e| e.turn > after && (e.role == Role::Assistant || is_human_prompt(e)));
        assert_eq!(scan.live_after_last_boundary, live, "fixture {i}");

        // The mirror copy scans to the same numbers.
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mirror = dir.path().join(format!("scan{i}.jsonl.zst"));
        std::fs::write(
            &mirror,
            zstd::stream::encode_all(body.as_bytes(), 3).unwrap(),
        )
        .unwrap();
        assert_eq!(scan_range(&mirror), Some(scan), "fixture {i} mirror");
    }
}

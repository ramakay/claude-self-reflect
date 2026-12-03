use super::*;
use serde_json::json;
use std::fs;

fn write_transcript(keep: &Path, session: &str, lines: &[serde_json::Value]) {
    let home = keep.parent().unwrap().parent().unwrap();
    let proj = home.join(".claude/projects/fixture");
    fs::create_dir_all(&proj).unwrap();
    let body = lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(proj.join(format!("{session}.jsonl")), body).unwrap();
}

#[test]
fn length_returns_vendor_defaults() {
    let policy = Policy::default();

    let claude_1h = length(&policy, Provider::Claude, CacheClass::OneHour);
    assert_eq!(claude_1h.secs, 3_600.0);
    assert_eq!(claude_1h.source, "transcript: 1h cache");

    let claude_5m = length(&policy, Provider::Claude, CacheClass::FiveMin);
    assert_eq!(claude_5m.secs, 300.0);
    assert_eq!(claude_5m.source, "transcript: 5m cache");

    let claude_unk = length(&policy, Provider::Claude, CacheClass::Unknown);
    assert_eq!(claude_unk.secs, 300.0);
    assert_eq!(claude_unk.source, "default: claude 5m cache");

    let codex = length(&policy, Provider::Codex, CacheClass::Unknown);
    assert_eq!(codex.secs, 900.0);
    assert_eq!(codex.source, "default: no published TTL");

    let agy = length(&policy, Provider::Agy, CacheClass::Unknown);
    assert_eq!(agy.secs, 900.0);
    assert_eq!(agy.source, "default: no published TTL");
}

#[test]
fn length_respects_policy_overrides() {
    let mut policy = Policy::default();
    policy.lease.claude_1h = 7_200;
    policy.lease.claude_5m = 600;
    policy.lease.codex = 1_800;
    policy.lease.agy = 1_200;

    let claude_1h = length(&policy, Provider::Claude, CacheClass::OneHour);
    assert_eq!(claude_1h.secs, 7_200.0);
    assert!(claude_1h.source.contains("policy override"));

    let claude_5m = length(&policy, Provider::Claude, CacheClass::FiveMin);
    assert_eq!(claude_5m.secs, 600.0);
    assert!(claude_5m.source.contains("policy override"));

    let claude_unk = length(&policy, Provider::Claude, CacheClass::Unknown);
    assert_eq!(claude_unk.secs, 600.0);
    assert!(claude_unk.source.contains("policy override"));

    let codex = length(&policy, Provider::Codex, CacheClass::Unknown);
    assert_eq!(codex.secs, 1_800.0);
    assert!(codex.source.contains("policy override"));

    let agy = length(&policy, Provider::Agy, CacheClass::Unknown);
    assert_eq!(agy.secs, 1_200.0);
    assert!(agy.source.contains("policy override"));
}

#[test]
fn claude_cache_class_reads_1h_and_5m_splits() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("data/keep");
    fs::create_dir_all(&keep).unwrap();

    write_transcript(
        &keep,
        "sess-1h",
        &[json!({
            "type": "assistant",
            "isSidechain": false,
            "effort": "high",
            "message": {
                "model": "claude-opus-5-5",
                "usage": {
                    "cache_creation": {
                        "ephemeral_1h_input_tokens": 533,
                        "ephemeral_5m_input_tokens": 0
                    }
                }
            }
        })],
    );
    assert_eq!(claude_cache_class(&keep, "sess-1h"), CacheClass::OneHour);

    write_transcript(
        &keep,
        "sess-5m",
        &[json!({
            "type": "assistant",
            "isSidechain": false,
            "message": {
                "model": "claude-opus-5-5",
                "usage": {
                    "cache_creation": {
                        "ephemeral_1h_input_tokens": 0,
                        "ephemeral_5m_input_tokens": 4000
                    }
                }
            }
        })],
    );
    assert_eq!(claude_cache_class(&keep, "sess-5m"), CacheClass::FiveMin);
}

#[test]
fn claude_cache_class_falls_back_past_cache_read_only_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("data/keep");
    fs::create_dir_all(&keep).unwrap();

    write_transcript(
        &keep,
        "sess-read-only",
        &[
            json!({
                "type": "assistant",
                "isSidechain": false,
                "message": {
                    "model": "claude-opus-5-5",
                    "usage": {
                        "cache_creation": {
                            "ephemeral_1h_input_tokens": 1200,
                            "ephemeral_5m_input_tokens": 0
                        }
                    }
                }
            }),
            json!({
                "type": "assistant",
                "isSidechain": false,
                "effort": "high",
                "message": {
                    "model": "claude-opus-5-5",
                    "usage": {
                        "cache_read_input_tokens": 50000,
                        "cache_creation": {
                            "ephemeral_1h_input_tokens": 0,
                            "ephemeral_5m_input_tokens": 0
                        }
                    }
                }
            }),
        ],
    );
    assert_eq!(
        claude_cache_class(&keep, "sess-read-only"),
        CacheClass::OneHour
    );
    assert_eq!(
        length(&Policy::default(), Provider::Claude, CacheClass::OneHour).secs,
        3_600.0
    );
}

#[test]
fn claude_cache_class_skips_sidechain_and_synthetic_and_defaults_to_300() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("data/keep");
    fs::create_dir_all(&keep).unwrap();

    write_transcript(
        &keep,
        "sess-skip",
        &[
            json!({
                "type": "assistant",
                "isSidechain": true,
                "message": {
                    "model": "claude-opus-5-5",
                    "usage": { "cache_creation": { "ephemeral_1h_input_tokens": 900 } }
                }
            }),
            json!({
                "type": "assistant",
                "isSidechain": false,
                "message": {
                    "model": "<synthetic>",
                    "usage": { "cache_creation": { "ephemeral_1h_input_tokens": 900 } }
                }
            }),
            json!({
                "type": "assistant",
                "isSidechain": false,
                "message": {
                    "model": "claude-opus-5-5",
                    "usage": { "input_tokens": 100 }
                }
            }),
        ],
    );

    let class = claude_cache_class(&keep, "sess-skip");
    assert_eq!(class, CacheClass::Unknown);
    assert_eq!(
        length(&Policy::default(), Provider::Claude, class).secs,
        300.0
    );
    assert_eq!(claude_cache_class(&keep, "missing"), CacheClass::Unknown);
    assert_eq!(claude_cache_class(&keep, "../evil"), CacheClass::Unknown);
}

use super::*;

/// The 2026-11-17 footprint case: the database is fine, the daemon started three times in 91
/// seconds, the Codex restamp gave up, and one transcript was never imported.
fn footprint_status() -> serde_json::Value {
    serde_json::json!({
        "healthy": true,
        "daemon": {"up": true, "history": {"starts_last_10m": 3, "starts_last_24h": 4}},
        "aux": {"coverage": {"gap": 388}, "unimported_transcripts": 1},
        "codex_backfill": {"restamp": {"done": false, "attempts": 10, "attempts_exhausted": true}},
    })
}

#[test]
fn restarts_restamp_and_unimported_transcripts_reach_degraded() {
    let signals = status_signals(&footprint_status());
    assert_eq!(
        signals,
        vec![
            Degraded::DaemonRestarts {
                last_10m: 3,
                last_24h: 4
            },
            Degraded::UnimportedTranscripts(1),
            Degraded::RestampExhausted { attempts: 10 },
        ]
    );
    let mut report = footprint_status();
    add_degraded(&mut report, &signals);
    assert_eq!(report["state"], "degraded");
    assert_eq!(report["healthy"], true);
    assert_eq!(report["degraded"].as_array().unwrap().len(), 3);
    assert!(report["degraded"][0]
        .as_str()
        .unwrap()
        .starts_with("daemon_restarts: 3 daemon starts in the last 10 minutes"));
}

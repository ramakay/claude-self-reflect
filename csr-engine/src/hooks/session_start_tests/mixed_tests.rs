use super::*;

#[test]
#[ignore = "65 MB transcript latency measurement; run explicitly in release mode"]
fn compact_cached_anchor_cost_on_65mb_transcript() {
    use std::hint::black_box;
    use std::io::Write;
    use std::time::Instant;

    let _guard = crate::daemon::dream_cadence::env_test_guard();
    std::env::remove_var("CSR_NO_RECAP");
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let padding = serde_json::json!({"type": "progress", "data": "x".repeat(65_000)}).to_string();
    for task in COMPACT_TASKS {
        writeln!(
            file,
            "{}",
            serde_json::json!({"type": "user", "message": {"content": task}})
        )
        .unwrap();
        for _ in 0..334 {
            writeln!(file, "{padding}").unwrap();
        }
        writeln!(file, "{}", serde_json::json!({"type": "assistant", "message": {"content": "Done.", "stop_reason": "end_turn"}})).unwrap();
    }
    let bytes = file.as_file().metadata().unwrap().len();
    assert!(bytes >= 65_000_000);
    let raw = std::fs::read_to_string(file.path()).unwrap();
    let start = Instant::now();
    let ep = crate::hooks::stop::extract_episode(&raw.lines().collect::<Vec<_>>(), "s", "p");
    let extraction = start.elapsed();
    let json = serde_json::to_string(&ep).unwrap();
    let ep: Episode = serde_json::from_str(&json).unwrap();
    // Removing the transcript proves SessionStart's recap never reopens it.
    file.close().unwrap();
    let storage = crate::storage::Storage::open_memory().unwrap();
    let mut timings = [Vec::new(), Vec::new()];
    for _ in 0..100 {
        for (index, source) in ["startup", "compact"].into_iter().enumerate() {
            let start = Instant::now();
            black_box(format_session_start_tier0_for_session(
                &storage,
                &ep.project,
                &ep,
                &[],
                "1m ago",
                Some("s"),
                Some(source),
            ));
            timings[index].push(start.elapsed().as_nanos());
        }
    }
    for times in &mut timings {
        times.sort_unstable();
    }
    eprintln!("transcript_bytes={bytes} stop_extract_ms={:.3} episode_bytes={} startup_p50_us={:.3} compact_p50_us={:.3} compact_p95_us={:.3}",
        extraction.as_secs_f64() * 1000.0, json.len(), timings[0][50] as f64 / 1000.0,
        timings[1][50] as f64 / 1000.0, timings[1][95] as f64 / 1000.0);
    let start = Instant::now();
    for _ in 0..10_000 {
        black_box(recap_episode(black_box(&ep), Some("compact"), Some("s")));
    }
    eprintln!(
        "compact_selection_mean_us={:.3}",
        start.elapsed().as_secs_f64() * 100.0
    );
    assert_eq!(
        recap_episode(&ep, Some("compact"), Some("s"))
            .anchor_request
            .as_deref(),
        Some(COMPACT_TASKS[2])
    );
}

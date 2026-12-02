use super::super::store::{default_path, BridgeStore};
use super::*;

fn sample_row(room: &str, term: u64, session: &str, provider: Provider, at: f64) -> LeadTermRow {
    LeadTermRow {
        room: room.to_string(),
        term,
        session: session.to_string(),
        provider,
        model: Some("claude-opus-5-5".to_string()),
        effort: Some("high".to_string()),
        mode: Mode::Interactive,
        seat_lane: None,
        how: "election".to_string(),
        reason: "weekly quota 80.0% to 40.0%".to_string(),
        scores: Some("[]".to_string()),
        at,
        gap_secs: None,
        handoff_tokens: None,
        handoff_cache_read_tokens: None,
        runs_finished: 0,
        accept_secs: Vec::new(),
    }
}

#[test]
fn terms_rise_by_one_per_room() {
    let dir = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&default_path(&dir.path().join("keep"))).unwrap();

    assert_eq!(next_term(&store, "room-a").unwrap(), 1);
    assert_eq!(latest(&store, "room-a").unwrap(), None);

    let mut r1 = sample_row("room-a", 0, "s1", Provider::Claude, 1_000.0);
    let t1 = store.append_lead_term(&mut r1).unwrap();
    assert_eq!(t1, 1);
    assert_eq!(next_term(&store, "room-a").unwrap(), 2);

    let mut r2 = sample_row("room-a", 0, "s2", Provider::Codex, 2_000.0);
    r2.how = "seat".to_string();
    r2.mode = Mode::Headless;
    r2.seat_lane = Some("neon-lead".to_string());
    let t2 = store.append_lead_term(&mut r2).unwrap();
    assert_eq!(t2, 2);
    assert_eq!(next_term(&store, "room-a").unwrap(), 3);

    let got_latest = latest(&store, "room-a").unwrap().unwrap();
    assert_eq!(got_latest.term, 2);
    assert_eq!(got_latest.session, "s2");
    assert_eq!(got_latest.seat_lane.as_deref(), Some("neon-lead"));

    let all = list(&store, "room-a").unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].term, 1);
    assert_eq!(all[1].term, 2);
}

#[test]
fn two_rooms_are_separate() {
    let dir = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&default_path(&dir.path().join("keep"))).unwrap();

    let mut a1 = sample_row("room-a", 0, "sa1", Provider::Claude, 100.0);
    let mut a2 = sample_row("room-a", 0, "sa2", Provider::Codex, 200.0);
    let mut b1 = sample_row("room-b", 0, "sb1", Provider::Agy, 150.0);

    assert_eq!(store.append_lead_term(&mut a1).unwrap(), 1);
    assert_eq!(store.append_lead_term(&mut a2).unwrap(), 2);
    assert_eq!(store.append_lead_term(&mut b1).unwrap(), 1);

    assert_eq!(next_term(&store, "room-a").unwrap(), 3);
    assert_eq!(next_term(&store, "room-b").unwrap(), 2);
    assert_eq!(list(&store, "room-a").unwrap().len(), 2);
    assert_eq!(list(&store, "room-b").unwrap().len(), 1);
    assert_eq!(latest(&store, "room-b").unwrap().unwrap().session, "sb1");
}

#[test]
fn table_created_on_old_database_and_readonly_handles_missing_table() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = default_path(&dir.path().join("keep"));
    let store = BridgeStore::open(&db_path).unwrap();

    // Simulate an older database before bridge_lead_terms existed.
    store
        .with_conn(|c| Ok(c.execute_batch("DROP TABLE IF EXISTS bridge_lead_terms")?))
        .unwrap();

    // Read-only reader answers empty without creating the table.
    assert!(read_terms(&db_path, "room-old").unwrap().is_empty());
    assert_eq!(next_term(&store, "room-old").unwrap(), 1);
    assert_eq!(latest(&store, "room-old").unwrap(), None);
    let table_count: i64 = store
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'bridge_lead_terms'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(table_count, 0);

    // Writing creates the table cleanly on the old database and persists the row.
    let row = sample_row("room-old", 1, "s-old", Provider::Claude, 500.0);
    log(&store, &row).unwrap();
    let rows = read_terms(&db_path, "room-old").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].term, 1);
    assert_eq!(rows[0].session, "s-old");
}

#[test]
fn duplicate_room_term_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&default_path(&dir.path().join("keep"))).unwrap();

    let row = sample_row("room-dup", 1, "s1", Provider::Claude, 100.0);
    log(&store, &row).unwrap();
    assert!(log(&store, &row).is_err());
}

#[test]
fn stats_minutes_with_no_lead_able_to_act() {
    let mut r1 = sample_row("room-s", 1, "s1", Provider::Claude, 1_000.0);
    r1.gap_secs = Some(90.0);
    let mut r2 = sample_row("room-s", 2, "s2", Provider::Codex, 2_000.0);
    r2.gap_secs = Some(150.0);
    let mut r3 = sample_row("room-s", 3, "s3", Provider::Agy, 3_000.0);
    r3.gap_secs = None;

    let stats = compute_stats("room-s", &[r1, r2, r3], 900.0, None);
    assert!((stats.no_lead_minutes - 4.0).abs() < 1e-9);
}

#[test]
fn stats_lead_changes_per_day() {
    let r1 = sample_row("room-c", 1, "s1", Provider::Claude, 0.0);
    let r2 = sample_row("room-c", 2, "s2", Provider::Codex, 21_600.0); // +6h
    let r3 = sample_row("room-c", 3, "s3", Provider::Agy, 43_200.0); // +12h

    // 2 changes over 0.5 days = 4.0 changes/day.
    let auto_span = compute_stats("room-c", &[r1.clone(), r2.clone(), r3.clone()], 900.0, None);
    assert!((auto_span.lead_changes_per_day - 4.0).abs() < 1e-9);

    // Explicit 2-day window: 2 changes (term > 1) / 2 days = 1.0/day.
    let fixed_win = compute_stats("room-c", &[r1.clone(), r2, r3], 900.0, Some(172_800.0));
    assert!((fixed_win.lead_changes_per_day - 1.0).abs() < 1e-9);

    // Empty and single-term rooms produce 0.0.
    assert!((compute_stats("room-c", &[], 900.0, None).lead_changes_per_day - 0.0).abs() < 1e-9);
    assert!((compute_stats("room-c", &[r1], 900.0, None).lead_changes_per_day - 0.0).abs() < 1e-9);
}

#[test]
fn stats_changes_reversed_inside_min_term() {
    // A -> B at t=1000 -> A at t=1600 (elapsed 600s < 900s => reversed = 1)
    let r1 = sample_row("room-r", 1, "sess-a", Provider::Claude, 0.0);
    let r2 = sample_row("room-r", 2, "sess-b", Provider::Codex, 1_000.0);
    let r3 = sample_row("room-r", 3, "sess-a", Provider::Claude, 1_600.0);
    // A -> C at t=2000 -> A at t=2900 (elapsed 900s == min_term_secs => NOT reversed)
    let r4 = sample_row("room-r", 4, "sess-c", Provider::Agy, 2_000.0);
    let r5 = sample_row("room-r", 5, "sess-a", Provider::Claude, 2_900.0);
    // A -> seat lane -> different session on same seat lane? Reversal by seat_lane inside 900s:
    let mut r6 = sample_row("room-r", 6, "seat-1", Provider::Agy, 4_000.0);
    r6.seat_lane = Some("neon-lead".to_string());
    let r7 = sample_row("room-r", 7, "sess-d", Provider::Codex, 4_100.0);
    let mut r8 = sample_row("room-r", 8, "seat-2", Provider::Agy, 4_500.0);
    r8.seat_lane = Some("neon-lead".to_string());

    let stats = compute_stats("room-r", &[r1, r2, r3, r4, r5, r6, r7, r8], 900.0, None);
    assert_eq!(stats.reversed_in_min_term, 2);
}

#[test]
fn stats_handoff_cost_tokens_and_cache_read_share() {
    let dir = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&default_path(&dir.path().join("keep"))).unwrap();

    let mut r1 = sample_row("room-h", 1, "s1", Provider::Claude, 100.0);
    let mut r2 = sample_row("room-h", 2, "s2", Provider::Agy, 200.0);
    let mut r3 = sample_row("room-h", 3, "s3", Provider::Codex, 300.0);

    store.append_lead_term(&mut r1).unwrap();
    store.append_lead_term(&mut r2).unwrap();
    store.append_lead_term(&mut r3).unwrap();

    // No handoff samples yet -> None (unknown, not zero).
    let empty_stats = room_stats(&store, "room-h", 900.0, None).unwrap();
    assert_eq!(empty_stats.handoff_samples, 0);
    assert_eq!(empty_stats.avg_handoff_tokens, None);
    assert_eq!(empty_stats.handoff_cache_read_share, None);

    // Record handoff tokens for terms 2 and 3.
    assert!(store
        .record_lead_handoff("room-h", 2, 10_000, 8_000)
        .unwrap());
    assert!(store
        .record_lead_handoff("room-h", 3, 20_000, 10_000)
        .unwrap());
    assert!(!store.record_lead_handoff("room-h", 99, 1_000, 500).unwrap());

    let stats = room_stats(&store, "room-h", 900.0, None).unwrap();
    assert_eq!(stats.handoff_samples, 2);
    assert!((stats.avg_handoff_tokens.unwrap() - 15_000.0).abs() < 1e-9);
    // Weighted share: (8000 + 10000) / (10000 + 20000) = 18000 / 30000 = 0.60
    assert!((stats.handoff_cache_read_share.unwrap() - 0.6).abs() < 1e-9);
    assert_eq!(stats.per_term[0].handoff_cache_read_share, None);
    assert!((stats.per_term[1].handoff_cache_read_share.unwrap() - 0.8).abs() < 1e-9);
    assert!((stats.per_term[2].handoff_cache_read_share.unwrap() - 0.5).abs() < 1e-9);
}

#[test]
fn stats_runs_finished_and_median_time_to_accept_per_term() {
    let dir = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&default_path(&dir.path().join("keep"))).unwrap();

    let mut r1 = sample_row("room-m", 1, "s1", Provider::Claude, 100.0);
    let mut r2 = sample_row("room-m", 2, "s2", Provider::Codex, 200.0);
    let mut r3 = sample_row("room-m", 3, "s3", Provider::Agy, 300.0);
    store.append_lead_term(&mut r1).unwrap();
    store.append_lead_term(&mut r2).unwrap();
    store.append_lead_term(&mut r3).unwrap();

    // Term 1: odd number of accept times [30, 10, 20] -> median 20.0
    assert!(store
        .record_lead_run_outcome("room-m", 1, Some(30.0))
        .unwrap());
    assert!(store
        .record_lead_run_outcome("room-m", 1, Some(10.0))
        .unwrap());
    assert!(store
        .record_lead_run_outcome("room-m", 1, Some(20.0))
        .unwrap());
    // Term 2: even number [40, 10, 20, 30] -> median 25.0
    assert!(store
        .record_lead_run_outcome("room-m", 2, Some(40.0))
        .unwrap());
    assert!(store
        .record_lead_run_outcome("room-m", 2, Some(10.0))
        .unwrap());
    assert!(store
        .record_lead_run_outcome("room-m", 2, Some(20.0))
        .unwrap());
    assert!(store
        .record_lead_run_outcome("room-m", 2, Some(30.0))
        .unwrap());
    // Term 3: run finished with no accept time recorded -> median None
    assert!(store.record_lead_run_outcome("room-m", 3, None).unwrap());
    assert!(!store
        .record_lead_run_outcome("room-m", 99, Some(5.0))
        .unwrap());

    let stats = room_stats(&store, "room-m", 900.0, None).unwrap();
    assert_eq!(stats.total_runs_finished, 8);
    // All 7 accepts: [10, 10, 20, 20, 30, 30, 40] -> median 20.0
    assert!((stats.overall_median_accept_secs.unwrap() - 20.0).abs() < 1e-9);
    assert_eq!(stats.per_term[0].runs_finished, 3);
    assert!((stats.per_term[0].median_accept_secs.unwrap() - 20.0).abs() < 1e-9);
    assert_eq!(stats.per_term[1].runs_finished, 4);
    assert!((stats.per_term[1].median_accept_secs.unwrap() - 25.0).abs() < 1e-9);
    assert_eq!(stats.per_term[2].runs_finished, 1);
    assert_eq!(stats.per_term[2].median_accept_secs, None);
}

#[test]
fn format_stats_renders_all_metrics_and_unknowns() {
    let empty = compute_stats("room-fmt", &[], 900.0, None);
    let empty_text = format_stats(&empty);
    assert!(empty_text.contains("minutes with no lead able to act: 0.0 min"));
    assert!(empty_text.contains("lead changes per day: 0.00/day"));
    assert!(empty_text.contains("changes reversed inside minimum term: 0"));
    assert!(empty_text.contains("hand-off cost: unknown"));
    assert!(empty_text.contains("runs finished: 0 (median accept: n/a)"));

    let mut r1 = sample_row("room-fmt", 1, "s1", Provider::Claude, 0.0);
    r1.gap_secs = Some(120.0);
    r1.handoff_tokens = Some(5_000);
    r1.handoff_cache_read_tokens = Some(4_000);
    r1.runs_finished = 2;
    r1.accept_secs = vec![12.0, 18.0];

    let full = compute_stats("room-fmt", &[r1], 900.0, None);
    let full_text = format_stats(&full);
    assert!(full_text.contains("2.0 min"));
    assert!(full_text.contains("5000 tokens avg"));
    assert!(full_text.contains("80.0% cache-read share"));
    assert!(full_text.contains("runs finished: 2 (median accept: 15.0s)"));
    assert!(full_text.contains("term  1"));
}

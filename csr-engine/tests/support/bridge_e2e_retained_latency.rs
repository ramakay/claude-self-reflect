use super::*;

const RETAINED_SEED_COUNT: usize = 1_000;
const RETAINED_MIN_AGE_DAYS: u64 = 2;
const RETAINED_MAX_AGE_DAYS: u64 = 30;
const SECS_PER_DAY: f64 = 86_400.0;

#[test]
fn thousand_event_latency_with_retained_history_decisions() {
    let fixture = LatencyFixture::new();
    let seed_count = RETAINED_SEED_COUNT;
    let min_age_days = RETAINED_MIN_AGE_DAYS;
    let max_age_days = RETAINED_MAX_AGE_DAYS;
    let min_age_secs = min_age_days as f64 * SECS_PER_DAY;
    let max_age_secs = max_age_days as f64 * SECS_PER_DAY;
    let span_secs = max_age_secs - min_age_secs;
    let denom = (seed_count - 1) as f64;

    // Seed old synthetic same-room decisions via BRX2's public publish path
    // before enrolling live peers and measuring 1,000 fresh events.
    for i in 0..seed_count {
        let age_secs = max_age_secs - (span_secs * (i as f64 / denom));
        let observed_at = fixture.now - age_secs;
        let out = fixture
            .store
            .publish(
                publish_req(
                    &fixture.room,
                    "seed-history",
                    Provider::Codex,
                    ItemKind::Decision,
                    &format!("retained synthetic decision #{i}"),
                    None,
                    None,
                    &format!("retained-seed-{i}"),
                    observed_at,
                ),
                None,
            )
            .unwrap();
        assert!(out.created, "retained seed #{i} must be inserted");
        assert!(
            out.item.expires_at.is_none(),
            "BRX2 decisions must keep unbounded retention"
        );
    }

    fixture.enroll_default_peers();

    let (sessions, retained_items, pending) = fixture.store.summary_stats(fixture.now).unwrap();
    assert_eq!(sessions, 3);
    assert_eq!(retained_items, seed_count);
    assert_eq!(pending, 0);

    let max_seed_observed_at = fixture.now - min_age_secs;
    let seeded_snap =
        bridge_view::load_snapshot(&fixture.keep, &fixture.repo, "claude-lat", fixture.now);
    assert_eq!(seeded_snap.rows.len(), 40);
    let max_seen = seeded_snap
        .rows
        .iter()
        .map(|r| r.observed_at)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(max_seen <= max_seed_observed_at + 1e-6);

    let stats = measure_thousand_event_latency(&fixture);
    let (_, total_items, _) = fixture.store.summary_stats(fixture.now + 30.0).unwrap();
    assert_eq!(total_items, seed_count + 2_000);

    let LatencyStats {
        s2p_p50,
        s2p_p95,
        s2p_p99,
        miss_p50,
        miss_p99,
        hit_p50,
        hit_p99,
    } = stats;
    eprintln!(
        "E2E_GATE_2_RETAINED: seed_count={seed_count} seed_age_days={min_age_days}..={max_age_days} samples=(pane=1000,miss=1000,hit=1000) s2p_p50={s2p_p50}us s2p_p95={s2p_p95}us s2p_p99={s2p_p99}us | hook_miss_p50={miss_p50}us hook_miss_p99={miss_p99}us | hook_hit_p50={hit_p50}us hook_hit_p99={hit_p99}us"
    );

    assert_latency_bars(&stats);
}

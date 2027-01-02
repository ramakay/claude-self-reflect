use super::*;

// ---- Codex adversarial-review findings (journal v2) -------------------

/// Finding 1: TOUCH NEXT sources in priority order (blockers > open
/// todos > next_steps > superseded receipts) and the 3-line cap. One
/// session carries all four candidate sources (blocker, one open todo,
/// next_steps, a superseded symbol) — the cap must render exactly the
/// top three and drop the fourth. A second session carries five open
/// todos and nothing else, proving the cap also holds within a single
/// tier and preserves the episode's own todo order. A third session
/// carries ONLY a superseded symbol, proving tier 4 fires when nothing
/// higher-priority exists.
#[test]
fn touch_next_strip_sources_and_priority() {
    let storage = Storage::open_memory().unwrap();
    seed_episode_with_extra(
        &storage,
        "touch-priority",
        "2026-05-01T09:00:00Z",
        "wire the retry path",
        "partial",
        serde_json::json!({
            "todos": [{"content": "wire the retry queue", "status": "pending"}],
            "next_steps": "polish the release notes",
            "blockers": "clear the migration lock first",
        }),
    );
    seed_attribution(
        &storage,
        "touch-priority",
        "/repo/src/retry.rs",
        "old_helper",
        "2026-05-01T09:00:00Z",
    );
    let witness_id = seed_witness(
        &storage,
        "proj",
        "/repo/src/retry.rs",
        "old_helper",
        "aoid-tn1",
    );
    seed_verdict_event(
        &storage,
        witness_id,
        "superseded_by",
        Some("1234567890abcdef"),
        "2026-05-01 10:00:00",
    );

    seed_episode_with_extra(
        &storage,
        "touch-cap",
        "2026-05-02T09:00:00Z",
        "clear the backlog",
        "done",
        serde_json::json!({
            "todos": [
                {"content": "task one", "status": "pending"},
                {"content": "task two", "status": "pending"},
                {"content": "task three", "status": "pending"},
                {"content": "task four", "status": "pending"},
                {"content": "task five", "status": "pending"},
            ],
        }),
    );

    seed_episode(
        &storage,
        "touch-superseded-only",
        "2026-05-03T09:00:00Z",
        "touch the legacy helper",
        "done",
        &[],
        &[],
    );
    seed_attribution(
        &storage,
        "touch-superseded-only",
        "/repo/src/legacy.rs",
        "legacy_fn",
        "2026-05-03T09:00:00Z",
    );
    let witness_id2 = seed_witness(
        &storage,
        "proj",
        "/repo/src/legacy.rs",
        "legacy_fn",
        "aoid-tn2",
    );
    seed_verdict_event(
        &storage,
        witness_id2,
        "superseded_by",
        Some("abcdef9876543210"),
        "2026-05-03 10:00:00",
    );

    let html = render(
        &storage,
        crate::storage::recap_feeds::ConsumptionMode::AnnotateOnly,
    );
    let (_, detail_html) = split_panes(&html);

    let pane_for = |session_id: &str| {
        let short = short_oid(session_id);
        let start = detail_html
            .find(&format!(r#"data-session="{short}""#))
            .unwrap();
        let end = start + detail_html[start..].find("</article>").unwrap();
        detail_html[start..end].to_string()
    };
    let strip_of = |pane: &str| -> String {
        let start = pane
            .find(r#"class="touch-next-list""#)
            .expect("touch-next strip must render when evidence exists");
        let end = start + pane[start..].find("</ul>").unwrap();
        pane[start..end].to_string()
    };

    let priority_pane = pane_for("touch-priority");
    let priority_strip = strip_of(&priority_pane);
    assert_eq!(
        priority_strip.matches("<li>").count(),
        3,
        "the cap must hold at 3 lines even with 4 candidate sources: {priority_strip}"
    );
    let blocker_pos = priority_strip
        .find("blocked: clear the migration lock first")
        .expect("blocker must be the first source");
    let todo_pos = priority_strip
        .find("wire the retry queue")
        .expect("open todo must be the second source");
    let next_pos = priority_strip
        .find("polish the release notes")
        .expect("next_steps must be the third source");
    assert!(
        blocker_pos < todo_pos && todo_pos < next_pos,
        "priority order must be blockers > open todos > next_steps: {priority_strip}"
    );
    assert!(
        !priority_strip.contains("old_helper"),
        "the superseded-receipt source must not render in the TOUCH NEXT strip once the \
             cap is already full (it may still legitimately appear in the SINCE THEN panel \
             below): {priority_strip}"
    );

    let cap_pane = pane_for("touch-cap");
    let cap_strip = strip_of(&cap_pane);
    assert_eq!(
        cap_strip.matches("<li>").count(),
        3,
        "5 open todos and nothing else must still cap at 3: {cap_strip}"
    );
    let t1 = cap_strip.find("task one").unwrap();
    let t2 = cap_strip.find("task two").unwrap();
    let t3 = cap_strip.find("task three").unwrap();
    assert!(
        t1 < t2 && t2 < t3,
        "the surviving 3 lines must preserve the episode's own todo order: {cap_strip}"
    );
    assert!(
        !cap_strip.contains("task four") && !cap_strip.contains("task five"),
        "todos beyond the cap must not render: {cap_strip}"
    );

    let superseded_only_pane = pane_for("touch-superseded-only");
    assert!(
        superseded_only_pane.contains("read ⌗abcdef98 before touching legacy_fn"),
        "with no higher-priority evidence, tier 4 (superseded receipt) fills the strip: \
             {superseded_only_pane}"
    );
}

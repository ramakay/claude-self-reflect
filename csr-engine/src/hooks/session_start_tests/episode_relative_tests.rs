use super::*;

#[test]
fn repeated_stop_chooses_source_revision_before_the_display_limit() {
    let mut earlier = minimal_episode("Investigate the regression", "Old result", None);
    earlier.project = "proj".into();
    earlier.session_id = "codex:root".into();
    earlier.watermark = Some("2026-12-30T10:00:00Z".into());
    let mut later = earlier.clone();
    later.completed = "Revised result".into();
    later.watermark = Some("2026-12-30T10:02:00Z".into());
    let mut distinct = later.clone();
    distinct.anchor_request = Some("Investigate the independent check".into());
    let mut rows = vec![
        (earlier, "2026-12-30T10:05:00Z".into()),
        (later, "2026-12-30T10:03:00Z".into()),
        (distinct, "2026-12-30T10:04:00Z".into()),
    ];
    crate::hooks::episode_selection::newest_revisions(&mut rows);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(ep, _)| ep.completed == "Revised result"));
    assert!(rows.iter().any(|(ep, _)| ep.anchor_request.is_some()));
}

#[test]
fn a_compaction_leads_with_its_own_session_not_a_concurrent_one() {
    let list = lineage_episodes(&["concurrent", "me", "older"]);
    let mut compact = learnt_input(Some("compact"), "me");
    assert_eq!(compact_own_session(&compact).as_deref(), Some("me"));
    let mut promoted = list.clone();
    promote_predecessor(&mut promoted, compact_own_session(&compact).as_deref());
    assert_eq!(session_ids(&promoted), ["me", "concurrent", "older"]);
    // Only a compaction by the main session: not startup, resume, clear or a subagent.
    for source in ["startup", "resume", "clear"] {
        assert_eq!(
            compact_own_session(&learnt_input(Some(source), "me")),
            None,
            "{source}"
        );
    }
    assert_eq!(compact_own_session(&learnt_input(None, "me")), None);
    compact.agent_id = Some("agent-1".into());
    assert_eq!(compact_own_session(&compact), None);
}

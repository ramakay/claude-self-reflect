use super::*;
use crate::bridge::store;
use serde_json::json;
use std::fs;

#[test]
fn s4_review_stale_fable_usage_vs_newer_haiku_transcript_is_ineligible_and_displays_haiku() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("data/keep");
    let usage_dir = keep.join(crate::companion::usage::FOLDER);
    let proj_dir = tmp.path().join(".claude/projects/fixture");
    fs::create_dir_all(&usage_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();

    let t0 = 1_792_000_000.0; // 2026-10-14T17:46:40Z
    let now = t0 + 90.0;
    let sid = "claude-fable-to-haiku";
    let room = "r_test_fable_haiku";
    fs::write(
        usage_dir.join(format!("{sid}.json")),
        json!({ "at": t0, "model": { "id": "claude-fable-5-2" } }).to_string(),
    )
    .unwrap();
    fs::write(
        proj_dir.join(format!("{sid}.jsonl")),
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "isSidechain": false,
                "timestamp": "2026-10-14T17:47:40Z",
                "effort": "high",
                "message": { "model": "claude-haiku-5-5" }
            })
        ),
    )
    .unwrap();

    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let origin = Origin {
        provider: Provider::Claude,
        session: sid.into(),
        worktree: tmp.path().display().to_string(),
    };
    let me = crate::bridge::scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(&db, room, &origin, Some((me.pid, me.started_at_us)), now).unwrap();
    db.note_verified_human(sid, store::Mode::Interactive, true, now)
        .unwrap();

    let mut rec = super::super::new_record(origin.clone(), t0);
    rec.room = room.into();
    rec.info = Some(super::super::LeadInfo {
        origin: origin.clone(),
        harness: "Claude Code".into(),
        model: Some("claude-fable-5-2".into()),
        role: "lead".into(),
        label: "Claude Code (Fable)".into(),
    });
    super::super::save(&keep, room, &rec).unwrap();

    assert_eq!(
        identity::current_claude_model(&keep, sid).as_deref(),
        Some("claude-haiku-5-5")
    );
    let f = facts(&keep, &db, &origin, None);
    assert_eq!(
        f.model.as_deref(),
        Some("claude-haiku-5-5"),
        "election facts must use newer Haiku transcript over stale Fable usage"
    );
    assert_eq!(f.source, "transcript tail");
    let j = judge(&Policy::default(), &f);
    assert!(!j.eligible, "Haiku must be ineligible as a lead-rung model");

    let view = crate::bridge::standing::standing(&keep, &db, room, now)
        .unwrap()
        .expect("lead view");
    assert_eq!(
        view.label, "Claude Code (Haiku)",
        "brief lead view label must reflect newer transcript model Haiku"
    );

    let cands = super::super::candidates::gather(
        &keep,
        &db,
        room,
        None,
        &Policy::default(),
        &super::super::candidates::GatherOpts {
            now,
            automatic: false,
            include_incumbent: true,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .unwrap();
    let cand = cands
        .iter()
        .find(|c| c.origin.as_ref().is_some_and(|o| o.session == sid))
        .expect("claude candidate");
    assert_eq!(cand.label, "Claude Code (Haiku)");
    assert!(
        cand.filters.model.is_err(),
        "candidate model filter must reject Haiku: {:?}",
        cand.filters
    );
}

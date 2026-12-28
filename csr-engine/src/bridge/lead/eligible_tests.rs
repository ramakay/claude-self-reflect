use super::*;
use crate::bridge::store;
use serde_json::json;
use std::fs;

fn judge_raw(policy: &Policy, model: Option<&str>, effort: Option<&str>) -> Judgment {
    judge(
        policy,
        &ModelFacts {
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
            source: "test",
        },
    )
}

#[test]
fn ladder_16_1_table_all_rungs_and_classes() {
    let p = Policy::default();

    // Rung 5: lead class (capability 1.0)
    for (model, effort) in [
        ("claude-fable-5-2", None),
        ("claude-fable-5-2", Some("high")),
        ("gpt-6.2-astra", Some("xhigh")),
        ("gemini-pro-orchestrator-neon", None),
    ] {
        let j = judge_raw(&p, Some(model), effort);
        assert!(j.eligible);
        assert_eq!(j.rung, Some(5));
        assert_eq!(j.class, Some(Class::Lead));
        assert_eq!(j.capability_score(), 1.0);
    }

    // Rung 4: lead class (capability 0.5)
    for (model, effort) in [
        ("claude-opus-5-5", Some("high")),
        ("claude-opus-5-5", Some("max")),
        ("gpt-6.2-astra", Some("high")),
        ("gemini-4-neon-high", None),
        ("agy-claude-opus-5-5-high", None),
    ] {
        let j = judge_raw(&p, Some(model), effort);
        assert!(j.eligible);
        assert_eq!(j.rung, Some(4));
        assert_eq!(j.class, Some(Class::Lead));
        assert_eq!(j.capability_score(), 0.5);
    }

    // Rung 3: worker class (never lead)
    for (model, effort) in [
        ("claude-sonnet-5-5", Some("high")),
        ("gpt-6.2-sol", Some("high")),
        ("gemini-4-hydrogen-high", None),
    ] {
        let j = judge_raw(&p, Some(model), effort);
        assert!(!j.eligible);
        assert_eq!(j.rung, Some(3));
        assert_eq!(j.class, Some(Class::Worker));
        assert_eq!(j.capability_score(), 0.0);
    }

    // Rung 2: worker class (never lead)
    for (model, effort) in [
        ("claude-sonnet-5-5", Some("medium")),
        ("claude-sonnet-5-5", Some("low")),
        ("claude-sonnet-5-5-medium", None),
        ("gpt-6.2-sol", Some("medium")),
        ("gpt-6.2-sol", Some("low")),
        ("gemini-4-hydrogen-medium", None),
        ("gemini-4-carbon", None),
        ("gemini-4-argon", None),
    ] {
        let j = judge_raw(&p, Some(model), effort);
        assert!(!j.eligible);
        assert_eq!(j.rung, Some(2));
        assert_eq!(j.class, Some(Class::Worker));
        assert_eq!(j.capability_score(), 0.0);
    }

    // Rung 1: worker class (never lead)
    for (model, effort) in [
        ("claude-haiku-5-5", None),
        ("claude-haiku-5-5", Some("high")),
        ("gpt-6-luna", None),
        ("gpt-5-mini", None),
        ("gemini-4-flash", None),
    ] {
        let j = judge_raw(&p, Some(model), effort);
        assert!(!j.eligible);
        assert_eq!(j.rung, Some(1));
        assert_eq!(j.class, Some(Class::Worker));
        assert_eq!(j.capability_score(), 0.0);
    }
}

#[test]
fn effort_below_high_and_unknown_models_refuse() {
    let p = Policy::default();

    for (model, effort) in [
        ("claude-opus-5-5", Some("medium")),
        ("gpt-6.2-astra", Some("low")),
        ("gemini-4-neon-medium", None),
        ("gemini-4-unknown", None),
        ("claude-opus-5-5-medium", None),
    ] {
        let j = judge_raw(&p, Some(model), effort);
        assert!(!j.eligible);
        assert_eq!(j.rung, None);
        assert_eq!(j.class, None);
        assert!(j.as_result().is_err());
    }

    let missing = judge_raw(&p, None, None);
    assert!(!missing.eligible);
    assert_eq!(missing.rung, None);
    assert!(missing.reason.contains("unknown model"));
}

#[test]
fn unreadable_effort_takes_default_effort_rung() {
    let p = Policy::default();

    for (model, expected_rung) in [
        ("claude-opus-5-5", 4),
        ("gpt-6.2-astra", 4),
        ("gemini-4-neon", 4),
        ("claude-fable-5-2", 5),
        ("gemini-pro-orchestrator-neon", 5),
    ] {
        let j = judge_raw(&p, Some(model), Some("unparseable"));
        assert!(j.eligible);
        assert_eq!(j.rung, Some(expected_rung));
        assert_eq!(j.class, Some(Class::Lead));
    }

    let sonnet = judge_raw(&p, Some("claude-sonnet-5-5"), None);
    assert!(!sonnet.eligible);
    assert_eq!(sonnet.rung, Some(3));
    assert_eq!(sonnet.class, Some(Class::Worker));
}

#[test]
fn policy_override_promotes_hydrogen_to_lead_class() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        crate::bridge::lead::policy::path(tmp.path()),
        r#"
[[ladder.rules]]
family = "hydrogen"
rung = 4
min_effort = "high"
"#,
    )
    .unwrap();
    let policy = Policy::load(tmp.path()).unwrap();
    let j = judge_raw(&policy, Some("gemini-4-hydrogen-high"), None);
    assert!(j.eligible);
    assert_eq!(j.rung, Some(4));
    assert_eq!(j.class, Some(Class::Lead));
}

#[test]
fn facts_reads_claude_usage_and_transcript_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("data/keep");
    let usage_dir = keep.join(crate::companion::usage::FOLDER);
    let proj_dir = tmp.path().join(".claude/projects/fixture");
    fs::create_dir_all(&usage_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();

    let sid = "claude-sess-1";
    fs::write(
        usage_dir.join(format!("{sid}.json")),
        json!({ "at": 1_792_000_060.0, "model": { "id": "claude-opus-5-5" } }).to_string(),
    )
    .unwrap();
    fs::write(
        proj_dir.join(format!("{sid}.jsonl")),
        [
            json!({
                "type": "assistant",
                "isSidechain": false,
                "timestamp": "2026-10-14T17:46:40Z",
                "effort": "medium",
                "message": { "model": "claude-sonnet-5-5" }
            }),
            json!({
                "type": "assistant",
                "isSidechain": true,
                "effort": "low",
                "message": { "model": "claude-haiku-5-5" }
            }),
            json!({
                "type": "assistant",
                "isSidechain": false,
                "message": { "model": "<synthetic>" }
            }),
        ]
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n"),
    )
    .unwrap();

    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let origin = Origin {
        provider: Provider::Claude,
        session: sid.into(),
        worktree: tmp.path().display().to_string(),
    };
    let f = facts(&keep, &db, &origin, None);
    assert_eq!(f.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(f.effort.as_deref(), Some("medium"));
    assert_eq!(f.source, "usage file");
    let j = judge(&Policy::default(), &f);
    assert!(!j.eligible);
    assert_eq!(j.rung, None);
}

#[test]
fn facts_reads_codex_rollout_on_demand_for_model_and_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("data/keep");
    let sessions = tmp.path().join("data/.codex/sessions/2026/12/01");
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&sessions).unwrap();

    let sid = "019b1234-5678-7000-8000-000000000001";
    let rollout = sessions.join(format!("rollout-2026-12-01T16-00-00-{sid}.jsonl"));
    fs::write(
        &rollout,
        [
            json!({
                "type": "session_meta",
                "payload": { "id": sid, "model": "gpt-6.2-sol", "effort": "low" }
            }),
            json!({
                "type": "turn_context",
                "payload": { "model": "gpt-6.2-astra", "effort": "high" }
            }),
            json!({
                "type": "turn_context",
                "payload": { "model": "gpt-6.2-astra", "reasoning_effort": "xhigh" }
            }),
        ]
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n"),
    )
    .unwrap();

    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let origin = Origin {
        provider: Provider::Codex,
        session: sid.into(),
        worktree: tmp.path().display().to_string(),
    };
    let f = facts(&keep, &db, &origin, None);
    assert_eq!(f.model.as_deref(), Some("gpt-6.2-astra"));
    assert_eq!(f.effort.as_deref(), Some("xhigh"));
    assert_eq!(f.source, "codex rollout");
    let j = judge(&Policy::default(), &f);
    assert!(j.eligible);
    assert_eq!(j.rung, Some(5));
}

#[test]
fn facts_agy_prefers_run_model_over_executor_hook_row() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    fs::create_dir_all(&keep).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let origin = Origin {
        provider: Provider::Agy,
        session: "agy-orch-1".into(),
        worktree: tmp.path().display().to_string(),
    };
    identity::observe(&db, &origin, Some("gemini-4-hydrogen-high")).unwrap();

    let policy = Policy::default();
    let as_orchestrator = facts(&keep, &db, &origin, Some("gemini-pro-orchestrator-neon"));
    assert_eq!(
        as_orchestrator.model.as_deref(),
        Some("gemini-pro-orchestrator-neon")
    );
    assert_eq!(as_orchestrator.source, "run --model");
    let j_orch = judge(&policy, &as_orchestrator);
    assert!(j_orch.eligible);
    assert_eq!(j_orch.rung, Some(5));
    assert_eq!(j_orch.class, Some(Class::Lead));

    let without_run_model = facts(&keep, &db, &origin, None);
    assert_eq!(
        without_run_model.model.as_deref(),
        Some("gemini-4-hydrogen-high")
    );
    assert_eq!(without_run_model.effort.as_deref(), Some("high"));
    assert_eq!(without_run_model.source, "hook modelName");
    let j_hook = judge(&policy, &without_run_model);
    assert!(!j_hook.eligible);
    assert_eq!(j_hook.rung, Some(3));
    assert_eq!(j_hook.class, Some(Class::Worker));
}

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

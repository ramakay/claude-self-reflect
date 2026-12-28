use super::*;
use crate::bridge::{
    goals::store::{Feedback, Proposal},
    store::BridgeStore,
};

#[test]
fn a_receipt_applies_only_to_its_build_and_check_revision() -> Result<()> {
    let home = tempfile::tempdir()?;
    let store = BridgeStore::open(&home.path().join("bridge.db"))?;
    let proposal = Proposal {
        scope: "release-10.1.6",
        title: "Improve retrieval",
        actor: "Owner",
        origin: "Declared by owner",
        alias: "owner:test",
        shared: true,
        candidate: false,
        criterion: RETRIEVAL_CHECK,
    };
    let goal = store.propose_goal("room", &proposal)?;
    assert_eq!(goal.status, Status::Unknown);
    let run_id = uuid::Uuid::new_v4().to_string();
    let mut obs = Observation {
        producer: PRODUCER.into(),
        source: format!("bridge.db/goal_receipts/{run_id}"),
        run_id,
        completed: "2026-12-10 07:30:00 PST".into(),
        tip: "a".repeat(40),
        artifact_sha256: "b".repeat(64),
        bytes: 149_000_000,
        replay: Replay {
            bank: BANK.into(),
            baseline_tip: BASELINE.into(),
            default_config: "minilm-384".into(),
            opt_in_config: "gemma-q8-256/768".into(),
            metric: "paraphrase recall at 5".into(),
            total: 50,
            baseline: 19,
            default: 19,
            gemma256: 33,
            gemma768: 33,
        },
    };
    let insert = |o: &Observation| {
        store.with_conn(|c| {
            c.execute(
                "INSERT INTO goal_receipts VALUES(?,?,?,?,?)",
                params![
                    goal.id,
                    goal.check_rev,
                    o.tip,
                    o.run_id,
                    serde_json::to_string(o)?
                ],
            )?;
            Ok(())
        })
    };
    let at = |tip: &str| {
        store.with_conn(|c| {
            let mut fresh = goal.clone();
            evaluate(c, &mut fresh, Some(tip))?;
            Ok(fresh)
        })
    };
    obs.validate()?;
    insert(&obs)?;
    let historical = at(&obs.tip)?;
    assert_eq!(historical.status, Status::Unknown);
    assert_eq!(historical.observation.as_ref(), Some(&obs));
    let sheet = crate::companion::render::goals::Screen::default();
    assert!(sheet
        .item(Some(&[historical]))
        .to_string()
        .contains("Historical receipt"));
    obs.run_id = uuid::Uuid::new_v4().to_string();
    obs.source = format!("bridge.db/goal_receipts/{}", obs.run_id);
    obs.replay.default_config = "gemma-q8-768".into();
    obs.replay.opt_in_config = "gemma-q8-256".into();
    assert!(obs.validate().is_err());
    obs.replay.gemma768 = obs.replay.default;
    obs.validate()?;
    assert_eq!(obs.status_for(SIZE_CHECK).words(), "Met");
    obs.bytes = 150_000_000;
    assert_eq!(obs.status_for(SIZE_CHECK).words(), "Not met");
    insert(&obs)?;
    let current = at(&obs.tip)?;
    assert_eq!(current.status.words(), "Not met");
    assert_eq!(current.observation.as_ref(), Some(&obs));
    let old = at(&"c".repeat(40))?;
    assert_eq!(old.status.words(), "Unknown");
    assert_eq!(old.observation.as_ref(), Some(&obs));
    obs.run_id = uuid::Uuid::new_v4().to_string();
    obs.source = format!("bridge.db/goal_receipts/{}", obs.run_id);
    obs.replay.default = 20;
    obs.replay.gemma768 = 20;
    assert_eq!(obs.status_for(RETRIEVAL_CHECK).words(), "Met");
    insert(&obs)?;
    let conflict = at(&obs.tip)?;
    assert_eq!(conflict.reason, "Conflicting verifier receipts");
    assert!(conflict.observation.is_none());
    let corrected = store.goal_feedback(
        "room",
        goal.id,
        goal.revision,
        Feedback::Correct {
            criterion: Some("A different check"),
            title: None,
            scope: None,
        },
    )?;
    assert_eq!(corrected.status.words(), "Unknown");
    assert!(corrected.observation.is_none());
    obs.replay.default_config = "gemma-q8".into();
    assert!(obs.validate().is_err());
    obs.replay.default_config = "gemma-q8-768".into();
    obs.replay.total = 49;
    assert!(obs.validate().is_err());
    Ok(())
}

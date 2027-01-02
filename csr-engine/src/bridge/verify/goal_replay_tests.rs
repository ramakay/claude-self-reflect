use super::*;
use crate::bridge::goals::{measurement, store::Proposal};
use std::process::Command;

#[test]
fn replay_errors_leave_release_qualification_intact_and_have_local_reasons() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("bridge.db");
    let db = BridgeStore::open(&db_path)?;
    let goal = db.propose_goal(
        "room",
        &Proposal {
            scope: "release-10.1.6",
            title: "Recall",
            actor: "Owner",
            origin: "Owner",
            alias: "owner:1",
            shared: false,
            candidate: false,
            criterion: RETRIEVAL_CHECK,
        },
    )?;
    let targets = Targets {
        db_path,
        room: "room".into(),
        goals: vec![(goal.id, goal.check_rev, goal.criterion.clone())],
    };
    let tip = "a".repeat(40);
    let sha = "b".repeat(64);
    for (staged, reason) in [
        (false, "dev bank not staged"),
        (true, "Studio dev replay failed"),
    ] {
        if staged {
            std::fs::write(temp.path().join("bank-dev.json"), "[]")?;
        }
        // Invoke the same real replay test as the Studio collector. A malformed bank fails its digest check.
        let out = Command::new(std::env::current_exe()?)
            .args(["w1_dev_replay", "--ignored", "--nocapture"])
            .env("CSR_W1_DEV_LAB", temp.path())
            .output()?;
        assert!(!out.status.success());
        let error = read_aggregate(&out, &sha).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        let mut stamp = super::super::Stamp {
            tip: tip.clone(),
            started: "start".into(),
            ended: Some("end".into()),
            passed: true,
            error: None,
            artifact: Some(builder::Report {
                tip: tip.clone(),
                sha: sha.clone(),
                builder: "studio".into(),
                path: "artifact".into(),
            }),
            steps: super::super::STEPS
                .iter()
                .map(|name| super::super::Step {
                    name: (*name).into(),
                    started: "start".into(),
                    ended: "end".into(),
                    code: Some(0),
                    failed_tests: vec![],
                    other_failure: false,
                })
                .collect(),
            goal_observation: None,
            goal_replay_error: None,
        };
        stamp.finish_goal(Err(error));
        assert!(stamp.passed && stamp.artifact(&tip, "studio", &[]).is_ok());
        targets.record(
            &tip,
            stamp.goal_observation.as_ref(),
            stamp.goal_replay_error.as_deref(),
        )?;
        let mut measured = goal.clone();
        db.with_conn(|c| measurement::evaluate(c, &mut measured, Some(&tip)))?;
        assert_eq!(measured.status.words(), "Unknown");
        assert!(measured
            .reason
            .starts_with(&format!("No replay for this build: {reason}")));
        assert!(measured.observation.is_none());
        let screen = crate::companion::render::goals::Screen::default();
        let detail = screen.item(Some(&[measured])).to_string();
        assert!(detail.contains("This build · Unknown") && detail.contains(reason));
    }
    Ok(())
}

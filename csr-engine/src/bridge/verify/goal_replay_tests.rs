use super::*;
use crate::bridge::goals::{measurement, store::Proposal};
use std::process::Command;

#[test]
fn completed_aggregate_sets_goal_status_through_the_verifier() -> Result<()> {
    let home = tempfile::tempdir()?;
    let db_path = default_path(home.path());
    let db = BridgeStore::open(&db_path)?;
    let mut targets = Targets {
        db_path,
        room: "room".into(),
        goals: vec![],
    };
    for (alias, criterion) in [("recall", RETRIEVAL_CHECK), ("size", SIZE_CHECK)] {
        let goal = db.propose_goal(
            &targets.room,
            &Proposal {
                scope: "release-10.1.6",
                title: alias,
                actor: "Owner",
                origin: "Owner",
                alias,
                shared: false,
                candidate: false,
                criterion,
            },
        )?;
        targets
            .goals
            .push((goal.id, goal.check_rev, goal.criterion));
    }
    let artifact = builder::Report {
        tip: "a".repeat(40),
        sha: "b".repeat(64),
        path: "review/csr-engine".into(),
        builder: "studio".into(),
    };
    // The production default improves on the pinned control.
    let aggregate = serde_json::json!({
        "bank": measurement::BANK, "baseline_tip": measurement::BASELINE,
        "metric": "paraphrase recall at 5", "default_config": "gemma-q8-768",
        "opt_in_config": "gemma-q8-256", "total": 50, "baseline": 19,
        "default": 34, "gemma256": 33, "gemma768": 34,
    });
    let output = std::process::Output {
        status: std::process::ExitStatus::default(),
        stdout: format!(
            "{MARKER}{aggregate}\ntest result: ok. 1 passed; 0 failed; 0 ignored\n{}  {}\n149000000\n",
            artifact.sha, artifact.path
        )
        .into_bytes(),
        stderr: vec![],
    };
    let receipt = observation_from_output(&output, &artifact, uuid::Uuid::new_v4())?;
    targets.record(&artifact.tip, Some(&receipt), None)?;
    for ((id, _, _), expected) in targets.goals.iter().zip(["Met", "Met"]) {
        let mut goal = db.goal(&targets.room, *id)?;
        // Evaluate the target build, independent of the commit that built this test runner.
        goal.observation = None;
        db.with_conn(|c| measurement::evaluate(c, &mut goal, Some(&artifact.tip)))?;
        assert_eq!(goal.status.words(), expected);
        assert_eq!(goal.observation.as_ref(), Some(&receipt));
        let sheet = crate::companion::render::goals::Screen::default();
        let detail = sheet.item(Some(&[goal])).to_string();
        assert!(detail.contains(&format!("This build · {expected}")));
        assert!(detail.contains(&receipt.completed) && detail.contains(&receipt.source));
    }
    Ok(())
}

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

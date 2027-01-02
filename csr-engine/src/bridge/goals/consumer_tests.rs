use super::*;
use crate::bridge::{
    goals::store::{Feedback, Proposal},
    item::Origin,
};
use anyhow::Result;
use std::{
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn brief_and_local_dream_follow_shared_edits_and_mute() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let keep = temp.path().join("keep");
    let repo = temp.path().join("repo");
    let mut git = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            git.env_remove(k);
        }
    }
    assert!(git.args(["init", "-q"]).arg(&repo).status()?.success());
    scope::set_enabled(&keep, true, "test", &[Provider::Claude])?;
    let (room, worktree) =
        scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep))?;
    let owner = Origin {
        provider: Provider::Claude,
        session: "owner".into(),
        worktree,
    };
    let now = store::now_secs();
    store::explicit_join(&db, &room, &owner, None, now)?;
    let worker = Origin {
        provider: Provider::Claude,
        session: "worker".into(),
        worktree: owner.worktree.clone(),
    };
    store::explicit_join(&db, &room, &worker, None, now)?;
    let mut run: Run = serde_json::from_value(serde_json::json!({
        "id":"run","room":room,"lead":owner,"provider":"claude","worktree":repo,"directory":temp.path(),
        "label":"trial","task_key":"task","conversation":"worker","lane":"test","model":"test","created":now,
        "pid":0,"start":0,"argv":"","state":"starting","detail":"","last_item":"","grants":[],"before":[],"after":[],"attempt":0
    }))?;
    let read = || brief_line(&keep, &db, &room, &owner.session, Provider::Claude, now);
    let dream = || dream_title(&keep, &repo, &owner.session, now);
    let goal = db.propose_goal(
        &room,
        &Proposal {
            scope: "project",
            title: "Replay the dev bank",
            actor: "Owner",
            origin: "Private notes",
            alias: "owner:one",
            shared: false,
            candidate: false,
            criterion: "Private criterion",
        },
    )?;
    assert!(read().is_none() && dream().is_none());
    let instructions =
        "Review parser.\n\n<!-- csr:shared-goal -->\nKeep the legacy format.\n<!-- /csr:shared-goal -->\n";
    assert_eq!(managed(&keep, &run, instructions), instructions);
    let shared = db.goal_feedback(&room, goal.id, goal.revision, Feedback::Share)?;
    assert!(read().unwrap().contains("Replay the dev bank"));
    let interactive =
        crate::bridge::brief::build(&keep, &db, &room, &worker, store::Mode::Interactive, now)?
            .expect("shared goal in first peer brief");
    assert!(interactive.contains("Shared goal · Replay the dev bank · missing verifier check"));
    assert!(!interactive.contains("Private"));
    assert!(interactive.len() <= crate::bridge::brief::BRIEF_MAX_BYTES);
    let launch = managed(&keep, &run, instructions);
    assert!(launch.starts_with(instructions));
    run.id = "other".into();
    assert_eq!(owner_brief(&run, launch.clone()), launch);
    run.id = "run".into();
    assert_eq!(owner_brief(&run, launch.clone()), instructions);
    let no_final_newline = launch.strip_suffix('\n').unwrap();
    assert_eq!(owner_brief(&run, no_final_newline.into()), instructions);
    assert!(launch.contains("Replay the dev bank") && !launch.contains("Private"));
    assert_eq!(dream().as_deref(), Some("Replay the dev bank"));
    let edited = db.goal_feedback(
        &room,
        goal.id,
        shared.revision,
        Feedback::Correct {
            title: Some("Measure default recall"),
            criterion: None,
            scope: None,
        },
    )?;
    let brief = read().unwrap();
    assert!(brief.contains("Measure default recall") && !brief.contains("Private"));
    let refreshed = managed(&keep, &run, &launch);
    assert!(
        refreshed.contains("Measure default recall") && !refreshed.contains("Replay the dev bank")
    );
    assert_eq!(owner_brief(&run, refreshed), instructions);
    assert_eq!(dream().as_deref(), Some("Measure default recall"));
    let expected = format!("{instructions}More instructions.\n");
    assert_eq!(
        owner_brief(&run, format!("{launch}More instructions.\n")),
        expected
    );
    let mut delivered = String::new();
    assert!(deliver_change(&keep, &db, &room, &worker, now, |s| {
        delivered = s.into();
        true
    }));
    assert!(delivered.contains("Measure default recall") && !delivered.contains("Private"));
    assert!(!deliver_change(
        &keep,
        &db,
        &room,
        &worker,
        now,
        |_| panic!("duplicate delivery")
    ));
    db.mute_session(&worker.session, None, now)?;
    assert_eq!(managed(&keep, &run, instructions), instructions);
    db.unmute_session(&worker.session)?;
    db.mute_session(&owner.session, None, now)?;
    assert!(read().is_none() && dream().is_none());
    assert_eq!(managed(&keep, &run, &expected), expected);
    db.unmute_session(&owner.session)?;
    db.goal_feedback(&room, goal.id, edited.revision, Feedback::Reject)?;
    assert!(read().is_none() && dream().is_none());
    assert_eq!(managed(&keep, &run, &launch), instructions);
    assert!(deliver_change(&keep, &db, &room, &worker, now, |s| s
        .contains("No current shared goal")));
    scope::set_enabled(&keep, false, "test", &[])?;
    assert_eq!(managed(&keep, &run, instructions), instructions);
    Ok(())
}

#[test]
fn a_practice_requires_two_distinct_finished_observations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = BridgeStore::open(&temp.path().join("bridge.db"))?;
    let owner = Origin {
        provider: Provider::Codex,
        session: "worker".into(),
        worktree: "/repo".into(),
    };
    let now = store::now_secs();
    store::explicit_join(&db, "room", &owner, None, now)?;
    db.begin_turn("room", &owner, "turn", None, now)?;
    for (i, call) in ["first", "first", "second"].into_iter().enumerate() {
        db.record_codex_tool(
            "room",
            &owner.session,
            Some("turn"),
            call,
            Some("Check"),
            now,
        )?;
        db.record_codex_tool("room", &owner.session, Some("turn"), call, None, now)?;
        assert_eq!(
            db.conversion_source("room", "practice:Check").is_ok(),
            i == 2
        );
    }
    let src = db.conversion_source("room", "practice:Check")?;
    let p = Proposal {
        scope: "project",
        actor: "Owner",
        alias: &src.alias,
        title: &src.wording,
        origin: &src.origin,
        shared: false,
        candidate: false,
        criterion: "",
    };
    let goal = db.propose_goal("room", &p)?;
    db.goal_feedback("room", goal.id, goal.revision, Feedback::Reject)?;
    assert_eq!(db.propose_goal("room", &p)?.feedback, "rejected");
    Ok(())
}

use super::*;
use crate::bridge::{
    goal_consumers,
    goals::{derive::charter, store::Proposal},
    item::{Origin, Provider},
    scope, store,
};
use anyhow::Result;

fn propose(db: &BridgeStore, room: &str, scope: &str, title: &str, shared: bool) -> Result<Goal> {
    db.propose_goal(
        room,
        &Proposal {
            scope,
            title,
            actor: "Owner",
            origin: "fixture evidence",
            alias: title,
            shared,
            candidate: false,
            criterion: "fixture criterion",
        },
    )
}

fn change(action: Action) -> Change<'static> {
    Change {
        action,
        successor: None,
        expires_at: None,
        reason: "Owner reviewed this run",
        evidence: "audit receipt",
    }
}

fn apply(db: &BridgeStore, room: &str, id: i64, change: &Change<'_>) -> Result<Goal> {
    let p = db.preview_goal_lifecycle(room, id, change)?;
    db.change_goal_lifecycle(room, id, p.revision, p.epoch, change)
}

fn choose(db: &BridgeStore, room: &str, scope: &str) -> Result<()> {
    db.with_conn(|c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        select(&tx, room, scope)?;
        tx.commit()?;
        Ok(())
    })
}

#[test]
fn legacy_migration_imports_selector_once_and_preserves_goal_ids() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let keep = temp.path();
    let path = store::default_path(keep);
    let conn = Connection::open(&path)?;
    conn.execute_batch("CREATE TABLE goals(id INTEGER PRIMARY KEY, room TEXT NOT NULL, scope TEXT NOT NULL,
        title TEXT NOT NULL, actor TEXT NOT NULL, origin TEXT NOT NULL, shared INTEGER NOT NULL,
        feedback TEXT NOT NULL, criterion TEXT NOT NULL, check_rev INTEGER NOT NULL DEFAULT 1,
        revision INTEGER NOT NULL DEFAULT 1);
        INSERT INTO goals VALUES(29,'room','project','old goal','Owner','receipt',1,'accepted','check',2,5)")?;
    drop(conn);
    let folder = keep.join("goal-releases");
    std::fs::create_dir(&folder)?;
    let selector = folder.join(blake3::hash(b"room").to_hex().as_str());
    std::fs::write(&selector, "10.1.6")?;
    let db = BridgeStore::open(&path)?;
    assert_eq!(db.selected_goal_scope("room")?, "release-10.1.6");
    let prior = db.goal("room", 29)?;
    assert_eq!((prior.id, prior.revision, prior.check_rev), (29, 5, 2));
    assert_eq!(prior.lifecycle, Lifecycle::default());
    assert_eq!(prior.origin, "receipt");
    choose(&db, "room", "release-10.1.7")?;
    drop(db);
    std::fs::write(selector, "10.1.5")?;
    let db = BridgeStore::open(&path)?;
    assert_eq!(db.selected_goal_scope("room")?, "release-10.1.7");
    assert_eq!(db.selected_goal_scope("other")?, "project");
    assert_eq!(db.goal("room", 29)?, prior);
    Ok(())
}

#[test]
fn six_old_goals_withdraw_but_history_private_and_live_project_survive() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let keep = temp.path();
    scope::set_enabled(keep, true, "test", &[Provider::Codex, Provider::Claude])?;
    let db = BridgeStore::open(&store::default_path(keep))?;
    let room = "room";
    let peer = Origin {
        provider: Provider::Codex,
        session: "peer".into(),
        worktree: "/repo".into(),
    };
    let now = now_secs();
    store::explicit_join(&db, room, &peer, None, now)?;
    choose(&db, room, "release-10.1.6")?;
    let mut old = Vec::new();
    for title in [
        "Old retrieval",
        "Old size cap",
        "Old hero",
        "Old mirror parity",
    ] {
        old.push(propose(&db, room, "release-10.1.6", title, true)?);
    }
    let private = propose(&db, room, "project", "Private 26", false)?;
    let p80 = propose(&db, room, "project", "Earlier P80 hold", true)?;
    let achieved = propose(&db, room, "project", "Latest P80 result", true)?;
    assert_eq!(db.shared_goal_page(room, &peer.session, 0, now)?.len(), 6);
    let mut line = String::new();
    assert!(goal_consumers::deliver_change(
        keep,
        &db,
        room,
        &peer,
        now,
        |s| {
            line = s.into();
            true
        }
    ));
    assert!(line.contains("Old mirror parity"));
    for goal in &old {
        apply(&db, room, goal.id, &change(Action::Archive))?;
    }
    let supersede = Change {
        successor: Some(achieved.id),
        ..change(Action::Supersede)
    };
    apply(&db, room, p80.id, &supersede)?;
    apply(&db, room, achieved.id, &change(Action::Close))?;
    choose(&db, room, "release-10.1.7")?;
    assert!(db.selected_goals(room, now)?.1.is_empty());
    assert!(db.shared_goal_page(room, &peer.session, 0, now)?.is_empty());
    assert!(
        goal_consumers::brief_line(keep, &db, room, &peer.session, peer.provider, now).is_none()
    );
    assert!(goal_consumers::deliver_change(
        keep,
        &db,
        room,
        &peer,
        now,
        |s| s.contains("No current shared goal")
    ));
    assert!(!goal_consumers::deliver_change(
        keep,
        &db,
        room,
        &peer,
        now,
        |_| panic!("second withdrawal")
    ));
    assert_eq!(db.goal(room, private.id)?, private);
    assert_eq!(
        db.goal(room, p80.id)?.lifecycle.successor,
        Some(achieved.id)
    );
    assert_eq!(db.goal(room, achieved.id)?.lifecycle.state, "closed");
    assert_eq!(db.goal_lifecycle_history(room, achieved.id)?.len(), 1);
    for goal in &old {
        let archived = db.goal(room, goal.id)?;
        assert_eq!(archived.lifecycle.state, "archived");
        assert_eq!(archived.criterion, goal.criterion);
        assert!(propose(&db, room, &goal.scope, &goal.title, true).is_err());
    }
    let durable = propose(&db, room, "project", "Current ordinary goal", true)?;
    let foreign = propose(&db, "other", "project", "Other room", true)?;
    assert_eq!(
        db.shared_goal_page(room, &peer.session, 0, now)?[0]["id"],
        durable.id
    );
    assert_eq!(db.goal("other", foreign.id)?, foreign);
    db.mute_session(&peer.session, None, now)?;
    assert!(db.shared_goal_page(room, &peer.session, 0, now)?.is_empty());
    db.unmute_session(&peer.session)?;
    let reopened = apply(&db, room, old[0].id, &change(Action::Reopen))?;
    assert_eq!(reopened.id, old[0].id);
    assert_eq!(db.goal_lifecycle_history(room, reopened.id)?.len(), 2);
    assert_eq!(db.shared_goal_page(room, &peer.session, 0, now)?.len(), 1);
    choose(&db, room, "release-10.1.6")?;
    assert_eq!(db.shared_goal_page(room, &peer.session, 0, now)?.len(), 2);
    Ok(())
}

#[test]
fn active_predicate_runs_before_paging_and_at_exact_expiry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = BridgeStore::open(&store::default_path(tmp.path()))?;
    let room = "r";
    let now = now_secs();
    let sid = Origin {
        provider: Provider::Claude,
        session: "peer".into(),
        worktree: "/repo".into(),
    };
    store::explicit_join(&db, room, &sid, None, now)?;
    choose(&db, room, "release-10.1.7")?;
    for i in 0..10 {
        let goal = propose(&db, room, "release-10.1.6", &format!("old {i}"), true)?;
        if i % 2 == 0 {
            apply(&db, room, goal.id, &change(Action::Archive))?;
        }
    }
    let expiration = now + 600.;
    let expiring = propose(&db, room, "release-10.1.7", "Expires", true)?;
    apply(
        &db,
        room,
        expiring.id,
        &Change {
            expires_at: Some(expiration),
            ..change(Action::SetExpiry)
        },
    )?;
    for i in 0..10 {
        propose(&db, room, "project", &format!("live {i}"), true)?;
    }
    assert_eq!(db.selected_goals(room, expiration - 1.)?.1.len(), 1);
    assert!(db.selected_goals(room, expiration)?.1.is_empty());
    let page = db.shared_goal_page(room, &sid.session, 0, expiration)?;
    assert_eq!(page.len(), 8);
    assert!(page
        .iter()
        .all(|g| g["title"].as_str().unwrap().starts_with("live")));
    let tail = db.shared_goal_page(
        room,
        &sid.session,
        page[7]["id"].as_i64().unwrap(),
        expiration,
    )?;
    assert_eq!(tail.len(), 2);
    assert!(db
        .shared_goal_page("other", &sid.session, 0, expiration)?
        .is_empty());
    let epoch = db.goal_view_revision(room, expiration - 1.)?;
    assert_ne!(db.goal_view_revision(room, expiration)?, epoch);
    Ok(())
}

#[test]
fn stale_preview_cross_room_successor_and_self_cycle_abort_without_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = BridgeStore::open(&store::default_path(tmp.path()))?;
    let one = propose(&db, "a", "project", "one", true)?;
    let two = propose(&db, "a", "project", "two", true)?;
    let foreign = propose(&db, "b", "project", "foreign", true)?;
    for invalid in [one.id, foreign.id] {
        let supersede = Change {
            successor: Some(invalid),
            ..change(Action::Supersede)
        };
        assert!(db.preview_goal_lifecycle("a", one.id, &supersede).is_err());
    }
    let close = change(Action::Close);
    let old = db.preview_goal_lifecycle("a", one.id, &close)?;
    let reference = GoalRef {
        room: "a".into(),
        id: one.id,
        revision: one.revision,
    };
    assert!(db.goal_check_current("a", &reference, now_secs()));
    apply(&db, "a", two.id, &change(Action::Archive))?;
    assert!(db
        .change_goal_lifecycle("a", one.id, old.revision, old.epoch, &close)
        .is_err());
    assert_eq!(db.goal("a", one.id)?, one);
    assert!(db.goal_lifecycle_history("a", one.id)?.is_empty());
    assert!(db.goal_lifecycle_history("b", one.id)?.is_empty());
    apply(&db, "a", one.id, &close)?;
    apply(&db, "a", one.id, &change(Action::Reopen))?;
    assert!(!db.goal_check_current("a", &reference, now_secs()));
    assert!(db
        .goal_feedback_again(
            "a",
            (one.id, one.revision),
            crate::bridge::goals::store::Feedback::Confirm,
            |_| true
        )
        .is_err());
    Ok(())
}

#[test]
fn retired_charter_alias_cannot_be_rederived_and_scope_without_charter_is_empty() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let keep = tmp.path();
    let repo = keep.join("repo");
    let mut git = std::process::Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    assert!(git.args(["init", "-q"]).arg(&repo).status()?.success());
    let root = repo.canonicalize()?;
    scope::set_enabled(keep, true, "test", &[Provider::Claude])?;
    let (room, _) = scope::resolve_room_in(
        keep,
        &root,
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(keep))?;
    let folder = root.join(".plans/release-10.1.6");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("CHARTER.md"), "## Pillars\n1. **Old goal**\n")?;
    charter::select(&db, keep, &room, &root, "10.1.6")?;
    let old = db.selected_goals(&room, now_secs())?.1.remove(0);
    apply(&db, &room, old.id, &change(Action::Archive))?;
    std::fs::write(
        folder.join("CHARTER.md"),
        "## Pillars\n1. **New wording**\n",
    )?;
    charter::select(&db, keep, &room, &root, "10.1.6")?;
    assert!(db.selected_goals(&room, now_secs())?.1.is_empty());
    assert_eq!(db.goal(&room, old.id)?.title, "Old goal");
    charter::select(&db, keep, &room, &root, "10.1.7")?;
    assert_eq!(charter::selected_scope(keep, &room), "release-10.1.7");
    assert!(db.selected_goals(&room, now_secs())?.1.is_empty());
    Ok(())
}

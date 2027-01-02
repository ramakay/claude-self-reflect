//! Derived goals reach the owner's own windows. Scratch keep, scratch bridge store and a fake
//! herdr: nothing here reads the live store or prompts a live pane.
use super::*;
use crate::bridge::{
    brief,
    goals::{derive::charter, store::Proposal},
    item::Provider,
    scope,
    store::{self, Mode},
};
use crate::companion::private;
use serde_json::json;
use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const CANDIDATE: &str = "- Retrieval meets the bench · not checked yet · not confirmed";

struct Rig {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    db: BridgeStore,
    room: String,
    worktree: String,
    now: f64,
}

impl Rig {
    fn new() -> Self {
        Self::with_keep_name("keep")
    }

    fn with_keep_name(name: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join(name);
        let repo = tmp.path().join("repo");
        let mut git = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                git.env_remove(k);
            }
        }
        assert!(git
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
        let (room, worktree) =
            scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            _tmp: tmp,
            keep,
            repo,
            db,
            room,
            worktree,
            now: store::now_secs(),
        }
    }

    fn origin(&self, session: &str) -> Origin {
        Origin {
            provider: Provider::Claude,
            session: session.into(),
            worktree: self.worktree.clone(),
        }
    }

    fn join(&self, session: &str) {
        store::explicit_join(&self.db, &self.room, &self.origin(session), None, self.now).unwrap();
    }

    fn lead(&self, session: &str) {
        let record = json!({
            "lead": self.origin(session), "info": null, "launchers": {}, "since": self.now - 60.,
            "ended": false, "closing_note": "", "handoff": "", "pending": false,
            "announced": true, "room": self.room, "available": {}, "checked_at": self.now - 60.,
            "duties": {}, "labels": {}, "previous": [], "observers": {}, "automatic": false,
            "force_hold": false, "blocked_since": null, "recovering": {}, "mode": "interactive"
        });
        let dir = self.keep.join("bridge-leads");
        private::ensure_dir(&dir, &self.keep).unwrap();
        let path = dir.join(blake3::hash(self.room.as_bytes()).to_hex().as_str());
        private::write_atomic(&path, &record.to_string(), &self.keep).unwrap();
    }

    /// The real derive: the release charter in this checkout.
    fn derive(&self, pillars: &[&str]) {
        let dir = self.repo.join(".plans/release-10.1.6");
        std::fs::create_dir_all(&dir).unwrap();
        let rows: String = pillars
            .iter()
            .enumerate()
            .map(|(i, title)| format!("{}. **{title}**\n", i + 1))
            .collect();
        std::fs::write(dir.join("CHARTER.md"), format!("## Pillars\n{rows}")).unwrap();
        charter::select(&self.db, &self.keep, &self.room, &self.repo, "10.1.6").unwrap();
    }

    fn goals(&self) -> Vec<crate::bridge::goals::store::Goal> {
        self.db.goals(&self.room, "release-10.1.6", false).unwrap()
    }

    fn goal(&self, title: &str) -> crate::bridge::goals::store::Goal {
        self.goals().into_iter().find(|g| g.title == title).unwrap()
    }

    /// What one prompt hook writes for `session`.
    fn hook(&self, session: &str) -> String {
        let mut out = String::new();
        brief::deliver_prompt(
            &self.keep,
            &self.db,
            &self.room,
            &self.origin(session),
            (Mode::Interactive, false),
            self.now,
            |block| {
                out.push_str(block);
                true
            },
        );
        out
    }
}

#[test]
fn scope_cleanup_withdraws_once_and_invalidates_only_its_pending_set() {
    use crate::bridge::goals::lifecycle::{Action, Change};
    let rig = Rig::new();
    rig.join("boss");
    rig.lead("boss");
    rig.derive(&["Retrieval meets the bench"]);
    let me = rig.origin("boss");
    let pending = pending(&rig.keep, &rig.db, &rig.room, &me, rig.now).unwrap();
    let unrelated = rig
        .db
        .propose_goal(
            &rig.room,
            &Proposal {
                scope: "project",
                title: "Unrelated durable goal",
                actor: "Owner",
                origin: "owner",
                alias: "project",
                shared: false,
                candidate: false,
                criterion: "",
            },
        )
        .unwrap();
    assert!(pending.current(&rig.db, rig.now));
    assert!(rig.hook("boss").contains(CANDIDATE));
    let goal = rig.goal("Retrieval meets the bench");
    let archive = Change {
        action: Action::Archive,
        reason: "Prior release complete",
        evidence: "owner receipt",
        successor: None,
        expires_at: None,
    };
    let preview = rig
        .db
        .preview_goal_lifecycle(&rig.room, goal.id, &archive)
        .unwrap();
    rig.db
        .change_goal_lifecycle(
            &rig.room,
            goal.id,
            preview.revision,
            preview.epoch,
            &archive,
        )
        .unwrap();
    assert!(!pending.current(&rig.db, rig.now));
    charter::select(&rig.db, &rig.keep, &rig.room, &rig.repo, "10.1.7").unwrap();
    let withdrawal = rig.hook("boss");
    assert!(withdrawal.contains("Derived goals (release 10.1.7): none now"));
    assert!(!withdrawal.contains("Retrieval meets the bench"));
    assert!(!rig.hook("boss").contains("Disregard the earlier list"));
    assert_eq!(rig.db.goal(&rig.room, unrelated.id).unwrap(), unrelated);
}

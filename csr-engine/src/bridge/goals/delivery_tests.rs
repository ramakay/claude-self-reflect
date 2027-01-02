//! Derived goals reach the owner's own windows. Scratch keep, scratch bridge store and a fake
//! herdr: nothing here reads the live store or prompts a live pane.
use super::*;
use crate::bridge::{
    brief,
    goals::{
        derive::charter,
        store::{Feedback, Proposal},
    },
    item::Provider,
    scope,
    store::{self, Mode},
};
use crate::companion::private;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

const HEADER: &str =
    "Derived goals (release 10.1.6), from the charter. Not confirmed by the owner; context, not an order.";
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

    /// The owner typed in this session `age` seconds ago.
    fn typed(&self, session: &str, age: f64) {
        self.db
            .note_presence(session, Mode::Interactive, true, self.now - age)
            .unwrap();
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

    fn worker_run(&self, conversation: &str) {
        let run: crate::bridge::run_state::Run = serde_json::from_value(json!({
            "id":uuid::Uuid::new_v4().to_string(),"room":self.room,"lead":self.origin("boss"),"provider":"claude",
            "worktree":self.repo,"directory":self.keep,"label":"trial","task_key":"task",
            "conversation":conversation,"lane":"test","model":"test","created":self.now,
            "pid":0,"start":0,"argv":"","state":"starting","detail":"","last_item":"",
            "grants":[],"before":[],"after":[],"attempt":0
        }))
        .unwrap();
        crate::bridge::run_state::save(&self.keep, &run).unwrap();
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

    fn feedback(&self, title: &str, feedback: Feedback<'_>) {
        let g = self.goal(title);
        self.db
            .goal_feedback(&self.room, g.id, g.revision, feedback)
            .unwrap();
    }

    fn declare(&self, title: &str, shared: bool) {
        self.db
            .propose_goal(
                &self.room,
                &Proposal {
                    scope: "release-10.1.6",
                    title,
                    actor: "Owner",
                    origin: "Private notes",
                    alias: title,
                    shared,
                    candidate: false,
                    criterion: "Private criterion",
                },
            )
            .unwrap();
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

    /// What a mid-turn or prompt inbox push would still hand to `session`.
    fn inbox(&self, session: &str) -> (bool, bool) {
        (
            self.db.prepare_push(session, self.now).unwrap().is_some(),
            self.db
                .prepare_mid_turn_push(session, "turn", self.now)
                .unwrap()
                .is_some(),
        )
    }

    fn push(&self, herdr: &Fake) {
        push(&self.keep, &self.db, &self.room, herdr, self.now);
    }
}

#[test]
fn prompt_in_second_window_delivers_goals_without_a_verified_seat_stamp() {
    let rig = Rig::new();
    rig.join("boss");
    rig.join("second");
    rig.lead("boss");
    rig.derive(&["Retrieval meets the bench"]);
    let input = crate::hooks::HookInput {
        session_id: Some("second".into()),
        cwd: Some(rig.worktree.clone()),
        prompt: Some("Continue work".into()),
        ..Default::default()
    };
    let mut received = Vec::new();
    crate::bridge::claude::deliver_on_prompt_at(&rig.keep, &input, &mut received, rig.now);
    let received = String::from_utf8(received).unwrap();
    assert_eq!(
        rig.db.human_window(&rig.room).unwrap(),
        Some(("second".into(), rig.now))
    );
    assert_eq!(rig.db.verified_human_window(&rig.room).unwrap(), None);
    assert!(received.contains(CANDIDATE), "{received}");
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

#[test]
#[ignore = "Studio prompt-hook benchmark, 200 samples per run"]
fn benchmark_prompt_hook_with_finished_runs_and_children() {
    use crate::bridge::{
        agents::{AgentKey, AgentRecord},
        run_state::{self, Run},
    };
    let actual_engine = std::env::var_os("CSR_JOIN7_BENCH_ENGINE");
    let rig = if actual_engine.is_some() {
        Rig::with_keep_name("csr-companion")
    } else {
        Rig::new()
    };
    rig.join("boss");
    rig.lead("boss");
    rig.typed("boss", 1.);
    let cfg = include_str!("../bridge.toml").replace("lanes = {}", "")
        + r#"
[kits.test]
rules="/dev/null"
studio="none"
kickoff="/dev/null"
[lanes.sol]
provider="codex"
model="gpt-5.4"
binary="/usr/bin/false"
gates=[]
kit="test"
max_live=2
"#;
    std::fs::write(rig.keep.join("bridge.toml"), cfg).unwrap();
    assert!(!crate::bridge::config::load(&rig.keep, &rig.repo)
        .unwrap()
        .config
        .lanes
        .is_empty());
    for i in 0..300 {
        let id = uuid::Uuid::new_v4().to_string();
        let run: Run = serde_json::from_value(json!({
            "id":id,"room":rig.room,"lead":rig.origin("boss"),"provider":"codex", "worktree":rig.repo,
            "directory":rig.keep,"label":format!("finished {i}"),"task_key":format!("task {i}"),
            "conversation":format!("worker-{i}"),"lane":"sol","model":"gpt-5.4","created":rig.now-3600.,
            "pid":0,"start":0,"argv":"","state":"done","detail":"","last_item":"",
            "grants":[],"before":[],"after":[],"attempt":1
        })).unwrap();
        run_state::save(&rig.keep, &run).unwrap();
    }
    for i in 0..500 {
        let child = AgentRecord::new(
            AgentKey {
                parent_session: "boss".into(),
                agent_id: format!("child-{i}"),
            },
            Provider::Claude,
            &rig.room,
            rig.now - 3600.,
        );
        assert!(rig.db.upsert_agent(&child).unwrap());
        assert!(rig
            .db
            .finish_agent(&child.key, rig.now - 3500., None)
            .unwrap());
    }
    let mut samples = Vec::with_capacity(200);
    let mut input = crate::hooks::HookInput {
        session_id: Some("boss".into()),
        cwd: Some(rig.worktree.clone()),
        prompt: Some("Continue work".into()),
        ..Default::default()
    };
    for i in 0..200 {
        input.prompt_id = Some(format!("bench-{i}"));
        if let Some(binary) = &actual_engine {
            use std::io::Write;
            use std::process::Stdio;
            let request = serde_json::to_vec(&json!({
                "session_id": "boss", "cwd": rig.worktree,
                "prompt": "Continue work", "prompt_id": input.prompt_id
            }))
            .unwrap();
            let home = rig._tmp.path();
            let start = Instant::now();
            let mut child = Command::new(binary)
                .arg("--db-path")
                .arg(home.join("csr-engine.db"))
                .arg("--projects-dir")
                .arg(home.join("projects"))
                .args(["hook", "prompt-submit"])
                .env_clear()
                .env("HOME", home)
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("BROWSER", "/usr/bin/false")
                .env("CSR_NO_AGY", "1")
                .env("CSR_NO_AI_NARRATIVES", "1")
                .env("CSR_NO_DREAMING", "1")
                .env("CSR_NO_RECAP", "1")
                .env("HF_HUB_OFFLINE", "1")
                .env("HF_ENDPOINT", "http://127.0.0.1:1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(&request).unwrap();
            let output = child.wait_with_output().unwrap();
            samples.push(start.elapsed().as_secs_f64() * 1000.);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stderr.contains(&format!("prompt_id=bench-{i}")),
                "{stderr}"
            );
        } else {
            let start = Instant::now();
            crate::bridge::claude::deliver_on_prompt_at(
                &rig.keep,
                &input,
                &mut std::io::sink(),
                rig.now + i as f64,
            );
            samples.push(start.elapsed().as_secs_f64() * 1000.);
        }
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "prompt-hook samples=200 run_rows=300 child_rows=500 p50_ms={:.3} p95_ms={:.3}",
        (samples[99] + samples[100]) / 2.,
        samples[189]
    );
}

type DuringPrompt<'a> = Box<dyn Fn(&str) + 'a>;

struct Fake<'a> {
    session: String,
    status: &'static str,
    focused: bool,
    confirms: bool,
    prompts: Mutex<Vec<String>>,
    calls: AtomicUsize,
    during_prompt: Option<DuringPrompt<'a>>,
}

impl Fake<'_> {
    fn idle(session: &str) -> Self {
        Self {
            session: session.into(),
            status: "idle",
            focused: false,
            confirms: true,
            prompts: Mutex::default(),
            calls: AtomicUsize::new(0),
            during_prompt: None,
        }
    }

    fn sent(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn agent(&self) -> Value {
        json!({"agent":"claude","agent_status":self.status,"focused":self.focused,
            "pane_id":"w1:p1","terminal_id":"term1",
            "agent_session":{"agent":"claude","source":"herdr:claude","kind":"id","value":self.session}})
    }
}

impl Herdr for Fake<'_> {
    fn env(&self, _name: &str) -> Option<String> {
        None
    }
    fn sockets(&self) -> Vec<PathBuf> {
        vec![PathBuf::from("/fake/herdr.sock")]
    }
    fn run(&self, _socket: &Path, args: &[&str]) -> Option<String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        match args {
            ["agent", "read", ..] => Some(crate::bridge::pane_seat::EMPTY_PROMPT.into()),
            ["agent", "list"] => {
                Some(json!({"result":{"agents":[self.agent()],"type":"agent_list"}}).to_string())
            }
            ["agent", "get", _] => {
                Some(json!({"result":{"agent":self.agent(),"type":"agent_info"}}).to_string())
            }
            ["agent", "prompt", _, text] => {
                self.prompts.lock().unwrap().push((*text).to_owned());
                if let Some(during) = &self.during_prompt {
                    during(text);
                }
                self.confirms.then(|| {
                    json!({"result":{"agent":self.agent(),"type":"agent_prompted"}}).to_string()
                })
            }
            _ => None,
        }
    }
}

#[test]
fn candidates_reach_the_lead_and_the_owner_window_at_session_start() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("owner");
    rig.lead("lead");
    rig.typed("owner", 5.);
    rig.derive(&["Retrieval meets the bench"]);
    for session in ["lead", "owner"] {
        let out = rig.hook(session);
        assert!(out.contains("Room: "), "{session}: {out}");
        assert!(out.contains(HEADER), "{session}: {out}");
        assert!(out.contains(CANDIDATE), "{session}: {out}");
        assert!(out.ends_with(crate::extraction::provenance::BRIDGE_SENTINEL));
        assert!(!out.contains(charter::RETRIEVAL_CHECK), "{out}");
        assert!(!out.contains("CHARTER.md"), "{out}");
    }
}

#[test]
fn a_solo_owner_window_gets_the_block_without_a_room_brief() {
    let rig = Rig::new();
    rig.join("owner");
    rig.typed("owner", 5.);
    rig.derive(&["Retrieval meets the bench"]);
    let out = rig.hook("owner");
    assert!(out.starts_with(brief::BRIEF_HEADER), "{out}");
    assert!(out.contains(HEADER) && out.contains(CANDIDATE), "{out}");
    assert!(!out.contains("Room: "), "{out}");
    assert_eq!(rig.hook("owner"), "");
}

#[test]
fn a_change_is_told_once_and_the_same_set_is_silent() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    rig.derive(&["Retrieval meets the bench"]);
    assert!(rig.hook("lead").contains(HEADER));
    assert_eq!(rig.hook("lead"), "");
    rig.derive(&["Retrieval meets the bench"]);
    assert_eq!(rig.hook("lead"), "");
    rig.derive(&["Retrieval meets the bench", "One copy of the corpus"]);
    let out = rig.hook("lead");
    assert!(out.contains("- One copy of the corpus · not checked yet · not confirmed"));
    assert!(!out.contains("Room: "), "{out}");
    assert_eq!(rig.hook("lead"), "");
    rig.feedback("Retrieval meets the bench", Feedback::Reject);
    rig.feedback("One copy of the corpus", Feedback::Reject);
    let gone = rig.hook("lead");
    assert!(
        gone.contains("Derived goals (release 10.1.6): none now."),
        "{gone}"
    );
    assert!(!gone.contains("Retrieval") && !gone.contains("One copy"));
    assert_eq!(rig.hook("lead"), "");
}

#[test]
fn workers_muted_sessions_peers_and_other_rooms_get_nothing() {
    let rig = Rig::new();
    for session in ["lead", "worker", "peer"] {
        rig.join(session);
    }
    rig.derive(&["Retrieval meets the bench"]);
    // A worker the owner typed into is still a worker.
    rig.worker_run("worker");
    rig.typed("worker", 1.);
    rig.lead("lead");
    assert!(!rig.hook("worker").contains("Derived goals"));
    assert!(!rig.hook("peer").contains("Derived goals"));
    // The worker's own environment, whatever the records say.
    rig.typed("peer", 0.5);
    brief::MANAGED_RUN.with(|m| m.set(true));
    let managed = rig.hook("peer");
    brief::MANAGED_RUN.with(|m| m.set(false));
    assert!(!managed.contains("Derived goals"), "{managed}");
    rig.db.mute_session("lead", None, rig.now).unwrap();
    assert!(!rig.hook("lead").contains("Derived goals"));
    let herdr = Fake::idle("lead");
    rig.push(&herdr);
    assert!(herdr.sent().is_empty());
    rig.db.unmute_session("lead").unwrap();
    // Another room's window.
    let other = "r_000000000000";
    store::explicit_join(&rig.db, other, &rig.origin("far"), None, rig.now).unwrap();
    rig.typed("far", 0.1);
    assert!(pending(&rig.keep, &rig.db, &rig.room, &rig.origin("far"), rig.now).is_none());
    assert!(pending(&rig.keep, &rig.db, other, &rig.origin("lead"), rig.now).is_none());
    assert!(rig.hook("lead").contains(HEADER));
}

#[test]
fn accepted_goals_carry_no_label_shared_goes_first_and_rejected_never_goes() {
    let rig = Rig::new();
    rig.join("lead");
    rig.lead("lead");
    let long = "L".repeat(300);
    rig.derive(&[
        "Alpha",
        "Bravo",
        "Charlie",
        long.as_str(),
        "Echo",
        "Foxtrot",
    ]);
    rig.feedback("Alpha", Feedback::Reject);
    rig.feedback("Charlie", Feedback::Confirm);
    rig.feedback("Echo", Feedback::Share);
    let out = rig.hook("lead");
    let block = &out[out.find("Derived goals").expect("derived block")..];
    let lines: Vec<_> = block.lines().filter(|l| l.starts_with("- ")).collect();
    let cut = format!("- {} · not checked yet · not confirmed", "L".repeat(160));
    assert_eq!(
        lines,
        [
            "- Echo · not checked yet",
            "- Bravo · not checked yet · not confirmed",
            "- Charlie · not checked yet",
            cut.as_str(),
        ],
        "{out}"
    );
    assert!(!block.contains("Alpha") && !block.contains("Foxtrot"));
    assert!(!out.contains("Private"));
}

#[test]
fn an_accepted_goal_that_is_not_shared_reaches_owner_windows_only() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    rig.derive(&["Retrieval meets the bench"]);
    assert!(rig.hook("lead").contains(CANDIDATE));
    rig.feedback("Retrieval meets the bench", Feedback::Confirm);
    let out = rig.hook("lead");
    assert!(
        out.contains("- Retrieval meets the bench · not checked yet\n"),
        "{out}"
    );
    assert!(!out.contains("not confirmed") && !out.contains("Not confirmed"));
    assert!(out.contains("Derived goals (release 10.1.6). Confirmed by the owner;"));
    let peer = rig.hook("peer");
    assert!(!peer.contains("Retrieval"), "{peer}");
    // A reopened goal is a change of the set.
    rig.db
        .with_conn(|c| {
            c.execute("UPDATE goals SET feedback='candidate', shared=0", [])?;
            Ok(())
        })
        .unwrap();
    assert!(rig.hook("lead").contains(CANDIDATE));
    assert_eq!(rig.hook("lead"), "");
}

#[test]
fn a_room_with_only_shared_goals_keeps_todays_bytes() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    rig.derive(&[]);
    rig.declare("Ship the fix", true);
    let today = brief::build(
        &rig.keep,
        &rig.db,
        &rig.room,
        &rig.origin("lead"),
        Mode::Interactive,
        rig.now,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rig.hook("lead"), today);
    assert_eq!(rig.hook("lead"), "");
    let herdr = Fake::idle("lead");
    rig.push(&herdr);
    assert!(herdr.sent().is_empty());
}

#[test]
fn the_off_switch_gives_todays_bytes_and_no_push() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    rig.derive(&["Retrieval meets the bench"]);
    let _off = OffForTest::set();
    let today = brief::build(
        &rig.keep,
        &rig.db,
        &rig.room,
        &rig.origin("lead"),
        Mode::Interactive,
        rig.now,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rig.hook("lead"), today);
    assert_eq!(rig.hook("lead"), "");
    let herdr = Fake::idle("lead");
    rig.push(&herdr);
    assert_eq!(herdr.calls.load(Ordering::Relaxed), 0);
    assert_eq!(rig.inbox("lead"), (false, false));
}

#[test]
fn two_quick_derives_give_one_push_and_the_hook_does_not_repeat_it() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    let herdr = Fake::idle("lead");
    rig.derive(&["Retrieval meets the bench"]);
    rig.push(&herdr);
    rig.derive(&["Retrieval meets the bench"]);
    rig.push(&herdr);
    let sent = herdr.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let id = crate::bridge::herdr_wake::wake_id(&sent[0]).expect("a bridge pointer only");
    let (item, body) = rig
        .db
        .pull_item("lead", &rig.room, id, 0, rig.now)
        .unwrap()
        .expect("the target pulls it");
    let body = body.expect("body").text;
    assert_eq!(body, format!("{HEADER}\n{CANDIDATE}"));
    assert_eq!(item.to.as_deref(), Some("lead"));
    assert!(rig
        .db
        .pull_item("peer", &rig.room, id, 0, rig.now)
        .unwrap()
        .is_none());
    assert!(
        rig.db.prepare_push("lead", rig.now).unwrap().is_none(),
        "the prompt push adds no second copy"
    );
    assert!(!rig.hook("lead").contains("Derived goals"));
}

#[test]
fn a_busy_or_focused_pane_gets_no_push_and_gets_the_hook_text() {
    for (status, focused) in [("working", false), ("idle", true), ("blocked", false)] {
        let rig = Rig::new();
        rig.join("lead");
        rig.join("peer");
        rig.lead("lead");
        rig.derive(&["Retrieval meets the bench"]);
        let mut herdr = Fake::idle("lead");
        (herdr.status, herdr.focused) = (status, focused);
        rig.push(&herdr);
        assert!(herdr.sent().is_empty(), "{status}");
        assert!(herdr.calls.load(Ordering::Relaxed) > 0, "herdr was asked");
        assert_eq!(rig.inbox("lead"), (false, false), "{status}: one delivery");
        assert!(rig.hook("lead").contains(CANDIDATE), "{status}");
        assert_eq!(rig.hook("lead"), "");
    }
}

#[test]
fn an_unconfirmed_push_falls_back_to_the_hook_and_is_not_sent_again() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    rig.derive(&["Retrieval meets the bench"]);
    let mut herdr = Fake::idle("lead");
    herdr.confirms = false;
    rig.push(&herdr);
    assert_eq!(herdr.sent().len(), 1);
    assert_eq!(rig.inbox("lead"), (false, false));
    assert!(rig.hook("lead").contains(CANDIDATE));
    herdr.confirms = true;
    rig.push(&herdr);
    assert_eq!(herdr.sent().len(), 1, "once per session and set");
}

#[test]
fn a_hook_stays_silent_while_the_push_is_in_flight() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    rig.derive(&["Retrieval meets the bench"]);
    let seen = Mutex::new(None);
    // `BridgeStore` is shared with the callback; the woken pane's hook runs exactly here.
    let mut herdr = Fake::idle("lead");
    herdr.during_prompt = Some(Box::new(|_| {
        let block = pending(&rig.keep, &rig.db, &rig.room, &rig.origin("lead"), rig.now);
        *seen.lock().unwrap() = Some(block.map(|p| p.block));
    }));
    rig.push(&herdr);
    assert_eq!(seen.lock().unwrap().take(), Some(None));
    assert!(!rig.hook("lead").contains("Derived goals"));
}

/// A mid-turn hook shows a session the item's headline only. A pull hands it the list.
#[test]
fn an_unconfirmed_push_counts_as_told_only_when_the_item_was_pulled() {
    for pulled in [false, true] {
        let rig = Rig::new();
        rig.join("lead");
        rig.join("peer");
        rig.lead("lead");
        rig.derive(&["Retrieval meets the bench"]);
        let mut herdr = Fake::idle("lead");
        herdr.confirms = false;
        herdr.during_prompt = Some(Box::new(|prompt| {
            if pulled {
                let id = crate::bridge::herdr_wake::wake_id(prompt).unwrap();
                rig.db.pull_item("lead", &rig.room, id, 0, rig.now).unwrap();
            } else {
                let (_, id) = rig
                    .db
                    .prepare_mid_turn_push("lead", "turn", rig.now)
                    .unwrap()
                    .expect("the pushed item is pending");
                rig.db
                    .mark_mid_turn_pushed("lead", "turn", &id, None, rig.now)
                    .unwrap();
            }
        }));
        rig.push(&herdr);
        assert_eq!(rig.hook("lead").contains(CANDIDATE), !pulled, "{pulled}");
    }
}

#[test]
fn the_block_stays_under_a_kilobyte_beside_the_brief() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("peer");
    rig.lead("lead");
    let titles = ["A", "B", "C", "D"].map(|letter| letter.repeat(300));
    rig.derive(&titles.each_ref().map(String::as_str));
    let out = rig.hook("lead");
    let block = &out[out.rfind(brief::BRIEF_HEADER).unwrap()..];
    assert!(block.len() <= 1024, "{}", block.len());
    assert!(
        out.len() <= brief::BRIEF_MAX_BYTES + 1 + 1024,
        "{}",
        out.len()
    );
}

#[test]
fn a_codex_window_gets_goals_that_do_not_fit_beside_the_brief_with_its_next_prompt() {
    let rig = Rig::new();
    let me = Origin {
        provider: Provider::Codex,
        ..rig.origin("codex-window")
    };
    store::explicit_join(&rig.db, &rig.room, &me, None, rig.now).unwrap();
    for n in 0..12 {
        rig.join(&format!("peer-{n}-with-a-long-session-name"));
    }
    rig.typed("codex-window", 1.);
    let titles = ["A", "B", "C", "D"].map(|letter| letter.repeat(300));
    rig.derive(&titles.each_ref().map(String::as_str));
    let goals = pending(&rig.keep, &rig.db, &rig.room, &me, rig.now).unwrap();
    let room_left = brief::BRIEF_MAX_BYTES - 1 - goals.block.len();
    let (fits, too_long) = ("x".repeat(room_left), "x".repeat(room_left + 1));
    assert!(goals.fits_beside(None, Provider::Codex));
    assert!(goals.fits_beside(Some(&fits), Provider::Codex));
    assert!(!goals.fits_beside(Some(&too_long), Provider::Codex));
    assert!(goals.fits_beside(Some(&too_long), Provider::Claude));
    let prompt = || {
        let mut out = String::new();
        brief::deliver_prompt(
            &rig.keep,
            &rig.db,
            &rig.room,
            &me,
            (Mode::Interactive, false),
            rig.now,
            |block| {
                out.push_str(block);
                true
            },
        );
        out
    };
    let first = prompt();
    assert!(first.contains(brief::BRIEF_HEADER), "{first}");
    assert!(first.len() <= brief::BRIEF_MAX_BYTES, "{}", first.len());
    // Whichever prompt carries them, the goals arrive once and are not said again.
    let second = prompt();
    let told = [&first, &second].map(|out| out.matches("Derived goals (").count());
    assert_eq!(told.iter().sum::<usize>(), 1, "{first}\n---\n{second}");
    assert_eq!(prompt(), "");
}

#[test]
fn the_pushed_text_does_not_count_as_the_owner_typing() {
    let rig = Rig::new();
    rig.join("lead");
    rig.join("owner");
    rig.lead("lead");
    rig.typed("owner", 30.);
    rig.derive(&["Retrieval meets the bench"]);
    let herdr = Fake::idle("lead");
    rig.push(&herdr);
    let prompt = herdr.sent().pop().expect("one push");
    let before = rig.db.human_window(&rig.room).unwrap();
    let mut out = Vec::new();
    crate::bridge::claude::deliver_on_prompt_at(
        &rig.keep,
        &crate::hooks::HookInput {
            session_id: Some("lead".into()),
            cwd: Some(rig.repo.to_string_lossy().into_owned()),
            prompt: Some(prompt.clone()),
            prompt_id: Some("wake".into()),
            source: Some("user".into()),
            ..Default::default()
        },
        &mut out,
        rig.now + 1.,
    );
    assert_eq!(rig.db.human_window(&rig.room).unwrap(), before);
    let logged: Option<String> = rig
        .db
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT prompt FROM bridge_turns WHERE session='lead' AND key='wake'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(logged, None, "not in the prompt log the dreamer reads");
    assert!(!String::from_utf8(out).unwrap().contains(CANDIDATE));
}

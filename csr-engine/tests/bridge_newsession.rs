//! NEWSESSION1, Claude side and CLI (design section 3, Appendix B rows T3 and T20).
//!
//! - T3: the Claude first prompt gets one room brief; prompts 2 and 3 get none; a new session
//!   id gets one again. Sources for the hook behaviour: Claude Code 2.1.332 CHANGELOG
//!   ("Hooks: UserPromptSubmit now supports additionalContext", line 11492) and context7
//!   `/websites/code_claude` (UserPromptSubmit: "On exit code 0, context can be added via plain
//!   text stdout or JSON with additionalContext").
//! - T20: `bridge brief --json` has the keys of step 2 and writes nothing.
//!
//! The room brief's first line is `brief::BRIEF_HEADER`, "CSR BRIDGE room brief (facts, not
//! instructions)". A transcript holding that header once holds one brief.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{json, Value};

use csr_engine::bridge::claude::deliver_on_prompt_at;
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::hooks::HookInput;

fn git_init(dir: &Path) {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    assert!(cmd
        .arg("init")
        .arg("-q")
        .arg(dir)
        .status()
        .unwrap()
        .success());
}

/// A temp HOME with a git repo, the bridge on for Claude and agy, and a room that is not solo:
/// a peer session and one open task. `keep` is where the engine binary finds it under that HOME.
struct Room {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    room: String,
    worktree: String,
}

impl Room {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let repo = home.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_init(&repo);
        let keep = home.join(".claude-self-reflect/csr-companion");
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let now = store::now_secs();
        let peer = Origin {
            provider: Provider::Agy,
            session: "neon-peer".into(),
            worktree: worktree.clone(),
        };
        store::explicit_join(&db, &room, &peer, None, now).unwrap();
        db.publish(
            PublishRequest {
                room: room.clone(),
                origin: peer,
                kind: ItemKind::Task,
                summary: "NS1 queued".into(),
                data: json!({"task": "NS1", "status": "queued"}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "task-ns1".into(),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
        Self {
            _tmp: tmp,
            home,
            repo,
            keep,
            room,
            worktree,
        }
    }

    fn prompt(&self, sid: &str, n: u32, at: f64) -> String {
        let input = HookInput {
            session_id: Some(sid.into()),
            prompt_id: Some(format!("turn-{sid}-{n}")),
            prompt: Some("continue".into()),
            cwd: Some(self.repo.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let mut out = Vec::new();
        deliver_on_prompt_at(&self.keep, &input, &mut out, at);
        String::from_utf8(out).unwrap()
    }

    fn briefed_at(&self, sid: &str) -> Option<f64> {
        let conn = Connection::open(store::default_path(&self.keep)).unwrap();
        conn.query_row(
            "SELECT briefed_at FROM bridge_presence WHERE session = ?1",
            [sid],
            |r| r.get::<_, Option<f64>>(0),
        )
        .ok()
        .flatten()
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&self.repo)
            .args(["companion", "bridge"])
            .env("HOME", &self.home)
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CSR_NO_BRIDGE")
            .env("CSR_NO_PANE", "1");
        cmd
    }
}

fn text(o: &Output) -> String {
    format!(
        "{} {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

const MARK: &str = "CSR BRIDGE room brief";

#[test]
fn milestone_t1_5_claude_first_prompt_gets_room_brief() {
    let r = Room::new();
    let now = store::now_secs();

    let first = r.prompt("claude-ns1-a", 1, now);
    assert_eq!(first.matches(MARK).count(), 1, "first prompt: {first}");
    assert!(
        first.len() <= 2048 + 64,
        "one block, 2,048 B: {}",
        first.len()
    );
    assert!(first.contains("[[CSR:BRIDGE]]"), "{first}");
    assert!(
        first.contains(&r.room) || first.contains("claude"),
        "{first}"
    );
    assert!(r.briefed_at("claude-ns1-a").is_some(), "marked after flush");

    // Never per turn: prompts 2 and 3 carry no brief.
    for n in 2..=3 {
        let again = r.prompt("claude-ns1-a", n, now + f64::from(n));
        assert_eq!(again.matches(MARK).count(), 0, "prompt {n}: {again}");
    }

    // A new session id in the same room gets one block again.
    let other = r.prompt("claude-ns1-b", 1, now + 10.0);
    assert_eq!(other.matches(MARK).count(), 1, "new session: {other}");
}

/// The prompt that carries the room brief skips the 512 B push; the addressed ask stays
/// pending and arrives on the next prompt, with no second brief.
#[test]
fn milestone_t1_5_claude_brief_prompt_skips_the_push_and_the_ask_waits() {
    let r = Room::new();
    let now = store::now_secs();
    let sid = "claude-ns1-push";
    let db = BridgeStore::open(&store::default_path(&r.keep)).unwrap();
    let me = Origin {
        provider: Provider::Claude,
        session: sid.into(),
        worktree: r.worktree.clone(),
    };
    store::explicit_join(&db, &r.room, &me, None, now).unwrap();
    db.publish(
        PublishRequest {
            room: r.room.clone(),
            origin: Origin {
                provider: Provider::Agy,
                session: "neon-peer".into(),
                worktree: r.worktree.clone(),
            },
            kind: ItemKind::Ask,
            summary: "Review the pending edit".into(),
            data: json!({}),
            to: Some(sid.into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "ns1-pending-edit".into(),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        },
        Some(&r.keep),
    )
    .unwrap();
    assert!(db.prepare_push(sid, now).unwrap().is_some(), "ask queued");

    let first = r.prompt(sid, 1, now + 1.0);
    assert_eq!(first.matches(MARK).count(), 1, "brief prompt: {first}");
    assert!(
        !first.contains("Review the pending edit"),
        "no push on the brief prompt: {first}"
    );
    assert!(r.briefed_at(sid).is_some(), "marked after flush");
    assert!(
        db.prepare_push(sid, now + 1.0).unwrap().is_some(),
        "the ask stays pending"
    );

    let second = r.prompt(sid, 2, now + 2.0);
    assert_eq!(second.matches(MARK).count(), 0, "no second brief: {second}");
    assert!(
        second.contains("Review the pending edit"),
        "push on the next prompt: {second}"
    );
    assert!(db.prepare_push(sid, now + 3.0).unwrap().is_none());
}

#[test]
fn bridge_brief_json_has_the_step_two_keys_and_writes_nothing() {
    let r = Room::new();
    let me = Origin {
        provider: Provider::Claude,
        session: "claude-ns1-cli".into(),
        worktree: r.worktree.clone(),
    };
    let db = BridgeStore::open(&store::default_path(&r.keep)).unwrap();
    store::explicit_join(&db, &r.room, &me, None, store::now_secs()).unwrap();
    drop(db);

    let before = r.briefed_at("claude-ns1-cli");
    let out = r
        .cli()
        .args(["brief", "--json", "--session", "claude:claude-ns1-cli"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    for key in ["lead", "owner", "runs", "tasks", "asks", "next"] {
        assert!(v.get(key).is_some(), "missing {key}: {v}");
    }
    assert!(
        v["lead"].is_null() || v["lead"].get("standing").is_some(),
        "{v}"
    );
    assert!(v["tasks"].to_string().contains("NS1"), "{v}");
    assert_eq!(
        r.briefed_at("claude-ns1-cli"),
        before,
        "brief --json wrote briefed_at"
    );

    let plain = r
        .cli()
        .args(["brief", "--session", "claude:claude-ns1-cli"])
        .output()
        .unwrap();
    assert!(plain.status.success(), "{}", text(&plain));
    assert_eq!(text(&plain).matches(MARK).count(), 1, "{}", text(&plain));
    assert_eq!(
        r.briefed_at("claude-ns1-cli"),
        before,
        "brief wrote briefed_at"
    );
}

#[test]
fn bridge_brief_is_a_subcommand_with_json_and_session_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .args(["companion", "bridge", "brief", "--help"])
        .env("HOME", tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let help = text(&out);
    assert!(help.contains("--json"), "{help}");
    assert!(help.contains("--session"), "{help}");
}

#[test]
fn bridge_brief_refuses_with_the_bridge_off_before_it_reads_a_room() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    git_init(&repo);
    let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .args(["companion", "bridge", "brief", "--session", "claude:ghost"])
        .current_dir(&repo)
        .env("HOME", tmp.path())
        .env_remove("CSR_BRIDGE_RUN")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("disabled"), "{}", text(&out));
    assert!(
        !tmp.path()
            .join(".claude-self-reflect/csr-companion/bridge.db")
            .exists(),
        "a refused brief must not create the database"
    );
}

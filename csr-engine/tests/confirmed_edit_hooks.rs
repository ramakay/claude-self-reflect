//! Synthetic host payloads through the real hook CLI, graph drain and git receipts.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use csr_engine::{
    dream::run_dream, engine::Engine, extraction::graph_drain::extract_all_snapshots_in,
};
use rusqlite::Connection;
use serde_json::{json, Value};

const BEFORE: &str = "fn removed() -> i32 { 1 }\nfn kept() -> i32 { 7 }\n";
const AFTER: &str = "fn kept() -> i32 { 7 }\n";
const LATER: &str = "fn kept() -> i32 { 8 }\n";
const MOVED: &str = "fn moved() -> i32 { 9 }\n";

struct Fixture {
    home: PathBuf,
    repo: PathBuf,
    rollout: PathBuf,
    db: PathBuf,
    engine: Engine,
}

impl Fixture {
    fn new(root: &Path) -> Self {
        let home = root.join("home");
        let repo = root.join("edits-repo");
        let dir = home.join(".claude-self-reflect");
        let db = dir.join("csr-engine.db");
        let sessions = home.join(".codex/sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&sessions).unwrap();
        let engine = Engine::new_import_only(&db, &home.join("empty-projects")).unwrap();
        let fixture = Self {
            home,
            repo,
            rollout: sessions.join("rollout-synthetic-codex-session.jsonl"),
            db,
            engine,
        };
        fixture.git(&["init", "--quiet"]);
        fixture
    }

    fn git(&self, args: &[&str]) -> String {
        let mut git = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        let result = git
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&self.repo)
            .args([
                "-c",
                "user.name=CSR Edit Fixture",
                "-c",
                "user.email=fixture@csr.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn hook(&self, vendor: &str, event: &str, payload: &Value, bridge_killed: bool) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .env("HOME", &self.home)
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("CSR_NO_BRIDGE", if bridge_killed { "1" } else { "0" })
            .current_dir(&self.repo)
            .args(["companion", "bridge", "hook", vendor, event])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), payload).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            result.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        if vendor == "agy" {
            assert_eq!(
                serde_json::from_slice::<Value>(&result.stdout).unwrap(),
                json!({})
            );
        } else {
            assert!(result.stdout.is_empty());
        }
    }

    fn local_hook(&self, vendor: &str, payload: &Value) {
        self.hook(vendor, "post-tool-use-local", payload, true);
    }

    fn agy(&self, id: &str, tool: &str, args: Value, result: &str, error: &str) -> Value {
        json!({
            "hookEventName": "PostToolUse",
            "conversationId": "agy-session", "rootConversationId": "agy-session",
            "cwd": self.repo, "workspacePaths": [self.repo], "stepIdx": 3,
            "toolCall": {"id": id, "name": tool, "args": args},
            "result": result, "error": error,
        })
    }

    fn completed(&self, turn: &str, status: &str, changes: Value) {
        let completed_at = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
        let record = json!({
            "type": "event_msg",
            "payload": {"type": "item_completed", "thread_id": "codex-session",
                        "turn_id": turn, "completed_at_ms": completed_at,
                        "item": {"type": "FileChange", "id": "edit",
                        "status": status, "changes": changes}}
        });
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.rollout)
            .unwrap();
        writeln!(file, "{record}").unwrap();
    }

    fn codex(&self, turn: &str) -> Value {
        json!({
            "hook_event_name": "PostToolUse",
            "session_id": "codex-session", "turn_id": turn,
            "cwd": self.repo, "tool_use_id": "edit", "tool_name": "apply_patch",
            "transcript_path": self.rollout,
            "tool_input": {"command": "*** Begin Patch\n*** Update File: main.rs\n*** End Patch"},
            "tool_response": "Exit code: 0\nWall time: 0 seconds\nOutput:\nSuccess. Updated the following files:\nM main.rs\n"
        })
    }

    fn snapshots(&self) -> Vec<(String, String, String)> {
        let db = Connection::open(&self.db).unwrap();
        let mut query = db
            .prepare("SELECT file, conv_id, content FROM code_graph_snapshots ORDER BY file")
            .unwrap();
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn drain(&self) {
        let outcome = extract_all_snapshots_in(self.engine.storage()).unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(self.snapshots().is_empty());
    }

    fn witness_id(&self, file: &Path, oid: &str, symbol: &str) -> i64 {
        self.engine
            .storage()
            .witnesses_for_file("edits-repo", file.to_str().unwrap())
            .unwrap()
            .into_iter()
            .find(|row| row.at_oid.as_deref() == Some(oid) && row.symbol.as_deref() == Some(symbol))
            .unwrap()
            .id
    }
}

#[test]
fn confirmed_vendor_edits_feed_the_git_check_across_commits_with_bridge_off() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let f = Fixture::new(&root);
    let main = f.repo.join("main.rs");
    let src = f.repo.join("old.rs");
    let dst = f.repo.join("new.rs");
    let deleted = f.repo.join("deleted.rs");
    let added = f.repo.join("added.rs");
    fs::write(&main, BEFORE).unwrap();
    fs::write(&src, MOVED).unwrap();
    fs::write(&deleted, "fn deleted() {}\n").unwrap();
    let agy_write = f.agy(
        "write",
        "write_file",
        json!({"Path": main, "Content": BEFORE, "Overwrite": true}),
        "Created file.",
        "",
    );
    f.hook("agy", "post-tool-use", &agy_write, true);
    assert!(f.snapshots().is_empty());
    f.local_hook("agy", &agy_write);
    f.local_hook("agy", &agy_write);
    assert_eq!(
        f.snapshots(),
        [(
            main.display().to_string(),
            "agy:agy-session".into(),
            BEFORE.into()
        )]
    );
    f.drain();
    f.local_hook("agy", &agy_write);
    assert!(
        f.snapshots().is_empty(),
        "a replay after draining is still a duplicate"
    );
    let c1 = f.commit("add functions");
    run_dream(&f.engine, None, false).unwrap();
    let removed_witness = f.witness_id(&main, &c1, "removed");
    // The git check requires two distinct witnesses before judging an anchor.
    fs::write(f.repo.join("independent.rs"), "fn independent() {}\n").unwrap();
    let unchanged = f.commit("add an independent function");
    run_dream(&f.engine, None, false).unwrap();
    f.witness_id(&main, &unchanged, "removed");

    fs::write(&main, AFTER).unwrap();
    fs::rename(&src, &dst).unwrap();
    fs::remove_file(&deleted).unwrap();
    fs::write(&added, "fn added() {}\n").unwrap();
    let outside = root.join("external.rs");
    fs::write(&outside, "fn external() {}\n").unwrap();
    let link = f.repo.join("link.rs");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let changes = json!({
        "main.rs": {"type": "update", "unified_diff": "@@ -1,2 +1 @@\n-fn removed() -> i32 { 1 }\n fn kept() -> i32 { 7 }\n"},
        "old.rs": {"type": "update", "move_path": "new.rs", "unified_diff": ""},
        "deleted.rs": {"type": "delete", "content": "fn deleted() {}\n"},
        "added.rs": {"type": "add", "content": "fn added() {}\n"},
        (outside.to_str().unwrap()): {"type": "add", "content": "fn external() {}\n"},
        "link.rs": {"type": "add", "content": "fn external() {}\n"},
    });
    f.completed("failed-turn", "failed", changes.clone());
    f.local_hook("codex", &f.codex("failed-turn"));
    f.local_hook("codex", &f.codex("wrong-turn"));
    f.completed("turn-2", "completed", changes);
    let mut failed = f.codex("turn-2");
    failed["tool_response"] = json!("Exit code: 1\nSuccess. Updated the following files:");
    f.local_hook("codex", &failed);
    f.hook("codex", "post-tool-use", &f.codex("turn-2"), true);
    assert!(f.snapshots().is_empty());
    f.local_hook("codex", &f.codex("turn-2"));
    f.local_hook("codex", &f.codex("turn-2"));
    let contents: Vec<_> = f
        .snapshots()
        .into_iter()
        .map(|(path, conv, text)| {
            assert_eq!(conv, "codex:codex-session");
            (
                Path::new(&path)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
                text,
            )
        })
        .collect();
    assert_eq!(
        contents,
        [
            ("added.rs".into(), "fn added() {}\n".into()),
            ("deleted.rs".into(), String::new()),
            ("main.rs".into(), AFTER.into()),
            ("new.rs".into(), MOVED.into()),
            ("old.rs".into(), String::new()),
        ]
    );
    f.drain();
    f.local_hook("codex", &f.codex("turn-2"));
    assert!(f.snapshots().is_empty());
    let c2 = f.commit("remove function and edit other paths");
    run_dream(&f.engine, None, false).unwrap();
    let kept_witness = f.witness_id(&main, &c2, "kept");

    fs::write(&main, LATER).unwrap();
    let agy_args = json!({"Path": main, "Target": AFTER, "Replacement": LATER});
    let result = "Made 1 replacement in main.rs starting at line 1 (+1/-1 lines).";
    f.local_hook(
        "agy",
        &f.agy("edit", "edit_file", agy_args.clone(), result, "failed"),
    );
    f.local_hook(
        "agy",
        &f.agy(
            "outside",
            "write_file",
            json!({"Path": outside, "Content": "fn external() {}\n"}),
            "Created file.",
            "",
        ),
    );
    assert!(f.snapshots().is_empty());
    f.local_hook("agy", &f.agy("edit", "edit_file", agy_args, result, ""));
    assert_eq!(
        f.snapshots(),
        [(
            main.display().to_string(),
            "agy:agy-session".into(),
            LATER.into()
        )]
    );
    f.drain();
    let c3 = f.commit("edit remaining function");
    run_dream(&f.engine, None, false).unwrap();
    for (witness, expected) in [(removed_witness, c2.as_str()), (kept_witness, c3.as_str())] {
        let result = f
            .engine
            .storage()
            .latest_witness_verdict(witness)
            .unwrap()
            .unwrap();
        assert_eq!(result.receipt_oid.as_deref(), Some(expected));
    }

    // Codex call IDs may repeat on distinct turns. The old record cannot
    // replay, but an independently completed turn with that call ID can.
    let extra = f.repo.join("again.rs");
    fs::write(&extra, "fn again() {}\n").unwrap();
    f.completed(
        "turn-4",
        "completed",
        json!({"again.rs": {"type": "add", "content": "fn again() {}\n"}}),
    );
    f.local_hook("codex", &f.codex("turn-4"));
    assert_eq!(f.snapshots().len(), 1);
    assert!(!f
        .home
        .join(".claude-self-reflect/csr-companion/bridge.db")
        .exists());
}

#[test]
fn legacy_bridge_only_hooks_do_not_capture_edits_with_bridge_on() {
    let temp = tempfile::tempdir().unwrap();
    let f = Fixture::new(&temp.path().canonicalize().unwrap());
    let keep = f.home.join(".claude-self-reflect/csr-companion");
    fs::create_dir_all(&keep).unwrap();
    fs::write(
        keep.join("bridge.json"),
        r#"{"on":true,"vendors":["codex","agy"]}"#,
    )
    .unwrap();
    let main = f.repo.join("main.rs");
    fs::write(&main, BEFORE).unwrap();
    let agy = f.agy(
        "write",
        "write_file",
        json!({"Path": main, "Content": BEFORE, "Overwrite": true}),
        "Created file.",
        "",
    );
    f.completed(
        "turn-1",
        "completed",
        json!({"main.rs": {"type": "add", "content": BEFORE}}),
    );
    f.hook("agy", "post-tool-use", &agy, false);
    f.hook("codex", "post-tool-use", &f.codex("turn-1"), false);
    assert!(f.snapshots().is_empty());

    f.hook("agy", "post-tool-use-local", &agy, false);
    f.hook("codex", "post-tool-use-local", &f.codex("turn-1"), false);
    let mut captures: Vec<_> = f.snapshots().into_iter().map(|(_, conv, _)| conv).collect();
    captures.sort();
    assert_eq!(captures, ["agy:agy-session", "codex:codex-session"]);
}

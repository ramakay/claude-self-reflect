//! An edit whose hook could not file it in time (git late, a database in use) is still told to
//! the room, once. One test for each vendor's way in; the spool's own rules are in
//! `edit_spool_tests.rs`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::agy::{AgyHookInput, AgyToolCall};
use super::claude::{deliver_on_prompt_at, on_post_tool_use_at};
use super::item::{Origin, Provider};
use super::scope::{self, room_deadline, RoomBudgetForTest};
use super::store::{self, BridgeStore};
use super::{agy, codex};
use crate::hooks::HookInput;

pub(super) const LATE: Duration = Duration::ZERO;
/// Long enough for a git on a busy test host.
pub(super) const PATIENT: Duration = Duration::from_secs(60);
pub(super) const WRITER: &str = "writer-session";
pub(super) const PEER: &str = "peer-session";

pub(super) struct Rig {
    pub tmp: tempfile::TempDir,
    pub keep: PathBuf,
    pub repo: PathBuf,
    pub room: String,
    pub worktree: String,
    pub store: BridgeStore,
    pub now: f64,
}

pub(super) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Rig {
    /// A repository, the Bridge on for all three vendors, and one peer in its room.
    pub(super) fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let keep = root.join("data/csr-companion");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        scope::tests::init_git_repo(&repo);
        let everyone = [Provider::Claude, Provider::Codex, Provider::Agy];
        scope::set_enabled(&keep, true, "test", &everyone).unwrap();
        let (room, worktree) = scope::resolve_room(&repo, room_deadline(PATIENT)).unwrap();
        let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let rig = Self {
            tmp,
            keep,
            repo,
            room,
            worktree,
            store,
            now: store::now_secs().floor(),
        };
        rig.join(Provider::Claude, PEER);
        rig
    }

    pub(super) fn join(&self, provider: Provider, session: &str) {
        let origin = Origin {
            provider,
            session: session.into(),
            worktree: self.worktree.clone(),
        };
        store::explicit_join(&self.store, &self.room, &origin, None, self.now).unwrap();
    }

    /// A folder of the repository that this process has not asked git about.
    pub(super) fn folder(&self, name: &str) -> PathBuf {
        let folder = self.repo.join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// The summaries of the notes in the room, oldest first.
    pub(super) fn notes(&self) -> Vec<String> {
        self.store
            .with_conn(|conn| {
                let mut query =
                    conn.prepare("SELECT summary FROM bridge_items WHERE room = ?1 ORDER BY seq")?;
                let rows = query.query_map([&self.room], |row| row.get(0))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    }

    pub(super) fn body(&self, summary: &str) -> Option<String> {
        self.store
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT (SELECT text FROM bridge_bodies WHERE item_id = i.id)
                     FROM bridge_items i WHERE summary = ?1",
                    [summary],
                    |row| row.get(0),
                )?)
            })
            .unwrap()
    }

    pub(super) fn wrote(&self, cwd: &Path, name: &str) -> (HookInput, [String; 1]) {
        let file = cwd.join(name);
        fs::write(&file, name).unwrap();
        let input = HookInput {
            session_id: Some(WRITER.into()),
            cwd: Some(text(cwd)),
            tool_name: Some("Write".into()),
            tool_input: Some(json!({"file_path": text(&file), "content": name})),
            ..Default::default()
        };
        (input, [text(&file)])
    }

    /// Claude Code's hook for one written file, `after` seconds into the test.
    pub(super) fn claude(&self, cwd: &Path, name: &str, after: f64) -> usize {
        let (input, files) = self.wrote(cwd, name);
        on_post_tool_use_at(&self.keep, &input, &files, self.now + after)
    }

    pub(super) fn prompt(&self, session: &str, cwd: &Path, after: f64) -> String {
        let input = HookInput {
            session_id: Some(session.into()),
            cwd: Some(text(cwd)),
            prompt: Some("go on".into()),
            ..Default::default()
        };
        let mut out = Vec::new();
        deliver_on_prompt_at(&self.keep, &input, &mut out, self.now + after);
        String::from_utf8(out).unwrap()
    }
}

#[test]
fn claude_an_edit_git_was_late_for_becomes_a_note_with_the_next_edit() {
    let rig = Rig::new();
    let late = rig.folder("late");
    {
        let _git = RoomBudgetForTest::set(LATE);
        assert_eq!(rig.claude(&late, "one.txt", 1.), 0);
    }
    let _git = RoomBudgetForTest::set(PATIENT);
    assert_eq!(rig.claude(&late, "two.txt", 2.), 1);
    let both = ["Wrote late/one.txt", "Wrote late/two.txt"];
    assert_eq!(rig.notes(), both);
    assert_eq!(rig.body(both[0]).as_deref(), Some("one.txt"));

    rig.prompt(WRITER, &late, 3.);
    rig.claude(&late, "three.txt", 4.);
    assert_eq!(rig.notes().len(), 3, "nothing is told twice");
}

#[test]
fn a_peers_next_prompt_files_the_edit_that_git_was_late_for() {
    let rig = Rig::new();
    rig.join(Provider::Claude, WRITER);
    let late = rig.folder("late");
    {
        let _git = RoomBudgetForTest::set(LATE);
        rig.claude(&late, "one.txt", 1.);
    }
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.prompt(PEER, &rig.repo, 2.);
    assert_eq!(rig.notes(), ["Wrote late/one.txt"]);
}

#[test]
fn claude_subagent_an_edit_git_was_late_for_becomes_the_parents_note() {
    let rig = Rig::new();
    rig.join(Provider::Claude, WRITER);
    let late = rig.folder("late");
    let edit = |name: &str, after: f64| {
        let (mut input, files) = rig.wrote(&late, name);
        input.agent_id = Some("a3daa76adf8355710".into());
        input.agent_type = Some("general-purpose".into());
        on_post_tool_use_at(&rig.keep, &input, &files, rig.now + after)
    };
    {
        let _git = RoomBudgetForTest::set(LATE);
        assert_eq!(edit("one.txt", 1.), 0);
    }
    let _git = RoomBudgetForTest::set(PATIENT);
    assert_eq!(edit("two.txt", 2.), 1);
    assert_eq!(rig.notes(), ["Wrote late/one.txt", "Wrote late/two.txt"]);
    let children: i64 = rig
        .store
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM bridge_items
                 WHERE origin_session = ?1 AND json_extract(data, '$.agent.id') = ?2",
                [WRITER, "a3daa76adf8355710"],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(children, 2, "both notes name the subagent");
}

fn agy_call(rig: &Rig, cwd: &Path, call: AgyToolCall, after: f64) {
    let input = AgyHookInput {
        conversation_id: Some(WRITER.into()),
        cwd: Some(text(cwd)),
        tool_call: Some(call),
        ..Default::default()
    };
    let mut out = Vec::new();
    agy::handle_hook_at(
        &rig.keep,
        "post-tool-use",
        &input,
        &mut out,
        rig.now + after,
    )
    .unwrap();
    assert_eq!(out, b"{}\n");
}

fn agy_tool(id: &str, name: &str, args: Value) -> AgyToolCall {
    AgyToolCall {
        id: Some(id.into()),
        name: Some(name.into()),
        args: Some(args),
    }
}

#[test]
fn agy_edits_git_was_late_for_become_notes_with_the_next_tool() {
    let rig = Rig::new();
    let late = rig.folder("late");
    let write = agy_tool(
        "call-1",
        "write_file",
        json!({"Path": text(&late.join("one.txt")), "Content": "one\n"}),
    );
    let edit = agy_tool(
        "call-2",
        "edit_file",
        json!({"Path": text(&late.join("two.txt")), "Target": "old", "Replacement": "new"}),
    );
    let shell = agy_tool(
        "call-3",
        "run_command",
        json!({"CommandLine": "echo hi > three.txt"}),
    );
    {
        let _git = RoomBudgetForTest::set(LATE);
        for (n, call) in [&write, &edit, &shell].into_iter().enumerate() {
            agy_call(&rig, &late, call.clone(), 1. + n as f64);
        }
        assert!(rig.notes().is_empty());
    }
    let _git = RoomBudgetForTest::set(PATIENT);
    // Both agy hooks can report one call. Its id keeps it to one note.
    agy_call(&rig, &late, write, 5.);
    let notes = [
        "Wrote late/one.txt",
        "Edited late/two.txt",
        "Edited late/three.txt",
    ];
    assert_eq!(rig.notes(), notes);
    assert_eq!(rig.body(notes[0]).as_deref(), Some("one"));
    assert!(rig.body(notes[1]).unwrap().contains("-old\n+new"));
    assert_eq!(rig.body(notes[2]), None);
}

fn rollout(rig: &Rig, cwd: &Path) -> (PathBuf, PathBuf) {
    let home = rig.tmp.path().join("codex-home");
    let sessions = home.join("sessions/2026/12/25");
    fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join(format!("rollout-2026-12-25-{WRITER}.jsonl"));
    let head = json!({"type": "session_meta", "payload": {
        "id": WRITER, "cwd": text(cwd), "cli_version": "0.172.0", "source": "cli"}});
    fs::write(&file, format!("{head}\n")).unwrap();
    (home, file)
}

fn codex_change(file: &Path, id: &str, path: &Path) {
    let change = json!({"type": "event_msg", "payload": {
        "type": "item_completed", "turn_id": "turn-1",
        "item": {"type": "FileChange", "id": id, "status": "completed", "changes": {
            text(path): {"type": "add", "content": "one\n"}}}}});
    let mut file = fs::OpenOptions::new().append(true).open(file).unwrap();
    writeln!(file, "{change}").unwrap();
}

#[test]
fn codex_the_reader_waits_at_an_edit_git_was_late_for() {
    let rig = Rig::new();
    let late = rig.folder("late");
    let (home, file) = rollout(&rig, &late);
    codex_change(&file, "change-1", &late.join("one.txt"));
    {
        let _git = RoomBudgetForTest::set(LATE);
        assert_eq!(codex::tail_once(&rig.keep, &home, rig.now + 1.).unwrap(), 0);
    }
    let _git = RoomBudgetForTest::set(PATIENT);
    codex_change(&file, "change-2", &late.join("two.txt"));
    assert_eq!(codex::tail_once(&rig.keep, &home, rig.now + 2.).unwrap(), 2);
    assert_eq!(rig.notes(), ["Edited late/one.txt", "Edited late/two.txt"]);
    assert_eq!(codex::tail_once(&rig.keep, &home, rig.now + 3.).unwrap(), 0);
    assert_eq!(rig.notes().len(), 2, "nothing is told twice");
}

#[test]
fn codex_the_reader_waits_where_the_thread_moved_to_a_folder_git_was_late_for() {
    let rig = Rig::new();
    let _patient = RoomBudgetForTest::set(PATIENT);
    let (home, file) = rollout(&rig, &rig.repo);
    codex_change(&file, "change-1", &rig.repo.join("one.txt"));
    let late = rig.folder("late");
    let moved = json!({"type": "turn_context", "payload": {
        "turn_id": "turn-1", "cwd": text(&late)}});
    let mut lines = fs::OpenOptions::new().append(true).open(&file).unwrap();
    writeln!(lines, "{moved}").unwrap();
    codex_change(&file, "change-2", &late.join("two.txt"));
    {
        let _git = RoomBudgetForTest::set(LATE);
        assert_eq!(codex::tail_once(&rig.keep, &home, rig.now + 1.).unwrap(), 1);
        assert_eq!(rig.notes(), ["Edited one.txt"]);
    }
    assert_eq!(codex::tail_once(&rig.keep, &home, rig.now + 2.).unwrap(), 1);
    assert_eq!(rig.notes(), ["Edited one.txt", "Edited late/two.txt"]);
}

#[test]
fn a_codex_edit_made_before_a_late_session_is_in_the_room_is_a_note() {
    let rig = Rig::new();
    rig.store
        .with_conn(|conn| Ok(conn.execute("DELETE FROM bridge_sessions", [])?))
        .unwrap();
    let late = rig.folder("late");
    {
        let _git = RoomBudgetForTest::set(LATE);
        rig.prompt("latecomer-session", &late, 1.);
    }
    let _git = RoomBudgetForTest::set(PATIENT);
    let (home, file) = rollout(&rig, &rig.repo);
    codex_change(&file, "change-1", &rig.repo.join("one.txt"));
    let reply = json!({"type": "event_msg", "payload": {
        "type": "item_completed", "turn_id": "turn-1",
        "item": {"type": "AgentMessage", "id": "reply-1", "content": "The change is ready."}}});
    let mut lines = fs::OpenOptions::new().append(true).open(&file).unwrap();
    writeln!(lines, "{reply}").unwrap();
    assert_eq!(codex::tail_once(&rig.keep, &home, rig.now + 2.).unwrap(), 1);
    assert_eq!(rig.notes(), ["Edited one.txt"], "and not the reply");
}

/// Another process writes to bridge.db for longer than a hook waits (10 ms).
fn while_the_database_is_in_use(rig: &Rig, hook: impl FnOnce()) {
    let other = rusqlite::Connection::open(rig.store.path()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    hook();
    other.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn a_claude_edit_made_while_the_bridge_database_is_in_use_becomes_a_note() {
    let rig = Rig::new();
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.join(Provider::Claude, WRITER);
    while_the_database_is_in_use(&rig, || {
        rig.claude(&rig.repo, "one.txt", 1.);
    });
    assert!(rig.notes().is_empty());
    rig.prompt(PEER, &rig.repo, 2.);
    assert_eq!(rig.notes(), ["Wrote one.txt"]);
}

#[test]
fn an_agy_edit_made_while_the_bridge_database_is_in_use_becomes_a_note() {
    let rig = Rig::new();
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.join(Provider::Agy, WRITER);
    while_the_database_is_in_use(&rig, || {
        let write = agy_tool(
            "call-1",
            "write_file",
            json!({"Path": text(&rig.repo.join("one.txt")), "Content": "one\n"}),
        );
        agy_call(&rig, &rig.repo, write, 1.);
    });
    assert!(rig.notes().is_empty());
    rig.prompt(PEER, &rig.repo, 2.);
    assert_eq!(rig.notes(), ["Wrote one.txt"]);
}

#[test]
fn an_edit_made_while_the_main_database_is_in_use_becomes_a_note() {
    let rig = Rig::new();
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.join(Provider::Claude, WRITER);
    let (input, _) = rig.wrote(&rig.repo, "one.txt");
    let main_db = rig.keep.parent().unwrap().join("csr-engine.db");
    crate::hooks::post_tool_use::spool_without_database(&main_db, &input);
    rig.prompt(PEER, &rig.repo, 2.);
    assert_eq!(rig.notes(), ["Wrote one.txt"]);
}

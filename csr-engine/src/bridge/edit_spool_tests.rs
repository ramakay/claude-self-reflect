use serde_json::json;

use super::super::late_edit_tests::{text, Rig, LATE, PATIENT, PEER, WRITER};
use super::super::scope::RoomBudgetForTest;
use super::*;

impl Rig {
    /// Claude Code's edit of `name` in `cwd`, with a git that is late.
    fn late_edit(&self, cwd: &Path, name: &str, after: f64) {
        let _git = RoomBudgetForTest::set(LATE);
        self.claude(cwd, name, after);
        assert!(self.waiting() > 0, "{name} waits");
    }

    fn waiting(&self) -> usize {
        waiting_in(&self.keep.join(DIR)).map_or(0, |files| files.len())
    }

    /// The vendor's process in the oldest record, after putting `other` there.
    fn first_agent(&self, other: Option<(u32, i64)>) -> Option<(u32, i64)> {
        let file = waiting_in(&self.keep.join(DIR)).unwrap().remove(0);
        let Read::Record(mut record) = read(&file) else {
            panic!("no record")
        };
        if other.is_some() {
            record.agent = other;
            let text = serde_json::to_string(&record).unwrap();
            private::write_atomic(&file, &text, &self.keep).unwrap();
        }
        record.agent
    }

    fn background(&self, after: f64) {
        let _git = RoomBudgetForTest::set(PATIENT);
        // Tests do not wait for the pause between two passes.
        for lock in fs::read_dir(&self.keep).unwrap().flatten() {
            let name = lock.file_name();
            if name.to_string_lossy().starts_with("late-edit-reader-") {
                fs::remove_file(lock.path()).unwrap();
            }
        }
        file_pending_at(&self.keep, self.now + after);
    }
}

/// A rig whose writer is in the room.
fn rig() -> Rig {
    let rig = Rig::new();
    rig.join(Provider::Claude, WRITER);
    rig
}

fn git(dir: &Path, args: &[&str]) {
    let mut cmd = std::process::Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&key);
        }
    }
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let done = cmd.arg("-C").arg(dir).args(who).args(args).output();
    assert!(done.unwrap().status.success(), "{args:?}");
}

#[test]
fn without_another_hook_the_background_pass_tells_it_once() {
    let rig = rig();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    rig.background(2.);
    assert_eq!(rig.notes(), ["Wrote late/one.txt"]);
    assert_eq!(rig.body("Wrote late/one.txt").as_deref(), Some("one.txt"));
    assert!(!rig.keep.join(DIR).exists(), "nothing is left behind");
    rig.background(3.);
    assert_eq!(rig.notes().len(), 1);
}

#[test]
fn a_git_late_again_leaves_the_edit_waiting() {
    let rig = rig();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    {
        let _git = RoomBudgetForTest::set(LATE);
        file_pending_at(&rig.keep, rig.now + 2.);
    }
    assert_eq!((rig.notes().len(), rig.waiting()), (0, 1));
    rig.background(3.);
    assert_eq!((rig.notes().len(), rig.waiting()), (1, 0));
}

#[test]
fn a_drainer_that_died_after_the_note_makes_no_second_one() {
    let rig = rig();
    let late = rig.folder("late");
    // A time that JSON's numbers do not give back bit for bit.
    rig.late_edit(&late, "one.txt", 0.123_456_7);
    let file = waiting_in(&rig.keep.join(DIR)).unwrap().remove(0);
    let record = fs::read(&file).unwrap();
    rig.background(2.);
    private::write_atomic(&file, std::str::from_utf8(&record).unwrap(), &rig.keep).unwrap();
    rig.background(3.);
    assert_eq!((rig.notes().len(), rig.waiting()), (1, 0));
}

#[test]
fn a_linked_worktree_tells_the_repositorys_room_with_its_own_path() {
    let rig = rig();
    git(&rig.repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let tree = rig.repo.with_file_name("tree");
    git(
        &rig.repo,
        &["worktree", "add", "-q", &text(&tree), "-b", "x"],
    );
    rig.late_edit(&tree, "one.txt", 1.);
    rig.background(2.);
    assert_eq!(rig.notes(), ["Wrote one.txt"]);
    let from: String = rig
        .store
        .with_conn(|conn| {
            Ok(conn.query_row("SELECT origin_worktree FROM bridge_items", [], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(from, text(&tree));
}

fn all_notes(rig: &Rig) -> i64 {
    rig.store
        .with_conn(
            |conn| Ok(conn.query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))?),
        )
        .unwrap()
}

#[test]
fn a_repository_moved_deleted_or_replaced_since_gets_no_note() {
    for change in ["moved", "deleted", "replaced"] {
        let rig = rig();
        let late = rig.folder("late");
        rig.late_edit(&late, "one.txt", 1.);
        let aside = rig.repo.with_file_name("aside");
        match change {
            "moved" => fs::rename(&rig.repo, &aside).unwrap(),
            "deleted" => fs::remove_dir_all(&rig.repo).unwrap(),
            _ => {
                fs::rename(rig.repo.join(".git"), &aside).unwrap();
                scope::tests::init_git_repo(&rig.repo);
            }
        }
        rig.background(2.);
        assert_eq!((all_notes(&rig), rig.waiting()), (0, 0), "{change}");
    }
}

#[test]
fn a_folder_deleted_since_does_not_cost_the_note() {
    let rig = rig();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    fs::remove_dir_all(&late).unwrap();
    rig.background(2.);
    assert_eq!(rig.notes(), ["Wrote late/one.txt"]);
}

#[test]
fn a_repository_made_inside_the_folder_since_does_not_take_the_note() {
    let rig = rig();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    scope::tests::init_git_repo(&late);
    rig.background(2.);
    assert_eq!(rig.notes(), ["Wrote late/one.txt"]);
    assert_eq!(all_notes(&rig), 1);
}

#[test]
fn a_hook_in_another_repository_leaves_the_edit_waiting() {
    let rig = rig();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    let other = rig.repo.with_file_name("other");
    fs::create_dir(&other).unwrap();
    scope::tests::init_git_repo(&other);
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.prompt("third-session", &other, 2.);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 1));
}

#[test]
fn consent_taken_back_in_between_empties_the_folder_for_good() {
    let everyone = [Provider::Claude, Provider::Codex, Provider::Agy];
    for (on, vendors) in [(false, &everyone[..0]), (true, &everyone[1..])] {
        let rig = rig();
        let late = rig.folder("late");
        rig.late_edit(&late, "one.txt", 1.);
        scope::set_enabled(&rig.keep, on, "test", vendors).unwrap();
        assert_eq!(rig.waiting(), 0);
        scope::set_enabled(&rig.keep, true, "test", &everyone).unwrap();
        rig.background(2.);
        assert_eq!(all_notes(&rig), 0);
    }
    // A switch file changed by hand is seen before anything is told.
    let rig = rig();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    fs::write(rig.keep.join(scope::SWITCH), r#"{"on":false}"#).unwrap();
    rig.background(2.);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 0));
}

#[test]
fn a_session_that_left_in_between_is_not_told_and_one_that_ended_is() {
    for (left, notes) in [(true, 0), (false, 1)] {
        let rig = rig();
        let late = rig.folder("late");
        rig.late_edit(&late, "one.txt", 1.);
        if left {
            rig.store.mark_session_left(WRITER, rig.now + 2.).unwrap();
        } else {
            rig.store
                .with_conn(|conn| {
                    Ok(conn.execute(
                        "UPDATE bridge_sessions SET left_at = 1, reaped = 1 WHERE session = ?1",
                        [WRITER],
                    )?)
                })
                .unwrap();
        }
        rig.background(3.);
        assert_eq!((all_notes(&rig), rig.waiting()), (notes, 0), "left: {left}");
    }
}

#[test]
fn a_session_git_was_always_late_for_is_brought_in_while_its_process_lives() {
    let rig = Rig::new();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    let alive = rig.first_agent(None).expect("this test's own process");

    // The process is gone, or its number went to another one.
    rig.first_agent(Some((alive.0, alive.1 - 1)));
    rig.background(2.);
    assert_eq!((rig.notes().len(), rig.waiting()), (0, 1));
    assert!(rig.store.session_by_id(WRITER).unwrap().is_none());

    rig.first_agent(Some(alive));
    rig.background(3.);
    assert_eq!((rig.notes().len(), rig.waiting()), (1, 0));
    let row = rig.store.session_by_id(WRITER).unwrap().unwrap();
    assert_eq!(
        (row.room, row.worktree),
        (rig.room.clone(), text(&rig.repo))
    );
    assert_eq!(row.agent_pid.zip(row.agent_started_at), Some(alive));
}

#[test]
fn without_a_background_pass_the_sessions_own_next_hook_brings_it_in() {
    let rig = Rig::new();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.prompt(PEER, &rig.repo, 2.);
    assert_eq!((rig.notes().len(), rig.waiting()), (0, 1), "not yet known");
    rig.prompt(WRITER, &late, 3.);
    assert_eq!((rig.notes().len(), rig.waiting()), (1, 0));
}

const LATECOMER: &str = "latecomer-session";

/// The room holds the writer alone, and a third session's first prompt found git late.
fn alone_with_a_latecomer() -> (Rig, PathBuf) {
    let rig = rig();
    rig.store
        .with_conn(|conn| {
            Ok(conn.execute("DELETE FROM bridge_sessions WHERE session = ?1", [PEER])?)
        })
        .unwrap();
    let late = rig.folder("late");
    let _git = RoomBudgetForTest::set(LATE);
    rig.prompt(LATECOMER, &late, 1.);
    assert_eq!(rig.waiting(), 1);
    rig.prompt(LATECOMER, &late, 2.);
    assert_eq!(rig.waiting(), 1, "one for a session");
    drop(_git);
    (rig, late)
}

/// The Stop worker of an independent session files what waits. Its environment says
/// `CSR_BRIDGE_INDEPENDENT=1`, which made the checks refuse the other session, and the refusal
/// dropped that session's edit.
#[test]
fn an_independent_sessions_stop_leaves_another_sessions_waiting_edit_alone() {
    const NAME: &str = "an_independent_sessions_stop_leaves_another_sessions_waiting_edit_alone";
    if !super::super::independent::requested() {
        let test = format!("bridge::edit_spool::tests::{NAME}");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("CSR_BRIDGE_INDEPENDENT", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let failed = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said} {failed}"
        );
        return;
    }
    let rig = Rig::new();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    // The edit was made in a window of its own, without that setting.
    rig.first_agent(scope::agent_process_for_hook(Provider::Claude));
    let stop = HookInput {
        session_id: Some("independent-session".into()),
        cwd: Some(text(&rig.repo)),
        ..Default::default()
    };
    let main_db = rig.keep.parent().unwrap().join("csr-engine.db");
    let _git = RoomBudgetForTest::set(PATIENT);
    claude::on_stop_episode(&main_db, &stop, &rig.repo);
    assert_eq!((rig.notes().len(), rig.waiting()), (0, 1));
    assert!(rig.store.session_by_id(WRITER).unwrap().is_none());
}

/// The same refusal from the other side: the late session's own window is an independent one.
#[test]
fn an_independent_window_that_was_late_keeps_its_edit_for_its_own_hook() {
    let rig = Rig::new();
    let late = rig.folder("late");
    rig.late_edit(&late, "one.txt", 1.);
    let relay = Origin {
        provider: Provider::Claude,
        session: "relay-session".into(),
        worktree: rig.worktree.clone(),
    };
    let window = rig.first_agent(None);
    store::explicit_join_with_mode(&rig.store, &rig.room, &relay, window, rig.now, Some(true))
        .unwrap();
    rig.background(2.);
    assert_eq!((rig.notes().len(), rig.waiting()), (0, 1));
    assert!(rig.store.session_by_id(WRITER).unwrap().is_none());
}

#[test]
fn a_late_session_in_another_repository_holds_no_edit_back() {
    let (rig, _) = alone_with_a_latecomer();
    let other = rig.repo.with_file_name("other");
    fs::create_dir(&other).unwrap();
    scope::tests::init_git_repo(&other);
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.claude(&other, "one.txt", 3.);
    assert_eq!(rig.waiting(), 1, "only the late session's own record");
    // In the late session's repository, also from a linked worktree, the edit does wait.
    git(&rig.repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let tree = rig.repo.with_file_name("tree");
    git(
        &rig.repo,
        &["worktree", "add", "-q", &text(&tree), "-b", "x"],
    );
    rig.claude(&tree, "two.txt", 4.);
    assert_eq!(rig.waiting(), 2);
}

#[test]
fn an_edit_made_before_a_late_session_is_in_the_room_reaches_it() {
    let (rig, late) = alone_with_a_latecomer();
    let _git = RoomBudgetForTest::set(PATIENT);
    assert_eq!(rig.claude(&rig.repo, "one.txt", 3.), 0);
    assert_eq!((rig.notes().len(), rig.waiting()), (0, 2));
    rig.prompt(LATECOMER, &late, 4.);
    assert_eq!(
        (rig.notes(), rig.waiting()),
        (vec!["Wrote one.txt".into()], 0)
    );
    let inbox: i64 = rig
        .store
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM bridge_inbox WHERE recipient = ?1",
                [LATECOMER],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(inbox, 1, "it is for the session that was late");
}

#[test]
fn the_background_pass_brings_a_late_session_in_and_then_tells_it() {
    let (rig, _) = alone_with_a_latecomer();
    {
        let _git = RoomBudgetForTest::set(PATIENT);
        rig.claude(&rig.repo, "one.txt", 3.);
    }
    rig.background(4.);
    assert!(rig.store.session_by_id(LATECOMER).unwrap().is_some());
    assert_eq!((rig.notes().len(), rig.waiting()), (1, 0));
}

#[test]
fn a_late_session_that_never_comes_back_holds_an_edit_ten_minutes() {
    let (rig, _) = alone_with_a_latecomer();
    let (pid, started) = rig.first_agent(None).unwrap();
    rig.first_agent(Some((pid, started - 1)));
    {
        let _git = RoomBudgetForTest::set(PATIENT);
        rig.claude(&rig.repo, "one.txt", 3.);
    }
    rig.background(4.);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 2));
    rig.background(4. + PEER_SECS);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 0));
}

#[test]
fn an_edit_made_alone_leaves_nothing_when_nobody_is_on_the_way() {
    let (rig, _) = alone_with_a_latecomer();
    rig.store
        .mark_session_left(LATECOMER, rig.now + 2.)
        .unwrap();
    let _git = RoomBudgetForTest::set(PATIENT);
    rig.claude(&rig.repo, "one.txt", 3.);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 0), "it left again");
    rig.claude(&rig.repo, "two.txt", 4.);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 0));
}

#[test]
fn alone_in_the_room_an_edit_waits_ten_minutes_for_a_peer() {
    let rig = rig();
    let late = rig.folder("late");
    let peer_is = |away: bool| {
        let left = away.then_some(1.);
        rig.store
            .with_conn(|conn| {
                Ok(conn.execute(
                    "UPDATE bridge_sessions SET left_at = ?1, reaped = ?2 WHERE session = ?3",
                    rusqlite::params![left, away, PEER],
                )?)
            })
            .unwrap();
    };
    peer_is(true);
    rig.late_edit(&late, "one.txt", 1.);
    rig.background(2.);
    assert_eq!((all_notes(&rig), rig.waiting()), (0, 1));
    peer_is(false);
    let shown = {
        let _git = RoomBudgetForTest::set(PATIENT);
        rig.prompt(PEER, &rig.repo, 3.);
        rig.prompt(PEER, &rig.repo, 4.)
    };
    assert_eq!((all_notes(&rig), rig.waiting()), (1, 0), "{shown}");

    peer_is(true);
    rig.late_edit(&late, "two.txt", 5.);
    rig.background(5. + PEER_SECS);
    assert_eq!((all_notes(&rig), rig.waiting()), (1, 0));
}

#[test]
fn the_folder_has_limits() {
    let rig = rig();
    let late = rig.folder("late");
    let _git = RoomBudgetForTest::set(LATE);
    let (mut input, files) = rig.wrote(&late, "big.txt");
    let big = "a line of the file\n".repeat(20_000);
    input.tool_input = Some(json!({"file_path": files[0], "content": big}));
    for n in 0..MAX_RECORDS + 3 {
        let at = rig.now + n as f64;
        claude::on_post_tool_use_at(&rig.keep, &input, &files, at);
    }
    let waiting = waiting_in(&rig.keep.join(DIR)).unwrap();
    assert_eq!(waiting.len(), MAX_RECORDS);
    let record = |path: &PathBuf| match read(path) {
        Read::Record(record) => record,
        _ => panic!("no record"),
    };
    let first = record(&waiting[0]).at();
    assert_eq!(first, rig.now + 3., "the oldest gave way");
    let size = |path: &PathBuf| fs::metadata(path).unwrap().len();
    let bytes: u64 = waiting.iter().map(size).sum();
    assert!(bytes < MAX_BYTES + 1024 * 1024, "{bytes}");
    assert!(size(&waiting[0]) <= 80 * 1024, "the text is cut");
    let last = record(waiting.last().unwrap()).edit;
    assert!(matches!(last, Some(Edit::Claude { input, .. }) if input.tool_input.is_none()));

    rig.background(KEEP_SECS + 600.);
    assert_eq!(
        (all_notes(&rig), rig.waiting()),
        (0, 0),
        "a day later: no news"
    );
}

#[test]
fn a_record_is_private_and_holds_no_secret() {
    use std::os::unix::fs::PermissionsExt;
    let rig = rig();
    let late = rig.folder("late");
    let secret = format!("ghp_{}", "Q9w8E7r6".repeat(5));
    let (mut input, files) = rig.wrote(&late, "one.txt");
    input.tool_input = Some(json!({"file_path": files[0], "content": format!("token {secret}")}));
    {
        let _git = RoomBudgetForTest::set(LATE);
        claude::on_post_tool_use_at(&rig.keep, &input, &files, rig.now);
    }
    let file = waiting_in(&rig.keep.join(DIR)).unwrap().remove(0);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!fs::read_to_string(&file).unwrap().contains(&secret));
}

#[test]
fn a_file_that_is_no_record_is_removed() {
    let rig = rig();
    let dir = rig.keep.join(DIR);
    private::write_atomic(&dir.join("1-claude-x-1-0.json"), "{", &rig.keep).unwrap();
    rig.background(1.);
    assert!(!dir.exists());
}

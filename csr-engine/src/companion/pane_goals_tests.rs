//! A yes in the panel reaches the session. Scratch home, scratch bridge store, fake herdr.
use super::*;
use crate::bridge::{
    goals::delivery,
    item::{Origin, Provider},
    pane_seat::Herdr,
    store::{self, Mode as Typed},
};
use crate::companion::goal_courier::tests::{quiet_for_a_while, until, use_fake};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

const SESSION: &str = "sess-x";

/// One idle Claude pane. A prompt waits for `door`.
#[derive(Default)]
struct Herd {
    prompts: Mutex<Vec<String>>,
    door: Mutex<()>,
    off: AtomicBool,
    asked: AtomicBool,
}
impl Herdr for Herd {
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn sockets(&self) -> Vec<PathBuf> {
        vec![PathBuf::from("/fake/herdr.sock")]
    }
    fn run(&self, _: &std::path::Path, args: &[&str]) -> Option<String> {
        self.asked.store(true, Ordering::SeqCst);
        let agent = json!({"agent":"claude","agent_status":"idle","focused":false,
            "pane_id":"w1:p1","terminal_id":"term1",
            "agent_session":{"agent":"claude","source":"herdr:claude","kind":"id","value":SESSION}});
        let result = match args {
            ["agent", "read", ..] => return Some(crate::bridge::pane_seat::EMPTY_PROMPT.into()),
            ["agent", "list"] => json!({"agents":[agent],"type":"agent_list"}),
            ["agent", "get", _] => json!({"agent":agent,"type":"agent_info"}),
            ["agent", "prompt", _, text] => {
                self.prompts.lock().unwrap().push((*text).to_owned());
                drop(self.door.lock());
                json!({"agent":agent,"type":"agent_prompted"})
            }
            _ => return None,
        };
        Some(json!({ "result": result }).to_string())
    }
}

struct Desk {
    _home: tempfile::TempDir,
    pane: Pane,
    db: BridgeStore,
    room: String,
    herd: Arc<Herd>,
}
impl Desk {
    /// A panel over `goals` that wait for a yes, in a room where the owner typed in `SESSION`.
    fn new(goals: &[&str]) -> Self {
        let (home, mut pane) = super::super::tests::quiet_pane();
        let mut git = std::process::Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        let made = git.args(["init", "-q"]).arg(&pane.root).status().unwrap();
        assert!(made.success());
        let keep = pane.paths.keep.clone();
        scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        let soon = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let (room, worktree) = scope::resolve_room_in(&keep, &pane.root, soon).unwrap();
        let db = BridgeStore::open(&default_path(&keep)).unwrap();
        let (session, now) = (SESSION.to_owned(), store::now_secs());
        let me = Origin {
            provider: Provider::Claude,
            session,
            worktree,
        };
        store::explicit_join(&db, &room, &me, None, now).unwrap();
        db.note_presence(SESSION, Typed::Interactive, true, now)
            .unwrap();
        let scope = charter::selected_scope(&keep, &room);
        for title in goals {
            let goal = Proposal {
                scope: &scope,
                title,
                actor: "Charter",
                origin: "Charter",
                alias: title,
                shared: false,
                candidate: true,
                criterion: "",
            };
            db.propose_goal(&room, &goal).unwrap();
        }
        pane.watch_goals = true;
        pane.goal_data_ready = true;
        pane.goal_list = db.goals(&room, &scope, false).unwrap();
        pane.goal_scope = Some(scope);
        pane.goal_room = Some(room.clone());
        let herd = Arc::new(Herd::default());
        let told = herd.clone();
        use_fake(
            &keep,
            Arc::new(move |keep, room| {
                // `CSR_GOAL_DELIVERY=0`, for this thread: the variable is the whole process's.
                let _off = (told.off.load(Ordering::SeqCst)).then(delivery::OffForTest::set);
                let db = BridgeStore::open(&default_path(keep)).unwrap();
                delivery::push(keep, &db, room, told.as_ref(), store::now_secs());
            }),
        );
        Self {
            _home: home,
            pane,
            db,
            room,
            herd,
        }
    }
    fn accept(&mut self, n: usize) {
        let goal = self.pane.goal_list[n].clone();
        self.pane
            .native_answer_goal(goal.id, goal.revision, Answer::Accept);
        assert!(self.pane.native_goal_rows().unwrap()[n].accepted);
    }
    /// Until the panel has the word on `n` accepted goals, as its loop asks for it.
    fn written(&mut self, n: usize) {
        let from = std::time::Instant::now();
        let yes = |pane: &Pane| {
            let list = pane.goal_list.iter();
            list.filter(|g| g.feedback == "accepted" && g.shared)
                .count()
        };
        while yes(&self.pane) < n {
            assert!(from.elapsed().as_secs() < 20, "the word never came");
            self.pane.native_goals_settled();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    fn prompts(&self) -> usize {
        self.herd.prompts.lock().unwrap().len()
    }
    /// What the session reads when it follows the last prompt.
    fn told(&self) -> String {
        let prompts = self.herd.prompts.lock().unwrap();
        // Herdr is handed a pointer, never the goals themselves.
        let pointer = prompts.last().unwrap();
        let id = crate::bridge::herdr_wake::wake_id(pointer).expect("a pointer and nothing else");
        assert_eq!(
            pointer,
            &format!("CSR bridge item {id} is pending. Pull it by ID.")
        );
        let item = self
            .db
            .pull_item(SESSION, &self.room, id, 0, store::now_secs());
        item.unwrap()
            .expect("its item")
            .1
            .expect("its goals")
            .text
            .to_string()
    }
}
fn line(title: &str, confirmed: bool) -> String {
    let label = if confirmed { "" } else { " · not confirmed" };
    format!("- {title} · not checked yet{label}")
}

#[test]
fn a_yes_in_the_panel_sends_one_push_to_the_idle_session() {
    let mut desk = Desk::new(&["First", "Second"]);
    desk.accept(0);
    desk.written(1);
    until("the push", || desk.prompts() == 1);
    quiet_for_a_while();
    assert_eq!(desk.prompts(), 1);
    let told = desk.told();
    let lines: Vec<&str> = told.lines().skip(1).collect();
    assert_eq!(lines, [line("First", true), line("Second", false)]);
}

#[test]
fn three_quick_yeses_send_one_push_with_the_last_state() {
    let mut desk = Desk::new(&["First", "Second", "Third", "Fourth"]);
    for n in 0..3 {
        desk.accept(n);
    }
    desk.written(3);
    until("the push", || desk.prompts() == 1);
    quiet_for_a_while();
    assert_eq!(desk.prompts(), 1);
    let told = desk.told();
    for (title, confirmed) in [
        ("First", true),
        ("Second", true),
        ("Third", true),
        ("Fourth", false),
    ] {
        assert!(told.contains(&line(title, confirmed)), "{told}");
    }
}

#[test]
fn the_panel_shows_the_yes_before_the_push_ends_and_a_yes_meanwhile_is_not_lost() {
    let mut desk = Desk::new(&["First", "Second", "Third"]);
    let herd = desk.herd.clone();
    let shut = herd.door.lock().unwrap();
    desk.accept(0);
    desk.written(1);
    until("the push has begun", || desk.prompts() == 1);
    // It hangs in herdr. The panel answers all the same.
    let from = std::time::Instant::now();
    desk.accept(1);
    desk.written(2);
    assert!(from.elapsed().as_secs() < 5, "the write does not wait");
    assert_eq!(desk.prompts(), 1);
    drop(shut);
    until("the last state", || desk.prompts() == 2);
    quiet_for_a_while();
    assert_eq!(desk.prompts(), 2);
    let told = desk.told();
    assert!(told.contains(&line("Second", true)), "{told}");
    assert!(told.contains(&line("Third", false)), "{told}");
}

#[test]
fn the_switch_sends_nothing_and_the_yes_still_counts() {
    let mut desk = Desk::new(&["First", "Second"]);
    desk.herd.off.store(true, Ordering::SeqCst);
    desk.accept(0);
    desk.written(1);
    quiet_for_a_while();
    assert_eq!(desk.prompts(), 0);
    // Herdr is not even asked who is there.
    assert!(!desk.herd.asked.load(Ordering::SeqCst));
}

#[test]
fn a_goal_declared_in_the_sheet_is_told_too() {
    let mut desk = Desk::new(&["First"]);
    desk.pane.start_goal_edit(Edit::Declare, "Mine".into());
    desk.pane.save_goal().unwrap();
    until("the push", || desk.prompts() == 1);
    assert!(desk.told().contains(&line("Mine", true)));
}

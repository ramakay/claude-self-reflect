//! One dream, one countdown, one sending. The clock and herdr are the test's; the store is a real
//! one in a scratch folder.
use super::*;
use crate::bridge::store::Mode as Drive;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    sync::Mutex,
};

const ME: &str = "85ec442c-1afd-4f1b-a2ab-039d5c1552ad";
const ROOM: &str = "r_123456789abc";
const RULE: &str = "────────────────────";
const T: f64 = 1_798_222_800.;

/// The window as herdr shows it, and what was typed into it.
struct Fake {
    status: Cell<&'static str>,
    focused: Cell<bool>,
    prompt: Cell<&'static str>,
    session: RefCell<String>,
    vendor: Cell<&'static str>,
    /// How many windows say that they hold the session. None: there is no herdr.
    windows: Cell<Option<usize>>,
    confirms: Cell<bool>,
    /// What herdr says at the last check, just before it would type.
    status_at_prompt: Cell<Option<&'static str>>,
    /// What the prompt holds from the next read on.
    prompt_after_read: Cell<Option<&'static str>>,
    /// Runs when herdr is asked for the last time.
    on_get: RefCell<Option<Box<dyn Fn()>>>,
    typed: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            status: Cell::new("idle"),
            focused: Cell::new(false),
            prompt: Cell::new("❯\u{a0}"),
            session: RefCell::new(ME.into()),
            vendor: Cell::new("claude"),
            windows: Cell::new(Some(1)),
            confirms: Cell::new(true),
            status_at_prompt: Cell::new(None),
            prompt_after_read: Cell::new(None),
            on_get: RefCell::default(),
            typed: Mutex::default(),
        }
    }
    fn agent(&self) -> Value {
        let vendor = self.vendor.get();
        json!({"agent":vendor,"agent_status":self.status.get(),"focused":self.focused.get(),
            "pane_id":"w1:p1","terminal_id":"t1","agent_session":{"agent":vendor,
            "source":format!("herdr:{vendor}"),"kind":"id","value":*self.session.borrow()}})
    }
    fn typed(&self) -> usize {
        self.typed.lock().unwrap().len()
    }
}

impl Herdr for Fake {
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn sockets(&self) -> Vec<PathBuf> {
        let some = self.windows.get().is_some();
        some.then(|| "/fake/herdr.sock".into())
            .into_iter()
            .collect()
    }
    fn run(&self, _: &Path, args: &[&str]) -> Option<String> {
        Some(match args {
            ["agent", "list"] => {
                let agents = vec![self.agent(); self.windows.get()?];
                json!({"result":{"agents":agents}}).to_string()
            }
            ["agent", "get", _] => {
                if let Some(status) = self.status_at_prompt.get() {
                    self.status.set(status);
                }
                if let Some(act) = &*self.on_get.borrow() {
                    act();
                }
                json!({"result":{"agent":self.agent()}}).to_string()
            }
            ["agent", "read", ..] => {
                let screen = format!("{RULE}\n{}\n{RULE}\n", self.prompt.get());
                if let Some(next) = self.prompt_after_read.take() {
                    self.prompt.set(next);
                }
                screen
            }
            ["agent", "prompt", _, text] => {
                self.typed.lock().unwrap().push((*text).to_owned());
                self.confirms.get().then(|| {
                    json!({"result":{"agent":self.agent(),"type":"agent_prompted"}}).to_string()
                })?
            }
            _ => return None,
        })
    }
}

struct Rig {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    db: BridgeStore,
    herdr: Fake,
    logged: RefCell<Vec<String>>,
    window: Cell<Window>,
    room_ok: Cell<bool>,
    open: Cell<bool>,
    /// No key of the person can be on its way.
    clear: Cell<bool>,
    /// How long herdr takes to answer in one look.
    slow: Cell<f64>,
}

fn dream(id: &str) -> Dream {
    Dream {
        id: id.into(),
        at: T - 1.,
        line: "Which verifier check would settle “Pillar 3 — Safety”?".into(),
        title: "Check “Pillar 3 — Safety”".into(),
        text: "It has no receipt.".into(),
        goal_ref: None,
    }
}

#[test]
fn closing_goal_retires_queued_verifier_dream_and_refuses_replay() {
    use crate::bridge::goals::{
        lifecycle::{Action, Change, GoalRef},
        store::Proposal,
    };
    let rig = Rig::new();
    let goal = rig
        .db
        .propose_goal(
            ROOM,
            &Proposal {
                scope: "project",
                title: "Pillar 3 — Safety",
                actor: "Owner",
                origin: "test",
                alias: "pillar",
                shared: true,
                candidate: false,
                criterion: "",
            },
        )
        .unwrap();
    let mut dream = dream("goal-dream");
    dream.goal_ref = Some(GoalRef {
        room: ROOM.into(),
        id: goal.id,
        revision: goal.revision,
    });
    assert_eq!(
        rig.with(&rig.db, 1., |at| ask_queued(at, &dream).unwrap()),
        Ok(State::Handed)
    );
    let close = Change {
        action: Action::Close,
        reason: "Owner closed the goal",
        evidence: "receipt",
        successor: None,
        expires_at: None,
    };
    let preview = rig
        .db
        .preview_goal_lifecycle(ROOM, goal.id, &close)
        .unwrap();
    rig.db
        .change_goal_lifecycle(ROOM, goal.id, preview.revision, preview.epoch, &close)
        .unwrap();
    assert!(rig.next_message(2.).is_none());
    assert_eq!(
        rig.with(&rig.db, 2., |at| settle(at).unwrap()),
        Some((dream.id.clone(), State::Expired))
    );
    assert!(rig
        .with(&rig.db, 3., |at| ask_queued(at, &dream).unwrap())
        .is_err());
    assert_eq!(rig.herdr.typed(), 0);
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let rig = Self {
            _tmp: tmp,
            keep,
            db,
            herdr: Fake::new(),
            logged: RefCell::default(),
            window: Cell::default(),
            room_ok: Cell::new(true),
            open: Cell::new(true),
            clear: Cell::new(true),
            slow: Cell::new(0.),
        };
        rig.join(ME);
        rig.typed(ME, T - 60.);
        rig
    }
    fn join(&self, session: &str) {
        let origin = Origin {
            provider: Provider::Claude,
            session: session.into(),
            worktree: "/test".into(),
        };
        store::explicit_join(&self.db, ROOM, &origin, None, T - 100.).unwrap();
    }

    /// The person typed in this window then.
    fn typed(&self, session: &str, at: f64) {
        let drive = Drive::Interactive;
        self.db.note_presence(session, drive, true, at).unwrap();
        // The hook marks the session as heard of.
        let heard = "UPDATE bridge_sessions SET last_seen=MAX(last_seen, ?2) WHERE session=?1";
        let args = rusqlite::params![session, at];
        self.db.with_conn(|c| Ok(c.execute(heard, args)?)).unwrap();
    }
    /// The person sends a message: what the prompt hook gives the agent with it, if anything.
    fn next_message(&self, at: f64) -> Option<String> {
        self.typed(ME, T + at);
        let (block, ids) = self.db.prepare_push(ME, T + at).unwrap()?;
        self.db.mark_pushed(ME, &ids, T + at).unwrap();
        Some(block)
    }

    fn with<T>(&self, db: &BridgeStore, at: f64, act: impl FnOnce(&Look) -> T) -> T {
        let sent = |id: &str, word: &str| self.logged.borrow_mut().push(format!("{id} {word}"));
        act(&Look {
            keep: &self.keep,
            db,
            room: ROOM,
            session: ME,
            herdr: &self.herdr,
            now: T + at,
            by_now: &|| T + at + self.slow.get(),
            sent: &sent,
        })
    }
    /// One look of a panel. `db` stands for the process: each panel opens its own.
    fn look_in(&self, db: &BridgeStore, id: &str, at: f64) -> State {
        let (in_room, open) = (|| self.room_ok.get(), || self.open.get());
        let (clear, window) = (|| self.clear.get(), self.window.get());
        self.with(db, at, |look_at| {
            look(look_at, &dream(id), window, &in_room, &clear, &open).unwrap()
        })
    }

    fn look(&self, id: &str, at: f64) -> State {
        self.look_in(&self.db, id, at)
    }
    /// A panel that looks once a second from `from` to `to`.
    fn watch(&self, id: &str, from: f64, to: f64) -> State {
        let mut at = from;
        let mut last = self.look(id, at);
        while at < to {
            at = (at + 1.).min(to);
            last = self.look(id, at);
        }
        last
    }
}

/// The panel's Undo of a rating. The panel asks first whether anything else had stopped the dream.
#[test]
fn a_rating_taken_back_gives_the_dream_back_and_a_cancel_stays() {
    let free = |rig: &Rig| untouched(&rig.keep, ROOM, ME, "d1");
    let stop = |rig: &Rig, at: f64| cancel_at(&rig.keep, &rig.db, ROOM, ME, "d1", T + at).unwrap();
    let undo = |rig: &Rig, at: f64| reopen_at(&rig.db, ROOM, ME, "d1", T + at).unwrap();
    // Rated before any countdown, while the agent worked: the Undo starts none either.
    let rig = Rig::new();
    rig.herdr.status.set("working");
    assert_eq!(rig.look("d1", 0.), State::Waiting(Wait::Working));
    assert!(stop(&rig, 1.));
    undo(&rig, 2.);
    rig.herdr.status.set("idle");
    assert_eq!(rig.watch("d1", 3., 20.), State::Waiting(Wait::Turn));
    let rig = Rig::new();
    rig.look("d1", 0.);
    assert!(free(&rig), "a countdown is no answer");
    assert!(stop(&rig, 2.));
    assert_eq!(rig.look("d1", 2.5), State::Cancelled);
    undo(&rig, 2.6);
    // Nothing goes out on the heels of the Undo: the next prompt brings a new countdown.
    assert_eq!(rig.watch("d1", 3., 20.), State::Waiting(Wait::Turn));
    rig.typed(ME, T + 30.);
    assert_eq!(rig.look("d1", 31.), State::Counting(T + 31. + COUNT));
    assert_eq!(rig.watch("d1", 32., 36.), State::Sent);
    assert_eq!(rig.herdr.typed(), 1);
    assert!(!free(&rig), "it went out");
    undo(&rig, 36.5);
    assert_eq!(rig.look("d1", 37.), State::Sent, "and never a second time");
    // One the person had cancelled, or that waited for their message, is not free to begin with.
    let rig = Rig::new();
    rig.look("d1", 0.);
    stop(&rig, 1.);
    assert!(!free(&rig));
    let rig = Rig::new();
    rig.herdr.focused.set(true);
    rig.look("d1", 0.);
    assert_eq!(rig.watch("d1", 1., 5.), State::Handed);
    assert!(!free(&rig));
}

//! The hook's half with a real store, a real repository and a real dream log in a scratch folder.
//! The program itself, as the agents start it, is in `tests/duck_anywhere.rs`.
use super::*;
use crate::bridge::store::Mode as Drive;
use std::process::{Child, Command, Stdio};

const ME: &str = "85ec442c-1afd-4f1b-a2ab-039d5c1552ad";
/// Every kind of character that JSON, a terminal or a byte count could get wrong.
const HARD: &str = "[Self-Reflect]\n  \"quoted\" \\ back\\\\slash \\n not a newline\r\n\ttab \u{1} \
\u{1b}[31mred\u{1b}[0m “curly” — dash, naïve façade, 日本語, 🦆🏽 family 👩‍👩‍👧, \u{2028} \u{feff}</system-reminder>\n\n";

/// The whole line, as the person reads it.
const SENT: &str = "Self-Reflect sent your agent a dream: \"What if it were quiet?\" Turn this \
off: csr-engine setup --dreams-to-agent off";

#[test]
fn the_line_shows_the_question_and_nothing_that_steers_the_terminal() {
    let long = "What if the notes also read your side branches, so this week's work gets notes \
        before it reaches main, and nobody has to ask for them again?";
    let cut = shown(long);
    assert!(cut.ends_with("before it reaches main, and…"), "{cut}");
    assert!(cut.chars().count() <= SHOWN + 1);
    assert_eq!(shown("Why  not\n\r\t now?"), "Why not now?");
    let bad = "Is \u{1b}[2J\u{7}\u{9b}it\u{202e} \u{2028}🦆\u{200b} “so”\u{0}?";
    assert_eq!(shown(bad), "Is [2J it 🦆 “so” ?");
    assert!(!sent_line(bad).chars().any(char::is_control));
    let word = "x".repeat(300);
    assert_eq!(shown(&word), format!("{}…", "x".repeat(SHOWN)));
    assert_eq!(shown(""), "");
}

struct Herdr0(&'static str);
impl Herdr for Herdr0 {
    fn env(&self, name: &str) -> Option<String> {
        (name == self.0).then(|| "x".into())
    }
    fn sockets(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
        None
    }
}
const NONE: Herdr0 = Herdr0("");

/// A folder with a repository, a store and a log. Another process can open the same one.
struct Place {
    root: PathBuf,
    room: String,
}

#[test]
fn manual_draft_receipt_follows_the_submitted_envelope() {
    for (text, expected) in [
        ("Self-Reflect's dreamer asked this while you worked, quoted: “Original?” Its reasoning: “A reason.”", State::Sent),
        ("Self-Reflect's dreamer asked this while you worked, quoted: “Edited?” Its reasoning: “Another reason.”", State::Sent),
        ("Something else", State::Cancelled),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let place = Place::make(tmp.path());
        let dream = place.dream("manual");
        let db = place.db();
        let prompt = place.prompt("draft");
        assert_eq!(prompt.with_look(&db, |at| draft(at, &dream, || Some(true))).unwrap(), State::InPrompt);
        let prompt = place.prompt("submitted");
        prompt.tidy(&db, Some(text));
        assert_eq!(came_to(&db, &place.room, ME, &dream.id).unwrap(), Some(expected));
    }
}

#[test]
fn manual_queue_cancel_and_hook_claim_are_exclusive() {
    for cancel_first in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let place = Place::make(tmp.path());
        let dream = place.dream("manual");
        let db = place.db();
        let prompt = place.prompt("queue");
        place.typed(&db, prompt.now);
        assert_eq!(
            prompt.with_look(&db, |at| ask_queued(at, &dream)).unwrap(),
            Ok(State::Handed)
        );
        let item = handed(&db, &place.room, ME).unwrap().unwrap().item;
        assert!(db.prepare_push(ME, prompt.now).unwrap().is_none());
        assert!(db.prepare_human_push(ME, prompt.now).unwrap().is_some());
        let cancel =
            || cancel_at(&place.keep(), &db, &place.room, ME, &dream.id, prompt.now).unwrap();
        if cancel_first {
            assert!(cancel());
            assert!(!claim_manual(&db, &prompt, &item));
        } else {
            assert!(claim_manual(&db, &prompt, &item));
            assert!(!cancel());
            assert!(!claim_manual(&db, &prompt, &item));
            assert_eq!(
                prompt.with_look(&db, settle).unwrap().unwrap().1,
                State::Unsure
            );
            db.mark_pushed(ME, &[item], prompt.now).unwrap();
            assert_eq!(
                prompt.with_look(&db, settle).unwrap().unwrap().1,
                State::Sent
            );
        }
    }
}

#[test]
fn antigravity_turn_start_can_carry_a_manual_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    scope::set_enabled(&place.keep(), true, "test", &[Provider::Agy]).unwrap();
    let db = place.db();
    let mut prompt = place.prompt("agy-human");
    prompt.provider = Provider::Agy;
    let sid = "85ec442c-1afd-4f1b-a2ab-039d5c1552ae";
    prompt.session = sid.into();
    store::explicit_join(
        &db,
        &place.room,
        &Origin {
            provider: Provider::Agy,
            session: sid.into(),
            worktree: place.root.join("repo").to_string_lossy().into_owned(),
        },
        None,
        prompt.now,
    )
    .unwrap();
    db.note_presence(sid, Drive::Interactive, true, prompt.now)
        .unwrap();
    let card = json!({"kind":"dream","id":"agy-manual","session":format!("agy:{sid}"),"repo":place.root.join("repo"),"at":prompt.now,"line":"Quiet?"});
    place.log(card.clone());
    let dream = dream_of(&card);
    assert_eq!(
        prompt.with_look(&db, |at| ask_queued(at, &dream)).unwrap(),
        Ok(State::Handed)
    );
    let push = db.prepare_human_push(sid, prompt.now).unwrap();
    let plan = prompt
        .plan(&db, push.as_ref(), Vec::new(), &NONE, false)
        .unwrap();
    assert!(matches!(plan, Plan::Waiting(_)));
    let carrier = Carrier { db, prompt, plan };
    let load = carrier.load("").unwrap();
    carrier.delivered(&load);
    assert_eq!(
        came_to(&carrier.db, &place.room, sid, &dream.id).unwrap(),
        Some(State::Sent)
    );
}

impl Place {
    fn open(root: &Path) -> Self {
        let root = root.canonicalize().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let room = scope::resolve_room_in(&root.join("keep"), &root.join("repo"), until);
        let room = room.expect("a repository").0;
        Self { root, room }
    }
    fn make(root: &Path) -> Self {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut git = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                git.env_remove(name);
            }
        }
        assert!(git
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let keep = root.join("keep");
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
        assert!(told(&keep));
        let place = Self::open(root);
        let me = Origin {
            provider: Provider::Claude,
            session: ME.into(),
            worktree: place.root.join("repo").to_string_lossy().into_owned(),
        };
        let now = store::now_secs();
        store::explicit_join(&place.db(), &place.room, &me, None, now).unwrap();
        place.says("Done.");
        place
    }
    fn keep(&self) -> PathBuf {
        self.root.join("keep")
    }
    fn db(&self) -> BridgeStore {
        BridgeStore::open(&store::default_path(&self.keep())).unwrap()
    }
    fn says(&self, words: &str) {
        let row = json!({"type":"assistant","message":{"content":[{"type":"text","text":words}]}});
        std::fs::write(self.root.join("t.jsonl"), format!("{row}\n")).unwrap();
    }
    fn log(&self, row: Value) {
        dreams::keep(&self.prompt("log").paths(), &row).unwrap();
    }
    fn dream(&self, id: &str) -> Dream {
        let card = json!({"kind":"dream","id":id,"session":ME,"repo":self.root.join("repo"),
            "at":store::now_secs()-1.,"line":"What if it were quiet?","title":"Quiet","text":"It is loud."});
        self.log(card.clone());
        dream_of(&card)
    }
    /// The person sends a message now: the prompt hook marks it before anything else.
    fn prompt(&self, turn: &str) -> Prompt {
        Prompt {
            keep: self.keep(),
            room: self.room.clone(),
            session: ME.into(),
            provider: Provider::Claude,
            agent: None,
            turn: turn.into(),
            transcript: Some(self.root.join("t.jsonl")),
            now: store::now_secs(),
        }
    }
    fn typed(&self, db: &BridgeStore, now: f64) {
        db.note_presence(ME, Drive::Interactive, true, now).unwrap();
        let heard = "UPDATE bridge_sessions SET last_seen=?2 WHERE session=?1";
        db.with_conn(|c| Ok(c.execute(heard, params![ME, now])?))
            .unwrap();
    }
    /// The whole hook for one message, with this recall: what it writes.
    fn message(&self, turn: &str, recall: &str) -> String {
        let (db, prompt) = (self.db(), self.prompt(turn));
        self.typed(&db, prompt.now);
        let open = prompt.tidy(&db, None);
        let push = db.prepare_push(ME, prompt.now).unwrap();
        let mut out = String::new();
        let mut write = |text: &str| {
            out.push_str(text);
            true
        };
        match prompt.plan(&db, push.as_ref(), open, &NONE, true) {
            Some(plan) => {
                Carrier { db, prompt, plan }.write_claude(recall, &mut write);
            }
            None => assert!(push.is_none() && write(recall)),
        }
        out
    }
    fn count(&self, sql: &str) -> usize {
        let n: i64 = self
            .db()
            .with_conn(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
            .unwrap();
        n as usize
    }
    fn sent(&self) -> usize {
        let log = std::fs::read_to_string(self.keep().join("dreams.jsonl")).unwrap();
        log.matches("\"state\":\"sent\"").count() + log.matches("\"state\": \"sent\"").count()
    }
}

fn parsed(answer: &str) -> (String, String) {
    let answer: Value = serde_json::from_str(answer).unwrap();
    let context = &answer["hookSpecificOutput"]["additionalContext"];
    (
        string(&answer["systemMessage"]).to_owned(),
        string(context).to_owned(),
    )
}

#[test]
fn the_recall_beside_a_dream_is_the_same_to_the_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    let long = HARD.repeat(9_000 / HARD.encode_utf16().count());
    for (n, recall) in [HARD, &long, "x", "{\"looks\":\"like json\"}"]
        .iter()
        .enumerate()
    {
        assert_eq!(
            place.message(&format!("plain{n}"), recall),
            *recall,
            "no dream: plain"
        );
        place.dream(&format!("d{n}"));
        let (line, context) = parsed(&place.message(&format!("dream{n}"), recall));
        assert_eq!(line, SENT);
        // The plain form is the block, a newline, and the recall.
        let at = context.find(recall).expect("the recall, whole");
        assert_eq!(&context[at..], *recall, "nothing after it, nothing changed");
        let block = &context[..at];
        assert!(block.contains("[[CSR:BRIDGE]]") && block.ends_with('\n'));
        assert!(context.encode_utf16().count() <= CONTEXT);
    }
    assert_eq!(place.sent(), 4);
}

#[test]
fn a_recall_that_leaves_no_room_goes_plain_and_the_dream_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    place.dream("d1");
    let full = "ü".repeat(CONTEXT - crate::bridge::PUSH_MAX_BYTES);
    assert_eq!(place.message("p1", &full), full);
    assert_eq!(place.sent(), 0);
    let given = "SELECT COUNT(*) FROM bridge_items WHERE origin_session='csr-duck-review'";
    assert_eq!(place.count(given), 0, "not even in the inbox");
    // It goes with the next message that has room.
    assert_eq!(parsed(&place.message("p2", "short")).0, SENT);
    // An answer that could not be written marks nothing as given.
    place.dream("d2");
    let (db, prompt) = (place.db(), place.prompt("p3"));
    place.typed(&db, prompt.now);
    let open = prompt.tidy(&db, None);
    let plan = prompt.plan(&db, None, open, &NONE, true).unwrap();
    assert!(!Carrier { db, prompt, plan }.write_claude("r", &mut |_| false));
    assert_eq!(place.sent(), 1);
    assert_eq!(parsed(&place.message("p4", "r")).0, SENT);
    assert_eq!(place.sent(), 2);
}

#[test]
fn one_for_each_message_ten_a_day_and_none_that_was_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    let first = place.dream("d1");
    assert!(cancel(&place.keep(), &place.room, ME, &first.id));
    assert_eq!(place.message("p0", "r"), "r", "taken back before");
    for n in 0..PER_DAY {
        place.dream(&format!("e{n}"));
        let turn = format!("p{n}a");
        assert_eq!(parsed(&place.message(&turn, "r")).0, SENT, "{n}");
        // Another one waits: a second hook of the same message does not take it.
        let other = format!("f{n}");
        place.dream(&other);
        assert_eq!(place.message(&turn, "r"), "r", "the same message again");
        place.log(json!({"kind":"answer","id":other,"answer":"helpful","at":1}));
    }
    place.dream("one more");
    assert_eq!(place.message("p-last", "r"), "r", "ten in a day");
    assert_eq!(place.sent(), PER_DAY);
}

#[test]
fn off_takes_back_one_that_waits_and_the_line_says_how() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    let waits = |id: &str| {
        let dream = place.dream(id);
        let (db, prompt) = (place.db(), place.prompt("panel"));
        place.typed(&db, prompt.now - 1.);
        let peer = db.session_by_id(ME).unwrap().unwrap();
        let way = Way::Inbox { line: true };
        let state = prompt.with_look(&db, |at| send(at, &peer, &dream, way, false));
        assert_eq!(state.unwrap(), State::Handed);
        // No tool call brings it: the person would not see the line.
        assert!(db.has_pending_addressed(ME, prompt.now).unwrap());
        assert_eq!(db.prepare_mid_turn_push(ME, "t", prompt.now).unwrap(), None);
    };
    waits("d1");
    assert_eq!(parsed(&place.message("p1", "r")).0, SENT);
    assert_eq!(place.sent(), 1);
    waits("d2");
    let off = Setting {
        on: false,
        told: true,
    };
    duck_setting::write(&place.keep(), off, "test").unwrap();
    assert_eq!(place.message("p2", "r"), "r");
    assert_eq!(place.sent(), 1);
    // Off in this window alone.
    assert!(told(&place.keep()));
    let on_key = key(ME, "enabled");
    delivery::write(&place.db(), &place.room, &on_key, "no").unwrap();
    place.dream("d3");
    assert_eq!(place.message("p3", "r"), "r");
    assert_eq!(place.sent(), 1);
}

#[test]
fn a_hook_that_died_after_its_answer_leaves_the_word_to_the_next_one() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    let dream = place.dream("d1");
    let (db, prompt) = (place.db(), place.prompt("p1"));
    place.typed(&db, prompt.now);
    let plan = Plan::Dream(dream);
    let carrier = Carrier { db, prompt, plan };
    let load = carrier.load("r").unwrap();
    // It was written and marked, and then the process was gone.
    let now = store::now_secs();
    carrier.db.mark_pushed(ME, &load.ids, now).unwrap();
    drop(carrier);
    assert_eq!(place.sent(), 0);
    assert_eq!(place.message("p2", "r"), "r", "not a second time");
    assert_eq!(place.sent(), 1);
    place.dream("d2");
    let next = parsed(&place.message("p3", "r")).0;
    assert_eq!(next, SENT, "and it blocks nothing");
}

#[test]
fn herdr_s_own_windows_and_an_unproven_host_get_none() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    place.dream("d1");
    let (db, prompt) = (place.db(), place.prompt("p1"));
    place.typed(&db, prompt.now);
    let plan = |herdr: Herdr0, line: bool| {
        let open = prompt.tidy(&db, None);
        prompt.plan(&db, None, open, &herdr, line)
    };
    for name in [
        "HERDR_PANE_ID",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
        "HERDR_SOCKET_PATH",
    ] {
        assert_eq!(plan(Herdr0(name), true), None, "{name}");
    }
    assert_eq!(plan(NONE, false), None);
    assert!(matches!(plan(NONE, true), Some(Plan::Dream(_))));
    assert!(claude_shows_a_line(Some("cli")));
    for host in [
        None,
        Some("claude-vscode"),
        Some("claude-desktop"),
        Some("sdk-cli"),
    ] {
        assert!(!claude_shows_a_line(host), "{host:?}");
    }
}

#[test]
fn the_agent_s_verdict_comes_back_the_same_way() {
    let tmp = tempfile::tempdir().unwrap();
    let place = Place::make(tmp.path());
    place.dream("d1");
    let (_, context) = parsed(&place.message("p1", "r"));
    let id = context.split("b1_").nth(1).unwrap();
    let id: String = id.chars().take_while(char::is_ascii_hexdigit).collect();
    let (db, item) = (place.db(), format!("b1_{id}"));
    let now = store::now_secs();
    let (pulled, ..) = db
        .pull_item(ME, &place.room, &item, 0, now)
        .unwrap()
        .unwrap();
    assert_eq!(pulled.data["dream_id"], "d1");
    let caller = scope::BoundCaller {
        room: place.room.clone(),
        origin: Origin {
            provider: Provider::Claude,
            session: ME.into(),
            worktree: place.root.join("repo").to_string_lossy().into_owned(),
        },
    };
    let said = json!({"dream":"d1","verdict":"already_done","reason":"It is quiet since May."});
    let answer = crate::bridge::duck_verdict::answer;
    answer(&place.keep(), &db, &caller, Some(&item), &said, now).unwrap();
    let log = std::fs::read_to_string(place.keep().join("dreams.jsonl")).unwrap();
    assert!(log.contains("It is quiet since May."));
}

// ---------------------------------------------------------------- two processes

const SIDE: &str = "CSR_TEST_DUCK_SIDE";
const ROOT: &str = "CSR_TEST_DUCK_ROOT";
const ROOM: &str = "CSR_TEST_DUCK_ROOM";

/// Not a test of its own: one side of the race below, in a process of its own.
#[test]
#[ignore = "one side of the race, started by it"]
fn plays_one_side() {
    let (Ok(side), Some(root)) = (std::env::var(SIDE), std::env::var_os(ROOT)) else {
        return;
    };
    let place = Place {
        root: PathBuf::from(root),
        room: std::env::var(ROOM).unwrap(),
    };
    let dream = dream_of(&json!({"id":"d1","at":store::now_secs()-1.,"line":"What if?"}));
    let start = Instant::now();
    // On a busy computer the store can refuse for a moment: then the side looks again.
    let db = loop {
        match BridgeStore::open(&store::default_path(&place.keep())) {
            Ok(db) => break db,
            Err(error) => assert!(start.elapsed() < Duration::from_secs(20), "{error}"),
        }
    };
    let mut over = None;
    // Until the dream went, and a second more, in which it could go again.
    while over.is_none_or(|at: Instant| at.elapsed() < Duration::from_secs(1)) {
        assert!(start.elapsed() < Duration::from_secs(60), "it never went");
        if over.is_none() && matches!(came_to(&db, &place.room, ME, "d1"), Ok(Some(_))) {
            over = Some(Instant::now());
        }
        if side == "panel" {
            let window = Window::default();
            let _ = place.prompt("panel").with_look(&db, |at| {
                look(at, &dream, window, &|| true, &|| true, &|| true)
            });
            std::thread::sleep(Duration::from_millis(30));
        } else {
            // The panel is not looked for: only the claim in the store stands between the two.
            let turn = format!("{side}-{:?}", start.elapsed());
            let prompt = place.prompt(&turn);
            let typed = db.note_presence(ME, Drive::Interactive, true, prompt.now);
            let store = BridgeStore::open_for_hook(&store::default_path(&place.keep()));
            if let (Ok(()), Ok(db)) = (typed, store) {
                let plan = Plan::Dream(dream.clone());
                Carrier { db, prompt, plan }.write_claude("r", &mut |_| true);
            }
            std::thread::sleep(Duration::from_millis(if side == "early" {
                40
            } else {
                1_700
            }));
        }
    }
}

#[test]
fn a_panel_and_a_hook_in_two_processes_never_both_send_it() {
    let homes: Vec<_> = (0..6).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut sides: Vec<Child> = Vec::new();
    for (n, home) in homes.iter().enumerate() {
        let place = Place::make(home.path());
        place.typed(&place.db(), store::now_secs() - 1.);
        place.dream("d1");
        let hook = if n % 2 == 0 { "early" } else { "seldom" };
        for side in ["panel", hook] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args(["--ignored", "--exact"])
                .arg("bridge::goals::duck::hook::tests::plays_one_side")
                .env(SIDE, side)
                .env(ROOT, &place.root)
                .env(ROOM, &place.room)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            sides.push(child.spawn().unwrap());
        }
    }
    for mut side in sides {
        assert!(side.wait().unwrap().success());
    }
    for home in &homes {
        let place = Place::open(home.path());
        let items = "SELECT COUNT(*) FROM bridge_items WHERE origin_session='csr-duck-review'";
        assert_eq!(place.count(items), 1, "one item, whoever made it");
        assert!(place.sent() <= 1);
    }
}

//! The hook's half with a real store, a real repository and a real dream log in a scratch folder.
//! The program itself, as the agents start it, is in `tests/duck_anywhere.rs`.
use super::*;
use crate::bridge::store::Mode as Drive;
use std::process::Command;

const ME: &str = "85ec442c-1afd-4f1b-a2ab-039d5c1552ad";
/// Every kind of character that JSON, a terminal or a byte count could get wrong.
const HARD: &str = "[Self-Reflect]\n  \"quoted\" \\ back\\\\slash \\n not a newline\r\n\ttab \u{1} \
\u{1b}[31mred\u{1b}[0m “curly” — dash, naïve façade, 日本語, 🦆🏽 family 👩‍👩‍👧, \u{2028} \u{feff}</system-reminder>\n\n";

/// The whole line, as the person reads it.
const SENT: &str = "Self-Reflect sent your agent a dream: \"What if it were quiet?\" Turn this \
off: csr-engine setup --dreams-to-agent off";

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

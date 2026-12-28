use super::*;
use crate::bridge::{
    item::{ItemKind, Provider, Trust},
    scope,
    store::PublishRequest,
};
use std::path::PathBuf;

const DREAM: &str = "dream:1bnhskp:tqm5ig";
const ROOM: &str = "r_123456789abc";

struct Rig {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    db: BridgeStore,
    item: String,
    now: f64,
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    let id = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let out = git
        .arg("-C")
        .arg(repo)
        .args(id)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

impl Rig {
    /// A dream made ten seconds ago and sent to the Claude session "mine".
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let (keep, repo) = (tmp.path().join("keep"), tmp.path().join("repo"));
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let now = store::now_secs();
        let log = json!({"kind":"dream","id":DREAM,"session":"mine","repo":repo,
            "line":"What if?","at":now - 10.});
        std::fs::write(keep.join("dreams.jsonl"), format!("{log}\n")).unwrap();
        let mut rig = Self {
            _tmp: tmp,
            keep,
            repo,
            db,
            item: String::new(),
            now,
        };
        for sid in ["mine", "other"] {
            let origin = rig.caller(sid).origin;
            store::explicit_join(&rig.db, ROOM, &origin, None, now).unwrap();
        }
        rig.item = rig.send(SENDER, "a");
        rig
    }

    fn send(&self, from: &str, key: &str) -> String {
        let mut origin = self.caller(from).origin;
        origin.session = from.into();
        let request = PublishRequest {
            room: ROOM.into(),
            origin,
            kind: ItemKind::Ask,
            summary: "A dream".into(),
            data: json!({"dream_id": DREAM}),
            to: Some("mine".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: key.into(),
            caused_by: None,
            observed_at: self.now,
            ttl_secs: Some(3600.),
        };
        self.db.publish(request, None).unwrap().item.id
    }

    fn caller(&self, session: &str) -> BoundCaller {
        BoundCaller {
            room: ROOM.into(),
            origin: Origin {
                provider: Provider::Claude,
                session: session.into(),
                worktree: self.repo.to_string_lossy().into_owned(),
            },
        }
    }

    fn say(&self, who: &str, item: &str, data: Value) -> Result<Value, String> {
        let caller = self.caller(who);
        answer(&self.keep, &self.db, &caller, Some(item), &data, self.now)
    }

    fn rows(&self) -> Vec<Value> {
        std::fs::read_to_string(self.keep.join("dreams.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .filter(|r: &Value| r["kind"] == "verdict")
            .collect()
    }
}

fn says(verdict: &str, receipt: Option<&str>) -> Value {
    json!({"dream": DREAM, "verdict": verdict, "reason": "The notes do it already.",
        "receipt": receipt})
}

#[test]
fn the_right_session_answers_once_and_a_retry_adds_nothing() {
    let rig = Rig::new();
    assert!(rig.db.has_pending_addressed("mine", rig.now).unwrap());
    let kept = rig
        .say("mine", &rig.item, says("already_done", None))
        .unwrap();
    assert_eq!(kept["recorded"], "already_done");
    let rows = rig.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["by"], "claude", "a row says who gave it");
    assert_eq!(rows[0]["session"], "mine");
    assert_eq!(rows[0]["reason"], "The notes do it already.");
    assert!(!rig.db.has_pending_addressed("mine", rig.now).unwrap());
    // Twice, and again after a restart: the store is opened anew.
    let db = BridgeStore::open(&store::default_path(&rig.keep)).unwrap();
    for db in [&rig.db, &db] {
        let data = says("already_done", None);
        let again = answer(
            &rig.keep,
            db,
            &rig.caller("mine"),
            Some(&rig.item),
            &data,
            rig.now + 5.,
        );
        assert_eq!(again.unwrap()["again"], true);
    }
    assert_eq!(rig.rows().len(), 1);
}

#[test]
fn a_correction_is_the_last_word_and_the_first_one_stays_as_history() {
    let rig = Rig::new();
    rig.say("mine", &rig.item, says("accepted", None)).unwrap();
    let kept = rig
        .say("mine", &rig.item, says("not_relevant", None))
        .unwrap();
    assert_eq!(kept["corrects"], "accepted");
    let said: Vec<_> = rig.rows().iter().map(|r| r["verdict"].clone()).collect();
    assert_eq!(said, ["accepted", "not_relevant"]);
}

#[test]
fn another_session_an_unknown_dream_and_an_unknown_item_are_refused() {
    let rig = Rig::new();
    let mine = says("accepted", None);
    assert!(rig
        .say("other", &rig.item, mine.clone())
        .unwrap_err()
        .contains("another session"));
    // A session id that took over the window later is another session too.
    assert!(rig
        .say("mine-after-clear", &rig.item, mine.clone())
        .is_err());
    let mut unknown = mine.clone();
    unknown["dream"] = json!("dream:nobody:1");
    assert!(rig
        .say("mine", &rig.item, unknown)
        .unwrap_err()
        .contains("did not bring"));
    assert!(rig
        .say("mine", "b1_0123456789abcdef", mine.clone())
        .is_err());
    // An item a peer wrote brings no dream, whatever its data says.
    let forged = rig.send("other", "forged");
    assert!(rig
        .say("mine", &forged, mine.clone())
        .unwrap_err()
        .contains("brought no dream"));
    let mut elsewhere = rig.caller("mine");
    elsewhere.room = "r_abcdef123456".into();
    assert!(answer(
        &rig.keep,
        &rig.db,
        &elsewhere,
        Some(&rig.item),
        &mine,
        rig.now
    )
    .is_err());
    for (key, value) in [("verdict", "great"), ("reason", "  ")] {
        let mut bad = mine.clone();
        bad[key] = json!(value);
        assert!(rig.say("mine", &rig.item, bad).is_err(), "{key}");
    }
    assert!(answer(
        &rig.keep,
        &rig.db,
        &rig.caller("mine"),
        None,
        &mine,
        rig.now
    )
    .is_err());
    assert!(rig.rows().is_empty(), "a refused answer leaves nothing");
}

#[test]
fn only_a_receipt_that_is_there_and_newer_than_the_dream_is_a_change() {
    let rig = Rig::new();
    std::fs::write(rig.repo.join("new.rs"), "x").unwrap();
    git(&rig.repo, &["add", "new.rs"]);
    git(&rig.repo, &["commit", "-qm", "after"]);
    let commit = git(&rig.repo, &["rev-parse", "HEAD"]);
    std::fs::write(rig.repo.join("old.rs"), "x").unwrap();
    let old = std::time::UNIX_EPOCH + Duration::from_secs_f64(rig.now - 500.);
    let file = std::fs::File::options()
        .write(true)
        .open(rig.repo.join("old.rs"))
        .unwrap();
    file.set_modified(old).unwrap();
    std::fs::write(rig.keep.join("outside"), "x").unwrap();
    for (receipt, state, changed) in [
        (Some(format!("commit:{commit}")), "found", true),
        (Some("commit:0123456789abcdef0123".into()), "missing", false),
        (Some("commit:HEAD".into()), "missing", false),
        (Some("commit:--output=/tmp/x".into()), "missing", false),
        (Some("file:new.rs".into()), "found", true),
        (Some("file:old.rs".into()), "older than the dream", false),
        (Some("file:gone.rs".into()), "missing", false),
        (Some("file:../keep/outside".into()), "missing", false),
        (Some("file:.git/HEAD".into()), "missing", false),
        (
            Some("test:notes_follow_branches".into()),
            "unchecked",
            false,
        ),
        (Some("I promise".into()), "unchecked", false),
    ] {
        rig.say("mine", &rig.item, says("accepted", receipt.as_deref()))
            .unwrap();
        let last = rig.rows().pop().unwrap()["receipt"].clone();
        assert_eq!(
            (last["state"].as_str(), &last["changed"]),
            (Some(state), &json!(changed)),
            "{receipt:?}"
        );
    }
    // An opinion without a receipt is kept as one.
    let kept = rig.say("mine", &rig.item, says("accepted", None)).unwrap();
    assert!(kept["receipt"].as_str().unwrap().contains("opinion"));
    assert!(rig.rows().pop().unwrap()["receipt"].is_null());
}

#[test]
fn the_pointer_to_a_dream_is_csr_s_errand_and_nothing_else_is() {
    let rig = Rig::new();
    let pointer = |id: &str| format!("CSR bridge item {id} is pending. Pull it by ID.");
    assert!(is_errand(&rig.keep, &pointer(&rig.item)));
    let from_peer = rig.send("other", "peer");
    for prompt in [
        pointer(&from_peer),
        pointer("b1_0123456789abcdef"),
        format!("please {}", pointer(&rig.item)),
        rig.item.clone(),
        String::new(),
    ] {
        assert!(!is_errand(&rig.keep, &prompt), "{prompt}");
    }
    assert!(!is_errand(Path::new("/nowhere"), &pointer(&rig.item)));
}

#[test]
fn only_an_answer_with_both_fields_is_a_verdict() {
    let data = says("accepted", None);
    assert!(is_verdict("answer", Some(&data)));
    assert!(!is_verdict("ask", Some(&data)));
    assert!(!is_verdict("answer", Some(&json!({"verdict": "accepted"}))));
    assert!(!is_verdict("answer", None));
}

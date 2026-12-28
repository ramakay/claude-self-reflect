//! A rating is written at once and can be taken back. Every reader of the dream log's answers says
//! the same of it: after the undo it is as if the rating had never been.
use super::*;
use std::io::Write;

#[test]
fn duck_sent_survives_later_draft_rows_in_the_dream_index() {
    let mut rows = vec![dream("a"), json!({"kind":"duck","id":"a","state":"sent"})];
    for state in ["in_prompt", "draft_cleared", "expired", "unsure"] {
        rows.push(json!({"kind":"duck","id":"a","state":state}));
        assert_eq!(load_dream_log(&rows, "/r")[0]["duck"], "sent");
    }
}

fn dream(id: &str) -> Value {
    json!({"kind":"dream","session":"s","repo":"/r","id":id,"line":format!("What if {id}?"),"at":100.})
}
fn said(id: &str, answer: &str) -> Value {
    json!({"kind":"answer","id":id,"answer":answer,"at":200.,"by":"pane"})
}
struct Rig {
    _tmp: tempfile::TempDir,
    paths: Paths,
}
impl Rig {
    fn new(rows: &[Value]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().canonicalize().unwrap());
        let rig = Self { _tmp: tmp, paths };
        rows.iter().for_each(|row| rig.keep(row));
        rig
    }
    fn keep(&self, row: &Value) {
        keep(&self.paths, row).unwrap();
    }
    fn rows(&self) -> usize {
        let log = std::fs::read_to_string(self.paths.keep.join("dreams.jsonl")).unwrap();
        log.lines().count()
    }
}

#[test]
fn a_rating_taken_back_leaves_the_dream_as_it_was() {
    for rating in RATINGS {
        let rig = Rig::new(&[dream("a"), dream("b")]);
        let mut pane = DreamLog::for_session("s");
        pane.poll(&rig.paths);
        let before = pane.dreams("/r");
        rig.keep(&said("a", rating));
        pane.poll(&rig.paths);
        assert_ne!(pane.dreams("/r"), before);
        rig.keep(&undo_row("a", rating, 201.));
        pane.poll(&rig.paths);
        assert_eq!(pane.dreams("/r"), before, "{rating}");
        // Read anew, as a restarted panel does.
        let mut fresh = DreamLog::for_session("s");
        fresh.poll(&rig.paths);
        assert_eq!(fresh.dreams("/r"), before, "{rating}");
        // And it takes every answer again.
        rig.keep(&said("a", "thought_of_it"));
        pane.poll(&rig.paths);
        let after = pane.dreams("/r");
        assert_eq!(after[0]["answer"], "thought_of_it");
        assert_eq!(after[1], before[1]);
    }
}

#[test]
fn an_undo_takes_back_the_rating_it_names_and_no_other_answer() {
    let after = |rows: &[Value]| load_dream_log(rows, "")[0]["answer"].clone();
    let rated = [dream("a"), said("a", "helpful")];
    let with = |more: &[Value]| [&rated[..], more].concat();
    let undo = undo_row("a", "helpful", 201.);
    assert_eq!(after(&with(std::slice::from_ref(&undo))), Value::Null);
    // An answer that came in between stands.
    let built = said("a", "claude_built");
    assert_eq!(after(&with(&[built, undo.clone()])), "claude_built");
    let changed = said("a", "not_relevant");
    assert_eq!(after(&with(&[changed, undo.clone()])), "not_relevant");
    // Only a rating is taken back: what went out went out.
    let sent = [dream("a"), said("a", "sent"), undo_row("a", "sent", 201.)];
    assert_eq!(after(&sent), "sent");
    // Another dream's, or one without a name, takes nothing back.
    let other = undo_row("b", "helpful", 201.);
    assert_eq!(after(&with(&[other])), "helpful");
    assert_eq!(after(&with(&[said("a", UNDONE)])), "helpful");
}

#[test]
fn while_the_undo_stands_the_page_shows_it_open_and_the_log_says_answered() {
    let rig = Rig::new(&[dream("a"), dream("b")]);
    let mut pane = DreamLog::for_session("s");
    pane.poll(&rig.paths);
    let before = pane.dreams("/r");
    rig.keep(&said("a", "helpful"));
    pane.poll(&rig.paths);
    pane.held = Some("a".into());
    assert_eq!(pane.shown("/r"), before, "in its place, as it was");
    assert_eq!(pane.dreams("/r")[0]["answer"], "helpful", "for the duck");
    pane.held = None;
    assert_eq!(pane.shown("/r"), pane.dreams("/r"));
    // Only a rating is held open.
    rig.keep(&said("b", "sent"));
    pane.poll(&rig.paths);
    pane.held = Some("b".into());
    assert_eq!(pane.shown("/r")[1]["answer"], "sent");
}

/// A dream that was asked about has a claim. The first answer to it stands, except when it was
/// taken back.
#[test]
fn a_claimed_dream_can_be_rated_taken_back_and_rated_again() {
    let rig = Rig::new(&[dream("a")]);
    let claims = rig.paths.keep.join("ask-intents");
    std::fs::create_dir(&claims).unwrap();
    let key = blake3::hash(b"s\0a").to_hex();
    let claim = std::fs::File::create(claims.join(key.as_str()));
    claim.unwrap().write_all(b"pending\n").unwrap();
    rig.keep(&said("a", "helpful"));
    assert!(keep(&rig.paths, &said("a", "not_relevant")).is_err());
    assert!(keep(&rig.paths, &undo_row("a", "not_relevant", 201.)).is_err());
    rig.keep(&undo_row("a", "helpful", 201.));
    let rows = rig.rows();
    // Pressed in a second panel too: nothing is left to take back.
    rig.keep(&undo_row("a", "helpful", 202.));
    assert_eq!(rig.rows(), rows);
    rig.keep(&said("a", "not_relevant"));
    assert_eq!(rig.rows(), rows + 1);
    let mut log = DreamLog::default();
    log.poll(&rig.paths);
    assert_eq!(log.dreams("")[0]["answer"], "not_relevant");
}

#[test]
fn no_count_holds_a_rating_that_was_taken_back() {
    use super::super::{dream_score, duck_score::ScoreLog};
    let sent = json!({"kind":"duck","id":"a","state":"sent","at":150.});
    let verdict = json!({"kind":"verdict","id":"a","verdict":"accepted","reason":"r","at":160.,
        "receipt":{"changed":true}});
    let rig = Rig::new(&[dream("a"), sent, verdict]);
    let mut duck = ScoreLog::new("/r");
    let before = duck.score(&rig.paths, 300.);
    let undo = undo_row("a", "not_relevant", 201.);
    rig.keep(&said("a", "not_relevant"));
    assert_ne!(duck.score(&rig.paths, 300.), before);
    rig.keep(&undo);
    assert_eq!(duck.score(&rig.paths, 300.), before, "numbers, rows, mood");
    // The agent's answer in between keeps its own time.
    rig.keep(&said("a", "helpful"));
    let late = json!({"kind":"verdict","id":"a","verdict":"already_done","reason":"r","at":250.});
    rig.keep(&late);
    rig.keep(&undo_row("a", "helpful", 251.));
    let score = duck.score(&rig.paths, 300.);
    assert_eq!((score.person, score.agent), ([0; 3], [0, 1, 0, 0]));

    let rows = [dream("a"), said("a", "not_relevant"), undo];
    assert!(dream_score::split(&rows).1.is_empty());
}

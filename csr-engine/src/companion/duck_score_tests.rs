use super::*;
use serde_json::json;

const NOW: f64 = 1_798_222_800.;

struct Rig {
    _tmp: tempfile::TempDir,
    paths: Paths,
    log: ScoreLog,
}
impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().into());
        std::fs::create_dir_all(&paths.keep).unwrap();
        Self {
            _tmp: tmp,
            paths,
            log: ScoreLog::new("/repo"),
        }
    }
    fn add(&self, row: Value) {
        use std::io::Write;
        let path = self.paths.keep.join("dreams.jsonl");
        let mut file = std::fs::File::options()
            .append(true)
            .create(true)
            .open(path)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    }
    fn dream(&self, id: &str, age_days: f64) {
        self.add(
            json!({"kind":"dream","id":id,"repo":"/repo","session":"s","line":id,
            "at":NOW - age_days * 86_400.}),
        );
    }
    fn sent(&self, id: &str) {
        self.add(json!({"kind":"duck","id":id,"state":"sent","at":NOW}));
    }
    fn agent(&self, id: &str, verdict: &str, changed: bool, at: f64) {
        self.add(
            json!({"kind":"verdict","id":id,"by":"claude","verdict":verdict,
            "reason":format!("why {id}"),"receipt":{"changed":changed},"at":NOW + at}),
        );
    }
    fn person(&self, id: &str, answer: &str, at: f64) {
        self.add(json!({"kind":"answer","id":id,"answer":answer,"by":"pane","at":NOW + at}));
    }
    fn score(&mut self) -> Score {
        self.log.score(&self.paths, NOW + 100.)
    }
}

#[test]
fn the_numbers_of_a_fixed_log() {
    let mut rig = Rig::new();
    for n in 0..12 {
        rig.dream(&format!("d{n}"), 1.);
        rig.sent(&format!("d{n}"));
    }
    rig.dream("not sent", 1.);
    rig.dream("too old", 31.);
    rig.sent("too old");
    rig.add(json!({"kind":"dream","id":"elsewhere","repo":"/other","line":"x","at":NOW}));
    rig.sent("elsewhere");
    for (id, verdict, changed) in [
        ("d0", "accepted", true),
        ("d1", "accepted", false),
        ("d2", "accepted", false),
        ("d3", "already_done", false),
        ("d4", "not_relevant", false),
        ("d5", "needs_evidence", false),
    ] {
        rig.agent(id, verdict, changed, 1.);
    }
    rig.person("not sent", "helpful", 2.);
    let score = rig.score();
    assert_eq!(
        (score.sent, score.agent, score.silent),
        (12, [3, 1, 1, 1], 6)
    );
    assert_eq!((score.changed, score.person), (1, [1, 0, 0]));
    let line = score.accepted_line().unwrap();
    assert_eq!(line, "Agent accepted 3 of 12 (25%)");
    assert_eq!(
        score.agent_line(),
        "3 accepted · 1 already done · 1 not relevant · 1 needs evidence · 6 no answer · 1 led to a change"
    );
    assert_eq!(
        score.person_line(),
        "1 helpful · 0 considered · 0 not relevant"
    );
}

#[test]
fn few_dreams_have_a_count_and_no_share() {
    let mut rig = Rig::new();
    assert_eq!(rig.score().accepted_line(), None);
    for n in 0..9 {
        rig.dream(&format!("d{n}"), 1.);
        rig.sent(&format!("d{n}"));
    }
    rig.agent("d0", "accepted", false, 1.);
    let line = rig.score().accepted_line().unwrap();
    assert_eq!(line, "Agent accepted 1 of 9. Too few to say");
    // The tenth is read from where the log was left, and brings the share.
    rig.dream("d9", 1.);
    rig.sent("d9");
    let line = rig.score().accepted_line().unwrap();
    assert_eq!(line, "Agent accepted 1 of 10 (10%)");
}

#[test]
fn the_person_and_the_agent_are_never_added_up() {
    let mut rig = Rig::new();
    rig.dream("d", 1.);
    rig.sent("d");
    rig.agent("d", "accepted", true, 1.);
    rig.person("d", "not_relevant", 2.);
    let score = rig.score();
    assert_eq!((score.agent, score.person), ([1, 0, 0, 0], [0, 0, 1]));
    let said: Vec<_> = score.rows.iter().map(|r| r.said.as_str()).collect();
    assert_eq!(said, ["You: not relevant", "Your agent: accepted"]);
    assert_eq!(score.mood, Mood::Calm, "the person's word outranks");
}

#[test]
fn a_correction_counts_once_and_a_change_needs_an_accepted_dream() {
    let mut rig = Rig::new();
    rig.dream("d", 1.);
    rig.sent("d");
    rig.agent("d", "accepted", true, 1.);
    rig.agent("d", "already_done", true, 2.);
    let score = rig.score();
    assert_eq!((score.agent, score.changed), ([0, 1, 0, 0], 0));
}

#[test]
fn the_mood_follows_stored_answers_only() {
    let mut rig = Rig::new();
    let mood = |rig: &mut Rig| rig.score().mood;
    assert_eq!(mood(&mut rig), Mood::Calm);
    for n in 0..9 {
        rig.dream(&format!("d{n}"), 1.);
        rig.sent(&format!("d{n}"));
    }
    assert_eq!(mood(&mut rig), Mood::Calm, "sent is no answer");
    rig.agent("d0", "accepted", false, 1.);
    assert_eq!(mood(&mut rig), Mood::Happy);
    rig.agent("d1", "accepted", true, 2.);
    assert_eq!(mood(&mut rig), Mood::Excited);
    rig.agent("d2", "not_relevant", false, 3.);
    rig.agent("d3", "not_relevant", false, 4.);
    assert_eq!(mood(&mut rig), Mood::Calm, "twice is not several times");
    rig.person("d4", "not_relevant", 5.);
    assert_eq!(mood(&mut rig), Mood::Sad);
    rig.person("d5", "helpful", 6.);
    assert_eq!(mood(&mut rig), Mood::Happy);
}

fn unsent_state(state: &str) {
    let mut rig = Rig::new();
    rig.dream("d", 1.);
    rig.add(json!({"kind":"duck","id":"d","state":state,"at":NOW}));
    let score = rig.score();
    assert_eq!((score.sent, score.silent, score.mood), (0, 0, Mood::Calm));
    assert_eq!(score.accepted_line(), None);
    rig.agent("d", "accepted", false, 1.);
    let score = rig.score();
    assert_eq!(
        (score.sent, score.agent, score.silent),
        (1, [1, 0, 0, 0], 0)
    );
}

#[test]
fn in_prompt_is_not_sent() {
    unsent_state("in_prompt");
}

#[test]
fn draft_cleared_is_not_sent() {
    unsent_state("draft_cleared");
}

#[test]
fn expired_is_not_sent() {
    unsent_state("expired");
}

#[test]
fn unsure_is_not_sent() {
    unsent_state("unsure");
}

#[test]
fn sent_survives_later_unsent_rows() {
    let mut rig = Rig::new();
    rig.dream("d", 1.);
    rig.sent("d");
    for state in ["draft_cleared", "expired", "unsure", "in_prompt"] {
        rig.add(json!({"kind":"duck","id":"d","state":state,"at":NOW + 1.}));
        let score = rig.score();
        assert_eq!((score.sent, score.silent), (1, 1));
    }
    // A verdict alone also proves arrival.
    rig.dream("reply", 1.);
    rig.agent("reply", "accepted", true, 2.);
    let score = rig.score();
    assert_eq!((score.sent, score.silent, score.changed), (2, 1, 1));
}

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

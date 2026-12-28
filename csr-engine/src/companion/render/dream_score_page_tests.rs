use super::super::instrument::{draw as draw_pane, Composition, Open};
use super::super::theme::Theme;
use crate::companion::{dream_score, paths::Paths};
use serde_json::{json, Value};

const NOW: f64 = 1_800_000_000.;
const DAY: f64 = 86_400.;

/// The words the open Dreams page drew, runs joined by one space.
fn page_words(data: &Value, open: Open) -> String {
    let session = json!({ "id": "s", "main": [1], "prompts": [1] });
    let c = Composition::build(data, &session, NOW);
    let (_, metrics) = draw_pane(&c, 60 * 16, 40 * 34, Theme::Dark, open, false).unwrap();
    let joined = (metrics.text_runs.iter())
        .map(|run| run.4.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn dreams_open() -> Open {
    Open {
        dreams: true,
        ..Open::default()
    }
}

fn dream(id: &str, days: f64) -> Value {
    json!({"kind":"dream","id":id,"at":NOW - days * DAY,"reader":"neon","line":"What if?"})
}

/// The pane's `data["dream_score"]` for a dream log holding `rows`, read as the pane reads it.
fn score_of(rows: &[Value]) -> Value {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_path_buf());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let log = rows
        .iter()
        .map(|r| r.to_string() + "\n")
        .collect::<String>();
    std::fs::write(paths.keep.join("dreams.jsonl"), log).unwrap();
    dream_score::read(&paths, NOW)
}

fn seeded_log() -> Value {
    let verdict = |id: &str, label: &str, words: &str, wrong: bool| {
        json!({"kind":"answer","id":id,"answer":format!("claude_{label}"),"by":"claude",
            "label":label,"premise_wrong":wrong,"words":words,"at":NOW - DAY})
    };
    score_of(&[
        dream("n1", 1.),
        dream("n2", 2.),
        dream("n3", 3.),
        json!({"kind":"answer","id":"n1","answer":"sent","at":NOW - DAY}),
        verdict("n1", "built", "", false),
        json!({"kind":"answer","id":"n2","answer":"sent","at":NOW - DAY}),
        verdict("n2", "rejected", "already finished", true),
    ])
}

#[test]
fn a_log_with_no_answers_draws_one_line_not_a_rate() {
    let data = |score: Value| json!({"repo":"/fixture","dreams":[],"dream_score":score});
    let words = page_words(
        &data(score_of(&[dream("a", 1.), dream("b", 2.)])),
        dreams_open(),
    );
    assert!(
        words.contains("Do dreams learn? No answers yet. 2 dreams offered in 30 days."),
        "{words}"
    );
    assert!(
        !words.contains("Neon 7d:") && !words.contains('%'),
        "{words}"
    );
    let words = page_words(&data(score_of(&[])), dreams_open());
    assert!(
        words.contains("Do dreams learn? No answers yet."),
        "{words}"
    );
}

#[test]
fn a_many_line_reason_and_a_dream_title_stay_out_of_the_card_rows() {
    let mut titled = dream("n1", 1.);
    titled["title"] = json!("Secret title of the dream");
    titled["text"] = json!("- Secret list item\n- another");
    let reason = "- already\n  finished\n\n* twice\r\n";
    let score = score_of(&[
        titled,
        json!({"kind":"answer","id":"n1","answer":"sent","at":NOW - DAY}),
        json!({"kind":"answer","id":"n1","answer":"claude_rejected","label":"rejected",
            "premise_wrong":false,"words":reason,"at":NOW - DAY}),
    ]);
    let rows = super::score_rows(&score);
    // A heading, then one row per reader and window, and the one reasons row.
    assert_eq!(rows.len(), 6, "{rows:?}");
    assert!(rows.iter().all(|r| !r.contains(['\n', '\r'])), "{rows:?}");
    assert!(rows.iter().all(|r| !r.contains("Secret")), "{rows:?}");
    assert_eq!(rows[3], "Neon 30d said no: “already finished * twice” ×1");
    let data = json!({"repo":"/fixture","dreams":[],"dream_score":score});
    let words = page_words(&data, dreams_open());
    assert!(words.contains(&rows[3]), "{words}");
    assert!(!words.contains("Secret"), "{words}");
}

#[test]
fn routed_readers_are_shown_under_their_own_labels() {
    let mut sol = dream("sol", 1.);
    sol["reader"] = json!("codex-sol");
    let mut agy = dream("agy", 1.);
    agy["reader"] = json!("agy-claude");
    let score = score_of(&[
        sol,
        agy,
        json!({"kind":"answer","id":"sol","answer":"claude_built","at":NOW}),
    ]);
    let rows = super::score_rows(&score);
    assert!(rows.iter().any(|line| line == "Claude 7d: no answers yet"));
    assert!(rows
        .iter()
        .any(|line| line == "Codex Sol 7d: 1 offered, 1 sent, 1 built"));
    assert!(rows
        .iter()
        .any(|line| line == "Claude via AGY 7d: 1 offered, no answers yet"));
}

#[test]
fn milestone_t2_4_dreams_page_draws_learn_score() {
    let score = seeded_log();
    let data = json!({"repo":"/fixture","dreams":[],"dreams_on":true,"dream_score":score});
    let words = page_words(&data, dreams_open());
    for want in [
        "Do dreams learn?",
        "Neon 7d: 3 offered, 2 sent, 1 built, 1 rejected (wrong premise)",
        "Neon 30d: 3 offered, 2 sent, 1 built, 1 rejected (wrong premise)",
        "Neon 30d said no: “already finished” ×1",
        "Claude 7d: no answers yet",
        "Claude 30d: no answers yet",
    ] {
        assert!(words.contains(want), "missing {want:?} in {words}");
    }
    assert!(!words.contains('%'), "{words}");
    // Closed, the page is not drawn; without a score the page is what it was.
    assert!(!page_words(&data, Open::default()).contains("Do dreams learn?"));
    let bare = json!({"repo":"/fixture","dreams":[],"dreams_on":true});
    assert!(!page_words(&bare, dreams_open()).contains("Do dreams learn?"));
}

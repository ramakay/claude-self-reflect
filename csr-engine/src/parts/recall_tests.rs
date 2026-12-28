use std::sync::Arc;

use super::super::build::tests::Rig;
use super::super::models::stand_ins::{WordCount, WordVectors};
use super::*;
use crate::provenance::Speaker;

fn near(rows: &[(i64, f32)]) -> Vec<Near> {
    rows.iter().map(|&(id, score)| Near { id, score }).collect()
}

fn ids(rows: &[Near]) -> Vec<i64> {
    rows.iter().map(|row| row.id).collect()
}

fn models(rerank: bool) -> Loaded {
    Loaded {
        embedder: Arc::new(WordVectors),
        first: None,
        reranker: rerank.then(|| Arc::new(WordCount) as Arc<dyn super::super::models::Reranker>),
        ranker: "a stand-in".to_owned(),
    }
}

fn keep_all(_: &PartStore, _: &[Piece]) -> Result<HashSet<i64>> {
    Ok(HashSet::new())
}

/// Ask and give the texts found, best first.
fn ask(
    store: &PartStore,
    settings: &PartSettings,
    question: &Question<'_>,
    scope: Scope<'_>,
) -> (Vec<String>, Found) {
    let models = models(!settings.reranker.is_empty());
    let search = Search {
        store,
        models: &models,
        settings,
        threads: 2,
    };
    let found = search.run(question, scope, &keep_all).unwrap();
    let texts = found
        .hits
        .iter()
        .map(|hit| hit.piece.text().to_owned())
        .collect();
    (texts, found)
}

fn plain(text: &str) -> Question<'_> {
    Question {
        text,
        others: &[],
        literals: &[],
        limit: 8,
    }
}

#[test]
fn a_row_both_lists_hold_wins_and_ties_go_to_the_lower_id() {
    let joined = join(
        &[
            near(&[(5, 0.9), (2, 0.8), (7, 0.7)]),
            near(&[(7, 12.0), (3, 11.0)]),
        ],
        60,
        10,
    );
    // 7: 1/62 + 1/60. 5: 1/60. 2 and 3: 1/61 each.
    assert_eq!(ids(&joined), [7, 5, 2, 3]);
    assert!((joined[0].score - (1.0 / 62.0 + 1.0 / 60.0)).abs() < 1e-7);
    assert_eq!(ids(&join(&[near(&[(9, 1.0), (4, 1.0)])], 60, 1)), [9]);
}

#[test]
fn every_kind_gets_its_turn_and_a_short_one_leaves_its_places() {
    let groups = || {
        vec![
            near(&[(1, 0.030), (2, 0.029), (3, 0.028), (4, 0.027)]),
            near(&[(11, 0.033)]),
            Vec::new(),
            near(&[(31, 0.031), (32, 0.020), (33, 0.010)]),
        ]
    };
    assert_eq!(ids(&share(groups(), &[], 6)), [11, 31, 1, 2, 32, 3]);
    // Two text rows a round.
    assert_eq!(ids(&share(groups(), &[2], 6)), [11, 31, 1, 2, 3, 4]);
}

#[test]
fn wordings_take_turns_and_a_row_both_found_is_read_for_each_and_kept_once() {
    let pools = vec![
        near(&[(1, 0.033), (2, 0.032), (3, 0.031)]),
        near(&[(1, 0.033), (9, 0.016)]),
    ];
    let mut rows = in_turns(pools);
    let read: Vec<(i64, usize)> = rows.iter().map(|(row, by)| (row.id, *by)).collect();
    assert_eq!(read, [(1, 0), (1, 1), (2, 0), (9, 1), (3, 0)]);
    once(&mut rows);
    assert_eq!(ids(&rows_of(&rows)), [1, 2, 9, 3]);
}

/// Counts words as [`WordCount`] does and writes down what it read.
#[derive(Default)]
struct Noted(std::sync::Mutex<Vec<(String, Vec<String>)>>);

impl super::super::models::Reranker for Noted {
    fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
        let texts_read = texts.iter().map(|text| (*text).to_owned()).collect();
        let mut noted = self.0.lock().unwrap();
        noted.push((question.to_owned(), texts_read));
        WordCount.score(question, texts)
    }
}

#[test]
fn a_row_is_judged_by_the_wording_that_found_it() {
    let rig = Rig::new();
    for i in 0..40 {
        let text = format!("zebra crossing paint batch {i} arrived");
        rig.transcript(&format!("c{i}"), "roads", &[&text, "noted"]);
    }
    let answer = "swollen timber jams the frame in humid weather";
    rig.transcript("t", "doors", &[answer, "plane it"]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let others = ["swollen timber jams frame humid".to_owned()];
    let question = Question {
        others: &others,
        ..plain("zebra crossing paint")
    };
    // By the question's own words it holds nothing and would stand last.
    let two = |first: bool| {
        let (small, big) = (Arc::new(Noted::default()), Arc::new(Noted::default()));
        let mut models = models(false);
        models.first = first.then(|| small.clone() as Arc<dyn super::super::models::Reranker>);
        models.reranker = Some(big.clone());
        let search = Search {
            store: &store,
            models: &models,
            settings: &settings,
            threads: 1,
        };
        let found = search.run(&question, None, &keep_all).unwrap();
        assert_eq!(found.hits[0].piece.text(), answer);
        let mut seen = HashSet::new();
        assert!(found.hits.iter().all(|hit| seen.insert(hit.piece.id)));
        (small, big)
    };
    let (_, big) = two(false);
    let read = big.0.lock().unwrap();
    // The pool and six rows more, in two even halves.
    let sizes: Vec<(&str, usize)> = read.iter().map(|(q, t)| (q.as_str(), t.len())).collect();
    assert_eq!(sizes, [(question.text, 18), (others[0].as_str(), 18)]);

    let (small, big) = two(true);
    assert_eq!(small.0.lock().unwrap().len(), 2);
    let read = big.0.lock().unwrap();
    let second: usize = read.iter().map(|(_, texts)| texts.len()).sum();
    assert_eq!(second, settings.second_rows);
    let by_other = read.iter().find(|(q, _)| *q == others[0]).unwrap();
    assert!(by_other.1.iter().any(|text| text == answer));
}

#[test]
fn a_question_without_other_wordings_reads_the_pool_as_before() {
    let rig = Rig::new();
    for i in 0..60 {
        let text = format!("the walnut door sticks, note {i}");
        rig.transcript(&format!("c{i}"), "doors", &[&text, "yes"]);
    }
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let noted = Arc::new(Noted::default());
    let mut models = models(false);
    models.reranker = Some(noted.clone());
    let search = Search {
        store: &store,
        models: &models,
        settings: &settings,
        threads: 1,
    };
    let asked = plain("the walnut door sticks");
    search.run(&asked, None, &keep_all).unwrap();
    let read = noted.0.lock().unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].0, asked.text);
    let whole = 3; // rows that hold the whole question join the pool
    assert!((settings.pool..=settings.pool + whole).contains(&read[0].1.len()));
}

#[test]
fn a_store_full_of_tool_output_does_not_crowd_out_the_answer() {
    let rig = Rig::new();
    for i in 0..60 {
        rig.chunk(
            &format!("log{i}"),
            "doors",
            "2026-10-02T00:00:00Z",
            0,
            Speaker::ToolResult,
            &format!("walnut door sticks walnut door sticks log number {i}"),
        );
    }
    rig.transcript(
        "talk",
        "doors",
        &[
            "why does the walnut door stick",
            "humidity swells the walnut, so plane the latch side",
        ],
    );
    let settings = PartSettings {
        reranker: String::new(),
        pool: 8,
        ..PartSettings::default()
    };
    rig.pass(&settings);
    let (texts, found) = ask(
        &rig.store(),
        &settings,
        &plain("what about the walnut door that sticks"),
        None,
    );
    assert!(!found.reranked);
    assert!(texts.iter().any(|text| text.contains("humidity")));
    assert!(texts.iter().any(|text| text.contains("log number")));
}

#[test]
fn a_reranker_puts_the_answer_first_and_two_steps_keep_every_row() {
    let rig = Rig::new();
    for i in 0..20 {
        let text = format!("the walnut door number {i} is brown");
        rig.transcript(&format!("c{i}"), "doors", &[&text, "yes"]);
    }
    rig.transcript(
        "best",
        "doors",
        &["the walnut door sticks in humid summer weather", "plane it"],
    );
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let question = plain("which walnut door sticks in humid summer weather");
    let (texts, found) = ask(&store, &settings, &question, None);
    assert!(found.reranked);
    assert_eq!(texts[0], "the walnut door sticks in humid summer weather");
    assert!(found.hits[0].score > found.hits[1].score);

    let two = PartSettings {
        second_rows: 3,
        ..settings.clone()
    };
    let mut models = models(true);
    models.first = Some(Arc::new(WordCount));
    let search = Search {
        store: &store,
        models: &models,
        settings: &two,
        threads: 1,
    };
    let twice = search.run(&question, None, &keep_all).unwrap();
    assert_eq!(twice.hits.len(), found.hits.len());
    assert_eq!(twice.hits[0].piece.text(), texts[0]);
    assert!(twice.hits[3..].iter().all(|hit| hit.score == 0.0));
}

#[test]
fn a_project_scope_holds_for_words_vectors_and_exact_strings() {
    let rig = Rig::new();
    let said = "the walnut door sticks because of ERR_LATCH_0042 again";
    rig.transcript("a", "doors", &[said, "plane it"]);
    rig.transcript("b", "windows", &[said, "leave it"]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let literals = ["ERR_LATCH_0042".to_owned()];
    let question = Question {
        literals: &literals,
        ..plain("why does the walnut door stick")
    };
    let inside = |_: &str, project: &str| project == "windows";
    let (_, found) = ask(&store, &settings, &question, Some(&inside));
    assert!(!found.hits.is_empty());
    for hit in &found.hits {
        let (_, project) = store.conversation_of(hit.piece.body.conv).unwrap().unwrap();
        assert_eq!(project, "windows");
    }
}

#[test]
fn an_exact_string_leads_the_page_when_few_conversations_hold_it() {
    let rig = Rig::new();
    for i in 0..30 {
        let text = format!("the walnut door sticks, take number {i}, err latch and more");
        rig.transcript(&format!("c{i}"), "doors", &[&text, "yes"]);
    }
    rig.transcript(
        "exact",
        "doors",
        &[
            "unrelated words then /srv/Doors/err-latch_0042.log at the end",
            "ok",
        ],
    );
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let literals = ["/srv/doors/err-latch_0042.log".to_owned()];
    let question = Question {
        literals: &literals,
        ..plain("why does the walnut door stick")
    };
    let (texts, found) = ask(&store, &settings, &question, None);
    assert!(texts[0].contains("0042"), "{texts:?}");
    assert!(found.hits[0].literal && !found.hits[1].literal);
    // The same words with other punctuation are not the string.
    let literals = ["/srv/doors/err_latch-0042.log".to_owned()];
    let question = Question {
        literals: &literals,
        ..plain("why does the walnut door stick")
    };
    let (_, found) = ask(&store, &settings, &question, None);
    assert!(found.hits.iter().all(|hit| !hit.literal));
}

#[test]
fn a_whole_question_copied_from_a_conversation_finds_it() {
    let rig = Rig::new();
    for i in 0..12 {
        let text = format!("walnut door latch side question number {i} about sanding");
        rig.transcript(&format!("c{i}"), "doors", &[&text, "yes"]);
    }
    let said = "which side of the walnut door did we plane last June?";
    rig.transcript("asked", "doors", &[said, "the latch side"]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let (texts, _) = ask(&rig.store(), &settings, &plain(said), None);
    assert_eq!(texts[0], said);
}

#[test]
fn another_wording_finds_what_the_question_does_not_name() {
    let rig = Rig::new();
    for i in 0..40 {
        let text = format!("zebra crossing paint batch {i} arrived");
        rig.transcript(&format!("c{i}"), "roads", &[&text, "noted"]);
    }
    rig.transcript("t", "doors", &["swollen timber jams", "plane it"]);
    let settings = PartSettings {
        pool: 8,
        ..PartSettings::default()
    };
    rig.pass(&settings);
    let store = rig.store();
    let holds = |texts: &[String]| texts.iter().any(|text| text.contains("timber"));
    let (without, _) = ask(&store, &settings, &plain("zebra crossing paint"), None);
    assert!(!holds(&without));
    let others = ["swollen timber".to_owned()];
    let question = Question {
        others: &others,
        ..plain("zebra crossing paint")
    };
    let (with, _) = ask(&store, &settings, &question, None);
    assert!(holds(&with));
}

#[test]
fn a_row_the_screen_drops_gives_its_place_to_the_next() {
    let rig = Rig::new();
    for i in 0..12 {
        let text = format!("the walnut door sticks, note {i}");
        rig.transcript(&format!("c{i}"), "doors", &[&text, "yes"]);
    }
    let settings = PartSettings {
        pool: 8,
        depth: 12,
        ..PartSettings::default()
    };
    rig.pass(&settings);
    let store = rig.store();
    let models = models(true);
    let search = Search {
        store: &store,
        models: &models,
        settings: &settings,
        threads: 1,
    };
    let screen = |_: &PartStore, pieces: &[Piece]| {
        Ok(pieces
            .iter()
            .filter(|piece| piece.text().ends_with("note 3"))
            .map(|piece| piece.id)
            .collect())
    };
    let found = search
        .run(&plain("the walnut door sticks"), None, &screen)
        .unwrap();
    assert_eq!(found.hits.len(), 8);
    assert!(found
        .hits
        .iter()
        .all(|hit| !hit.piece.text().ends_with("note 3")));
}

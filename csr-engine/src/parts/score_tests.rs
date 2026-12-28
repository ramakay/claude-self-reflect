use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use super::super::super::language::AUTO;
use super::super::super::models::stand_ins::{WordCount, WordVectors};
use super::super::super::models::{Embedder, Loaded};
use super::super::super::recall::{Question, Search};
use super::super::super::{words, Kind, PartSettings, Role, Turn};
use super::super::{PartRow, PartStore};

/// Six rows and, beside each, the words it counts: "what", "did", "we" and
/// "do" are filler, the rest are not.
const ROWS: [(&str, usize); 6] = [
    ("walnut door sticks", 3),
    ("walnut walnut door", 3),
    ("what did we do walnut", 1),
    ("latch side paint hinge frame sand", 6),
    ("door", 1),
    ("door door door latch", 4),
];
/// The mean of the counts above: 18 words in 6 rows.
const AVERAGE: f64 = 3.0;

fn settings() -> PartSettings {
    PartSettings {
        embedder: "bge-small-en-v1.5".to_owned(),
        ..PartSettings::default()
    }
}

fn write(store: &mut PartStore, conversation: &str, texts: &[&str]) {
    let conv = store.conversation(conversation, "doors").unwrap();
    store
        .write_source(conversation, &texts.concat(), conv, &settings(), |take| {
            for (seq, text) in texts.iter().enumerate() {
                take(PartRow {
                    seq: seq as u32,
                    block: 0,
                    kind: Kind::Text,
                    role: Role::User,
                    turn: Turn::Prompt,
                    at: "2026-10-01T08:00:00Z".to_owned(),
                    byte: seq as u64,
                    text: (*text).to_owned(),
                })?;
            }
            Ok(())
        })
        .unwrap();
}

fn six(dir: &Path) -> PartStore {
    let mut store = PartStore::open_write(dir, &settings()).unwrap();
    write(&mut store, "six", &ROWS.map(|(text, _)| text));
    store
}

/// The pieces a query finds with their scores as the function gives them, best
/// first, equal ones by number.
fn scores(store: &PartStore, query: &str) -> Vec<(i64, f64)> {
    super::load(&store.db, &store.lengths).unwrap();
    let mut stmt = store
        .db
        .prepare("SELECT rowid, partscore(words) FROM words WHERE words MATCH ?1")
        .unwrap();
    let mut found: Vec<(i64, f64)> = stmt
        .query_map([query], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    found.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    found
}

/// The formula, for a row of `length` words that holds each phrase `times`
/// often, where `held` of `rows` rows hold that phrase.
fn by_hand(rows: f64, average: f64, length: usize, phrases: &[(usize, u32)]) -> f64 {
    phrases
        .iter()
        .map(|&(held, times)| {
            let held = held as f64;
            let weight = (1.0 + (rows - held + 0.5) / (held + 0.5)).ln();
            let times = f64::from(times);
            weight * times * 2.2 / (times + 1.2 * (0.25 + 0.75 * length as f64 / average))
        })
        .sum()
}

fn close(found: &[(i64, f64)], expected: &[(i64, f64)]) {
    let ids = |rows: &[(i64, f64)]| rows.iter().map(|row| row.0).collect::<Vec<_>>();
    assert_eq!(ids(found), ids(expected), "{found:?} {expected:?}");
    for (found, expected) in found.iter().zip(expected) {
        assert!(
            (found.1 - expected.1).abs() < 1e-9,
            "piece {}: {} and {}",
            found.0,
            found.1,
            expected.1
        );
    }
}

#[test]
fn the_length_of_a_row_leaves_the_filler_out() {
    for (text, length) in ROWS {
        assert_eq!(words::telling_lengths(text)[0], length, "{text}");
    }
    assert_eq!(
        words::telling_lengths("what did we do walnut door"),
        words::telling_lengths("walnut door")
    );
    // "que" is filler only to the list of many languages.
    assert_eq!(words::telling_lengths("que porta emperra"), [3, 2]);
}

#[test]
fn a_new_store_keeps_both_lists_until_it_has_its_model() {
    let texts = [
        "que porta walnut door",
        "walnut walnut door",
        "door por que",
    ];
    let auto = PartSettings {
        embedder: AUTO.to_owned(),
        ..settings()
    };
    let query = "\"walnut\" OR \"door\"";
    for embedder in ["multilingual-e5-small", "bge-small-en-v1.5"] {
        let named = PartSettings {
            embedder: embedder.to_owned(),
            ..settings()
        };
        let dir = tempfile::tempdir().unwrap();
        let mut chosen_later = PartStore::open_write(dir.path(), &auto).unwrap();
        write(&mut chosen_later, "talk", &texts);
        assert!(
            !chosen_later.lengths_ready().unwrap(),
            "no list is named yet"
        );
        chosen_later.fit_lengths(embedder).unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut known = PartStore::open_write(other.path(), &named).unwrap();
        write(&mut known, "talk", &texts);
        close(&scores(&chosen_later, query), &scores(&known, query));
        let blocks: i64 = chosen_later
            .db
            .query_row("SELECT count(*) FROM lens", [], |r| r.get(0))
            .unwrap();
        assert_eq!(blocks, 1, "the other list's lengths are gone");
    }
}

#[test]
fn six_rows_score_as_worked_out_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let store = six(dir.path());
    // "walnut" is in rows 1, 2 and 3; "door" in 1, 2, 5 and 6, more than half.
    let row = |id: i64, phrases: &[(usize, u32)]| {
        (id, by_hand(6.0, AVERAGE, ROWS[id as usize - 1].1, phrases))
    };
    let mut expected = vec![
        row(1, &[(3, 1), (4, 1)]),
        row(2, &[(3, 2), (4, 1)]),
        row(3, &[(3, 1)]),
        row(5, &[(4, 1)]),
        row(6, &[(4, 3)]),
    ];
    expected.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    close(&scores(&store, "\"walnut\" OR \"door\""), &expected);
    // One number written out: door in row 5, four rows of six hold it.
    let door = scores(&store, "\"door\"");
    let five = door.iter().find(|row| row.0 == 5).unwrap().1;
    assert!((five - 0.607_520_034_111_443).abs() < 1e-9, "{five}");
    assert!(door.iter().all(|row| row.1 > 0.0), "a common word adds");
    // Two forms of one stem are two phrases and count twice.
    let twice = scores(&store, "\"door\" OR \"doors\"");
    let both = twice.iter().find(|row| row.0 == 5).unwrap().1;
    assert!((both - 2.0 * five).abs() < 1e-9);
}

#[test]
fn a_phrase_of_filler_words_is_still_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = six(dir.path());
    let query = words::phrase("what did we do").unwrap();
    let found = scores(&store, &query);
    assert_eq!(found.iter().map(|row| row.0).collect::<Vec<_>>(), [3]);
}

#[test]
fn matches_hands_over_the_score_higher_for_better() {
    let dir = tempfile::tempdir().unwrap();
    let store = six(dir.path());
    let mut found = Vec::new();
    store
        .matches("\"door\"", |id, score| found.push((id, f64::from(score))))
        .unwrap();
    let exact = scores(&store, "\"door\"");
    for (id, score) in found {
        let other = exact.iter().find(|row| row.0 == id).unwrap().1;
        assert!(score > 0.0 && (score - other).abs() < 1e-6);
    }
}

#[test]
fn changed_new_and_deleted_pieces_keep_the_lengths_right() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = six(dir.path());
    write(&mut store, "other", &["hinge hinge", "walnut frame"]);
    // Change one row and drop one of the first conversation.
    let mut texts = ROWS.map(|(text, _)| text).to_vec();
    texts[0] = "walnut door sticks in the summer heat";
    texts.pop();
    write(&mut store, "six", &texts);
    let gone = store.conversation("other", "doors").unwrap();
    store.forget_conversation(gone).unwrap();
    // The same five texts alone score the same.
    let fresh = tempfile::tempdir().unwrap();
    let mut alone = PartStore::open_write(fresh.path(), &settings()).unwrap();
    write(&mut alone, "six", &texts);
    let only = |rows: Vec<(i64, f64)>| rows.into_iter().map(|row| row.1).collect::<Vec<_>>();
    let query = "\"walnut\" OR \"door\"";
    let (kept, new) = (only(scores(&store, query)), only(scores(&alone, query)));
    assert_eq!(kept.len(), new.len());
    for (a, b) in kept.iter().zip(&new) {
        assert!((a - b).abs() < 1e-9, "{kept:?} {new:?}");
    }
}

#[test]
fn a_store_without_lengths_is_an_error_until_a_pass_fills_them() {
    let dir = tempfile::tempdir().unwrap();
    let store = six(dir.path());
    let query = "\"walnut\" OR \"door\"";
    let before = scores(&store, query);
    store
        .vectors
        .embed(&[(1, &[0.1; 384][..]), (2, &[0.2; 384][..])])
        .unwrap();
    let vectors = std::fs::read(dir.path().join("vectors.bin")).unwrap();
    // As an earlier build left it: words, heads and vectors, no lengths.
    store
        .db
        .execute_batch("DELETE FROM lens; DELETE FROM meta WHERE key='lens';")
        .unwrap();
    drop(store);
    let read = PartStore::open_read(dir.path()).unwrap().unwrap();
    assert!(!read.lengths_ready().unwrap(), "such a store is not ready");
    let asked = read.matches(query, |_, _| {});
    assert!(asked.unwrap_err().to_string().contains("no word lengths"));
    drop(read);
    let store = PartStore::open_write(dir.path(), &settings()).unwrap();
    assert!(store.lengths_ready().unwrap());
    close(&scores(&store, query), &before);
    assert_eq!(
        std::fs::read(dir.path().join("vectors.bin")).unwrap(),
        vectors
    );
}

#[test]
fn what_is_committed_after_a_search_began_does_not_fail_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = six(dir.path());
    let read = PartStore::open_read(dir.path()).unwrap().unwrap();
    super::load(&read.db, &read.lengths).unwrap();
    write(&mut writer, "later", &["walnut door"]);
    let walnut = |store: &PartStore| {
        let mut found = 0;
        store
            .matches("\"walnut\"", |_, _| found += 1)
            .map(|()| found)
    };
    assert_eq!(walnut(&read).unwrap(), 3, "the search's own snapshot");
    assert_eq!(read.pieces(&[7]).unwrap().len(), 0);
    let next = PartStore::open_read(dir.path()).unwrap().unwrap();
    assert_eq!(walnut(&next).unwrap(), 4);
}

/// Questions with other wordings, each on a handle of its own, while a builder
/// writes and embeds one conversation after another.
#[test]
fn searches_go_on_while_a_builder_writes() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = six(dir.path());
    let done = Arc::new(AtomicBool::new(false));
    let finished = Arc::clone(&done);
    let writing = std::thread::spawn(move || {
        let mut upto = 0;
        for n in 0..200 {
            let text = format!("walnut door number {n} sticks at the latch");
            write(&mut writer, &format!("c{n}"), &[&text]);
            let new = writer.next_waiting(upto, 100).unwrap();
            let texts: Vec<&str> = new.iter().map(|piece| piece.text()).collect();
            let vectors = WordVectors.passages(&texts).unwrap();
            let rows: Vec<(i64, &[f32])> = new
                .iter()
                .zip(&vectors)
                .map(|(piece, vector)| (piece.id, vector.as_slice()))
                .collect();
            writer.vectors.embed(&rows).unwrap();
            upto = new.last().map_or(upto, |piece| piece.id);
        }
        finished.store(true, Ordering::SeqCst);
    });
    let models = Loaded {
        embedder: Arc::new(WordVectors),
        first: None,
        reranker: Some(Arc::new(WordCount)),
        ranker: "a stand-in".to_owned(),
    };
    let others = [
        "the door that sticks".to_owned(),
        "walnut at the latch".to_owned(),
    ];
    let question = Question {
        text: "why does the walnut door stick",
        others: &others,
        literals: &[],
        limit: 5,
    };
    let mut asked = 0;
    while !done.load(Ordering::SeqCst) || asked < 20 {
        let store = PartStore::open_read(dir.path()).unwrap().unwrap();
        let settings = settings();
        let search = Search {
            store: &store,
            models: &models,
            settings: &settings,
            threads: 1,
        };
        let found = search.run(&question, None, &|_, _| Ok(Default::default()));
        assert!(found.is_ok(), "{:?}", found.err());
        asked += 1;
    }
    writing.join().unwrap();
}

#[test]
fn a_piece_the_lengths_do_not_know_fails_the_search() {
    let dir = tempfile::tempdir().unwrap();
    let store = six(dir.path());
    store
        .db
        .execute("INSERT INTO words(rowid, text) VALUES(9000, 'walnut')", [])
        .unwrap();
    assert!(store.matches("\"walnut\"", |_, _| {}).is_err());
}

/// The keyword stage on a copy of a large store, before and after. Set
/// `CSR_KW_STORE` to the copy's index folder and `CSR_KW_QUESTIONS` to a file of
/// one question a line.
#[test]
#[ignore = "run by hand on a copy of a store"]
fn keyword_speed_on_a_large_store() {
    let dir = std::path::PathBuf::from(std::env::var_os("CSR_KW_STORE").unwrap());
    let asked = std::fs::read_to_string(std::env::var_os("CSR_KW_QUESTIONS").unwrap()).unwrap();
    let began = Instant::now();
    let mut settings = PartSettings::for_questions(dir.parent().unwrap()).unwrap();
    if settings.embedder == super::super::super::language::AUTO {
        settings = self::settings();
    }
    let store = PartStore::open_write(&dir, &settings).unwrap();
    println!("lengths filled in {:.0} s", began.elapsed().as_secs_f64());
    let timed = |sql: &str, query: &str| -> (f64, usize) {
        let began = Instant::now();
        let mut rows = 0;
        let mut stmt = store.db.prepare_cached(sql).unwrap();
        let mut found = stmt.query([query]).unwrap();
        while let Some(row) = found.next().unwrap() {
            let (_, _): (i64, f64) = (row.get(0).unwrap(), row.get(1).unwrap());
            rows += 1;
        }
        (began.elapsed().as_secs_f64() * 1000.0, rows)
    };
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for question in asked.lines().filter(|line| !line.trim().is_empty()) {
        let query = words::any_of(&words::question(question, false)).unwrap();
        let bm25 = "SELECT rowid, bm25(words) FROM words WHERE words MATCH ?1";
        let ours = "SELECT rowid, partscore(words) FROM words WHERE words MATCH ?1";
        // Once each to warm the pages, then timed. A question opens a store of
        // its own, so the lengths are read each time.
        timed(bm25, &query);
        let (ms, rows) = timed(bm25, &query);
        before.push(ms);
        super::forget(&store.lengths);
        let began = Instant::now();
        super::load(&store.db, &store.lengths).unwrap();
        let load = began.elapsed().as_secs_f64() * 1000.0;
        let (ms, _) = timed(ours, &query);
        after.push(ms + load);
        println!(
            "{rows} rows: bm25 {:.0} ms, partscore {:.0} ms of which lengths {:.0} ms",
            before[before.len() - 1],
            ms + load,
            load
        );
    }
    for (name, mut times) in [("bm25", before), ("partscore", after)] {
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: typical {:.0} ms, slowest {:.0} ms",
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
}

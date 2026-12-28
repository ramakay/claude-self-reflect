use super::*;
use crate::import::provenance_backfill::{backfill, backfill_due, ProvenanceBackfillStats};
use std::path::PathBuf;

struct Store {
    root: tempfile::TempDir,
    storage: Storage,
}

fn said(words: &str) -> String {
    let content = format!("said {words}");
    let message = serde_json::json!({"type":"user","uuid":words,"message":{"content":content}});
    format!("{message}\n")
}

impl Store {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(&root.path().join("csr-engine.db")).unwrap();
        Self { root, storage }
    }
    fn file(&self, conversation: &str) -> PathBuf {
        self.root.path().join(format!("{conversation}.jsonl"))
    }
    /// Chunks of a conversation, one for each of `words`, and a transcript that holds `there`.
    fn import(&self, conversation: &str, words: &[&str], there: &[&str]) {
        let text: String = there.iter().map(|w| said(w)).collect();
        std::fs::write(self.file(conversation), text).unwrap();
        for (seq, words) in words.iter().enumerate() {
            let chunk = crate::import::ConversationChunk {
                id: format!("{conversation}-{words}"),
                conversation_id: conversation.into(),
                project_name: "demo".into(),
                timestamp: "2026-12-25T00:00:00Z".into(),
                content: format!("said {words}"),
                message_count: 1,
                summary: None,
                author: crate::provenance::Speaker::User,
                seq,
                is_sidechain: false,
            };
            self.storage.insert_chunk(&chunk, &[0.1; 4]).unwrap();
        }
        let file = self.file(conversation);
        let count = words.len();
        self.storage
            .mark_file_imported_with_suppression(&file, count, Default::default())
            .unwrap();
    }
    /// The transcript was written `ahead` of now.
    fn written(&self, conversation: &str, there: &[&str], ahead: Duration) {
        let text: String = there.iter().map(|w| said(w)).collect();
        std::fs::write(self.file(conversation), text).unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(self.file(conversation))
            .unwrap();
        file.set_modified((Utc::now() + ahead).into()).unwrap();
    }
    fn pass(&self, now: DateTime<Utc>) -> ProvenanceBackfillStats {
        backfill_due(&self.storage, self.root.path(), 2_000, now).unwrap()
    }
    fn sql(&self, statement: &str) -> usize {
        let run = |conn: &Connection| Ok(conn.execute(statement, [])?);
        self.storage.with_connection(run).unwrap()
    }
    fn found(&self, chunk: &str) -> bool {
        let ask = "SELECT EXISTS (SELECT 1 FROM chunk_spans s JOIN provenance_events e
             USING(event_id) WHERE s.chunk_id = ?1 AND e.receipt_kind = 'jsonl')";
        let run = |conn: &Connection| Ok(conn.query_row(ask, [chunk], |r| r.get(0))?);
        self.storage.with_connection(run).unwrap()
    }
}

/// No text of a chunk can be read any more: a pass that asks for one fails.
const NO_TEXT: &str = "UPDATE chunks SET content = x'ff'";

#[test]
fn chunks_not_found_in_an_unchanged_transcript_cost_no_text() {
    let store = Store::new();
    for conversation in ["a", "b", "c"] {
        store.import(conversation, &["gone", "lost"], &["other"]);
    }
    backfill(&store.storage, store.root.path(), 2_000, false).unwrap();
    store.sql(NO_TEXT);
    let now = Utc::now();
    assert_eq!(store.pass(now), ProvenanceBackfillStats::default());
    // The next one, and one after a week that looks at the whole store.
    assert_eq!(store.pass(now), ProvenanceBackfillStats::default());
    let later = now + Duration::days(FULL_LOOK_DAYS);
    assert_eq!(store.pass(later), ProvenanceBackfillStats::default());
}

#[test]
fn a_transcript_that_changed_is_looked_through_and_no_other() {
    let store = Store::new();
    store.import("a", &["gone"], &["other"]);
    store.import("b", &["back", "lost", "there"], &["there"]);
    let now = Utc::now();
    assert_eq!(store.pass(now).chunks_scanned, 4);
    assert!(store.found("b-there") && !store.found("b-back"));
    store.written("b", &["there", "back"], Duration::minutes(5));
    store.sql("UPDATE chunks SET content = x'ff' WHERE conversation_id = 'a' OR id = 'b-there'");
    // What was not found is not looked for again on the same day.
    assert_eq!(store.pass(now + Duration::hours(1)).chunks_scanned, 0);
    let next_day = now + Duration::hours(RETRY_HOURS);
    let stats = store.pass(next_day);
    assert_eq!((stats.chunks_scanned, stats.chunks_reconstructed), (2, 1));
    assert!(store.found("b-back") && !store.found("b-lost"));
}

/// A session that goes on makes its transcript newer all the time. The same chunks were tried,
/// and written, at every pass.
#[test]
fn a_transcript_that_grows_is_tried_once_a_day() {
    let store = Store::new();
    store.import("live", &["lost"], &["one"]);
    let now = Utc::now();
    assert_eq!(store.pass(now).chunks_written, 1);
    for minutes in 1..30 {
        store.written("live", &["one", "more"], Duration::minutes(minutes));
        let stats = store.pass(now + Duration::minutes(5 * minutes));
        assert_eq!(stats, ProvenanceBackfillStats::default(), "pass {minutes}");
    }
    let stats = store.pass(now + Duration::hours(RETRY_HOURS));
    assert_eq!((stats.chunks_scanned, stats.chunks_written), (1, 1));
}

/// New chunks that are not found either do not put off the day of the first one.
#[test]
fn a_conversation_that_gets_new_chunks_is_still_tried_after_a_day() {
    let store = Store::new();
    store.import("live", &["first"], &["one"]);
    let now = Utc::now();
    assert_eq!(store.pass(now).chunks_scanned, 1);
    for hour in 1..24 {
        store.import("live", &[&format!("new{hour}")], &["one"]);
        let stats = store.pass(now + Duration::hours(hour));
        assert_eq!(stats.chunks_scanned, 1, "hour {hour}");
    }
    store.written("live", &["first"], Duration::minutes(5));
    let stats = store.pass(now + Duration::hours(RETRY_HOURS));
    assert_eq!((stats.chunks_scanned, stats.chunks_reconstructed), (24, 1));
    assert!(store.found("live-first"));
}

#[test]
fn a_new_chunk_is_looked_for_once() {
    let store = Store::new();
    store.import("a", &["there"], &["there"]);
    let now = Utc::now();
    assert_eq!(store.pass(now).chunks_reconstructed, 1);
    store.import("b", &["there", "lost"], &["there"]);
    let stats = store.pass(now + Duration::minutes(5));
    assert_eq!((stats.chunks_scanned, stats.chunks_reconstructed), (2, 1));
    assert!(store.found("b-there"));
    store.sql(NO_TEXT);
    let changes = |store: &Store| {
        let run = |conn: &Connection| Ok(conn.total_changes());
        store.storage.with_connection(run).unwrap()
    };
    let before = changes(&store);
    let stats = store.pass(now + Duration::minutes(10));
    assert_eq!(stats, ProvenanceBackfillStats::default());
    assert_eq!(changes(&store), before, "nothing to keep, nothing written");
}

/// More new chunks than one pass takes: each pass goes on where the last one stopped, over all of
/// them after a full look and over the log after that.
#[test]
fn many_new_chunks_take_several_passes_and_none_is_left_out() {
    let store = Store::new();
    let names: Vec<String> = (0..25).map(|n| format!("w{n}")).collect();
    let words: Vec<&str> = names.iter().map(String::as_str).collect();
    store.import("a", &words[..13], &words);
    let now = Utc::now();
    let pass = || backfill_due(&store.storage, store.root.path(), 8, now).unwrap();
    assert_eq!(pass().chunks_reconstructed, 4);
    store.import("b", &words, &words);
    let mut found = 4;
    for _ in 0..12 {
        found += pass().chunks_reconstructed;
    }
    assert_eq!(found, 13 + 25);
}

/// A pass takes no more than it may, whatever waits. One very large conversation takes a part of
/// it; the others have their turn beside it, and it is gone on with where it stopped.
#[test]
fn a_large_conversation_takes_several_passes_and_starves_no_other() {
    let store = Store::new();
    let names: Vec<String> = (10..70).map(|n| format!("w{n}")).collect();
    let words: Vec<&str> = names.iter().map(String::as_str).collect();
    store.import("a-large", &words, &["other"]);
    let small: Vec<String> = (0..6).map(|n| format!("small{n}")).collect();
    for conversation in &small {
        store.import(conversation, &["x"], &["other"]);
    }
    let now = Utc::now();
    let pass = |now| backfill_due(&store.storage, store.root.path(), 16, now).unwrap();
    while pass(now).chunks_scanned > 0 {}
    // Half of the large one is there now, and all of the small ones.
    store.written("a-large", &words[..30], Duration::minutes(5));
    for conversation in &small {
        store.written(conversation, &["x"], Duration::minutes(5));
    }
    let next_day = now + Duration::hours(RETRY_HOURS);
    let mut scanned = Vec::new();
    for _ in 0..40 {
        let stats = pass(next_day);
        assert!(stats.chunks_scanned <= 16, "{}", stats.chunks_scanned);
        scanned.push(stats.chunks_scanned);
        if scanned.len() == 2 {
            let found = small.iter().filter(|c| store.found(&format!("{c}-x")));
            assert_eq!(found.count(), 6, "the small ones waited");
        }
    }
    // Each chunk once: the place in the large one was kept from pass to pass.
    assert_eq!(scanned.iter().sum::<usize>(), 60 + 6, "{scanned:?}");
    let there = |word: &&&str| store.found(&format!("a-large-{word}"));
    assert_eq!(words.iter().filter(there).count(), 30);
}

/// What another program wrote is seen by the full look, and a mark that is ahead of the log of a
/// store that was put back is not believed.
#[test]
fn a_full_look_comes_after_a_week_or_on_a_shorter_log() {
    let store = Store::new();
    store.import("a", &["back"], &["other"]);
    let now = Utc::now();
    store.pass(now);
    store.written("a", &["back"], Duration::minutes(5));
    assert_eq!(store.pass(now).chunks_scanned, 0);
    let ahead = Place {
        looked_at: Some(now),
        seq: 1_000_000,
        ..Place::default()
    };
    let json = serde_json::to_string(&ahead).unwrap();
    store.storage.set_meta(PLACE_META_KEY, &json).unwrap();
    assert_eq!(store.pass(now).chunks_reconstructed, 1);
    let place: Place = kept(&store.storage, PLACE_META_KEY).unwrap().unwrap();
    assert!(place.seq < 1_000 && place.after.is_none());

    // A failure the mark does not know of.
    store.import("b", &["back"], &["other"]);
    assert_eq!(store.pass(now).chunks_scanned, 1);
    let empty = r#"{"failed":{}}"#;
    store.storage.set_meta(MARK_META_KEY, empty).unwrap();
    store.written("b", &["back"], Duration::minutes(5));
    let found = |days| store.pass(now + Duration::days(days)).chunks_reconstructed;
    assert_eq!(found(FULL_LOOK_DAYS - 1), 0);
    assert_eq!(found(FULL_LOOK_DAYS), 1);
}

/// The rows a full look chooses are those the statement for the whole store gives, once the ones
/// whose transcript did not change are taken out: what the daemon did before.
#[test]
fn the_same_rows_are_chosen_as_by_going_through_all_of_them() {
    let store = Store::new();
    for n in 0..12 {
        let name = format!("s{n}");
        store.import(&name, &["lost", "there", "late"], &["there"]);
    }
    backfill(&store.storage, store.root.path(), 7, false).unwrap();
    for n in [2, 5, 11] {
        store.written(&format!("s{n}"), &["there", "late"], Duration::minutes(5));
    }
    store.import("new", &["x", "y"], &["x"]);
    let root = store.root.path();
    let storage = &store.storage;
    let all = storage.list_provenance_backfill_candidates(None, 9_999, true);
    let before: Vec<_> = all
        .unwrap()
        .into_iter()
        .filter(|row| row.failure_observed_at.is_none() || source_is_newer(root, row))
        .collect();
    assert_eq!(before.len(), 3 * 2 + 2);
    let due = find(storage, storage, root, 2_000, Utc::now()).unwrap();
    assert_eq!(due.rows, before);
}

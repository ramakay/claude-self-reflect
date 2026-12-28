use super::*;
use crate::parts::build::tests::Rig;
use crate::parts::models::stand_ins::{WordCount, WordVectors};
use crate::parts::models::{Loaded, Reranker};

fn held() -> Loaded {
    Loaded {
        embedder: Arc::new(WordVectors),
        first: None,
        reranker: Some(Arc::new(WordCount) as Arc<dyn Reranker>),
        ranker: "a stand-in".to_owned(),
    }
}

struct Room {
    storage: Arc<Storage>,
    _dir: tempfile::TempDir,
    store: PartStore,
    settings: PartSettings,
}

fn room(fill: impl FnOnce(&Rig)) -> Room {
    let rig = Rig::new();
    fill(&rig);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let Rig { dir, storage } = rig;
    Room {
        storage: Arc::new(storage),
        _dir: dir,
        store,
        settings,
    }
}

impl Room {
    fn ask(&self, query: &str, change: impl FnOnce(&mut Asked<'_>)) -> String {
        let hints = Hints::default();
        let mut asked = Asked {
            storage: &self.storage,
            store: &self.store,
            settings: &self.settings,
            query,
            limit: 5,
            skip: 0,
            after_first: false,
            project: Some("all"),
            hints: &hints,
            live: None,
        };
        change(&mut asked);
        asked.page(&held()).unwrap()
    }
}

/// The conversations of the page's entries, in order.
fn conversations(page: &str) -> Vec<String> {
    page.split("<cid>")
        .skip(1)
        .map(|rest| rest.split('<').next().unwrap().to_owned())
        .collect()
}

fn doors(rig: &Rig) {
    for i in 0..12 {
        let text = format!("note {i}: the walnut door has a brass handle");
        rig.transcript(&format!("c{i:02}"), "doors", &[&text, "yes"]);
    }
    rig.transcript(
        "answer",
        "doors",
        &[
            "the walnut door sticks in humid summer weather",
            "plane the latch side",
        ],
    );
}

const ASK: &str = "does the walnut door stick in humid summer weather";

#[test]
fn the_answer_leads_with_its_chunk_and_the_page_is_known_as_csrs_own() {
    let room = room(doors);
    let page = room.ask(ASK, |_| {});
    assert_eq!(conversations(&page)[0], "answer", "{page}");
    assert!(page.contains("<id>answer-0</id>"), "{page}");
    assert!(page.contains("<index>message-parts</index>"), "{page}");
    // A page that lands in a transcript must be known as CSR's own output.
    assert!(crate::import::contamination::is_csr_tool_payload(&page));
    assert!(crate::import::contamination::is_whole_search_envelope(
        &page
    ));
}

#[test]
fn a_page_from_words_alone_finds_the_answer_and_says_so() {
    let rig = Rig::new();
    doors(&rig);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let pace = crate::parts::build::Pace {
        rest: 0.0,
        stop: &stop,
        say: &|_| {},
    };
    let settings = PartSettings::default();
    crate::parts::build::run(
        &rig.storage,
        rig.dir.path(),
        &settings,
        &|_| {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(Box::new(WordVectors) as Box<dyn crate::parts::models::Embedder>)
        },
        &pace,
    )
    .unwrap();
    let store = rig.store();
    assert!(!store.vectors_complete().unwrap());
    let Rig { dir, storage } = rig;
    let room = Room {
        storage: Arc::new(storage),
        _dir: dir,
        store,
        settings,
    };
    let page = room.ask(ASK, |_| {});
    assert_eq!(conversations(&page)[0], "answer", "{page}");
    assert!(
        page.contains("<vectors>0% of passages are searched by meaning so far"),
        "{page}"
    );
    assert!(crate::import::contamination::is_whole_search_envelope(
        &page
    ));
}

#[test]
fn a_prompt_that_only_asks_is_found_with_its_answer() {
    let room = room(|rig| {
        doors(rig);
        rig.transcript(
            "asked",
            "doors",
            &[
                "why does the walnut door stick in summer?",
                "the latch side swells",
            ],
        );
    });
    let page = room.ask("why does the walnut door stick in summer weather", |_| {});
    assert_eq!(conversations(&page)[0], "asked", "{page}");
    assert!(page.contains("the latch side swells"), "{page}");
}

#[test]
fn a_project_scope_shows_no_other_project() {
    let room = room(|rig| {
        doors(rig);
        rig.transcript(
            "window",
            "windows",
            &["the walnut door sticks in humid summer weather", "no"],
        );
    });
    let page = room.ask(ASK, |asked| asked.project = Some("windows"));
    assert_eq!(conversations(&page), ["window"]);
}

#[test]
fn the_live_chat_stands_behind_every_other_row() {
    let room = room(doors);
    let first = |page: &str| conversations(page)[0].clone();
    assert_eq!(first(&room.ask(ASK, |_| {})), "answer");
    let page = room.ask(ASK, |asked| asked.live = Some("answer"));
    assert!(
        !conversations(&page).contains(&"answer".to_owned()),
        "{page}"
    );
}

#[test]
fn a_resolved_row_goes_behind_and_keeps_its_note() {
    let room = room(|rig| {
        rig.transcript(
            "answer",
            "doors",
            &["the walnut door sticks in humid summer weather", "ok"],
        );
        rig.transcript(
            "other",
            "doors",
            &["the walnut door has a brass handle", "ok"],
        );
    });
    room.storage
        .insert_resolutions(
            &["answer-0".to_owned()],
            "resolved",
            "the door was planed",
            None,
            crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED,
        )
        .unwrap();
    let page = room.ask(ASK, |_| {});
    let order = conversations(&page);
    assert_eq!(order.last().map(String::as_str), Some("answer"), "{page}");
    assert!(page.contains("<resolution>") && page.contains("the door was planed"));
}

#[test]
fn a_conversation_deleted_since_the_last_pass_is_not_shown() {
    let room = room(doors);
    room.storage
        .delete_chunks_for_conversation("answer")
        .unwrap();
    let page = room.ask(ASK, |_| {});
    assert!(!page.contains("humid summer weather]"), "{page}");
    assert!(!conversations(&page).contains(&"answer".to_owned()));
}

#[test]
fn csrs_own_output_never_takes_a_place() {
    let printed = "🎯 RESULTS: 1 match (good relevance, top score: 0.8)\n⚡ PERFORMANCE: 9ms (1 collection searched)\n\n<search>\n  <results>\n    <r rank=\"1\"><excerpt><![CDATA[the walnut door sticks in humid summer weather]]></excerpt></r>\n  </results>\n  <meta>\n    <q>q</q>\n  </meta>\n</search>";
    let room = room(|rig| {
        doors(rig);
        rig.chunk(
            "printed",
            "doors",
            "2026-10-02T00:00:00Z",
            0,
            Speaker::ToolResult,
            printed,
        );
    });
    let page = room.ask(ASK, |_| {});
    assert!(!conversations(&page).contains(&"printed".to_owned()));
}

#[test]
fn the_hint_lines_of_a_weak_page_fit_inside_the_limit_too() {
    // No sentence twice, so no two pieces are the same words.
    let long: String = (0..60)
        .map(|n| format!("The latch side swells first, so plane board {n} by two millimetres. "))
        .collect();
    let room = room(|rig| {
        for i in 0..10 {
            let text = format!("note {i}: {long}");
            rig.transcript(&format!("c{i}"), "doors", &[&text, &long, "ok"]);
        }
    });
    let hints = Hints::new("latch side", Some(vec!["swollen edge".into()]), None, None);
    let mut settings = room.settings.clone();
    settings.page_chars = 6_000;
    let asked = Asked {
        storage: &room.storage,
        store: &room.store,
        settings: &settings,
        query: "latch side",
        limit: 8,
        skip: 0,
        after_first: false,
        project: Some("all"),
        hints: &hints,
        live: None,
    };
    let page = asked.page(&held()).unwrap();
    let whole = hints.advise(page).chars().count();
    assert!(whole <= 6_000 - RESERVE && whole > 5_000, "{whole}");
}

/// The pages after the first go on where it stopped, in its order, and end.
#[test]
fn pages_that_follow_each_other_show_every_entry_once_in_one_order() {
    let room = room(doors);
    let whole = conversations(&room.ask(ASK, |asked| asked.limit = 8));
    assert_eq!(whole.len(), 8, "premise: {whole:?}");
    let default_more = room.ask(ASK, |asked| {
        asked.skip = page_offset(None, asked.settings);
        asked.limit = 3;
    });
    assert!(
        default_more.contains("<offset>8</offset>"),
        "{default_more}"
    );
    assert!(conversations(&default_more)
        .iter()
        .all(|cid| !whole.contains(cid)));
    let mut settings = room.settings.clone();
    settings.kept = 6;
    assert_eq!(page_offset(None, &settings), 6);
    assert_eq!(page_offset(Some(2), &settings), 2);
    let mut seen = conversations(&room.ask(ASK, |_| {}));
    assert_eq!(seen.len(), 5);
    loop {
        let skip = seen.len();
        let page = room.ask(ASK, |asked| (asked.skip, asked.limit) = (skip, 3));
        let next = conversations(&page);
        if next.is_empty() {
            assert!(page.contains(&format!("No results at offset {skip}")));
            break;
        }
        let (rank, offset) = (skip + 1, format!("<offset>{skip}</offset>"));
        assert!(page.contains(&format!("<r rank=\"{rank}\"")), "{page}");
        assert!(page.contains(&offset), "{page}");
        let known = crate::import::contamination::is_whole_search_envelope(&page);
        assert!(known, "not known as CSR's own: {page}");
        seen.extend(next);
    }
    assert_eq!(seen[..8], whole);
    let different: HashSet<&String> = seen.iter().collect();
    assert_eq!(different.len(), seen.len(), "an entry came twice: {seen:?}");
    assert_eq!(seen.len(), 13, "every conversation was reached: {seen:?}");
}

/// The entry holds two found passages. A reader counts one, so the second must
/// not open the next page.
#[test]
fn an_exchange_shown_as_one_entry_does_not_open_the_next_page() {
    // Each half is longer than a piece, so its first words open a piece of
    // their own: two pieces answer the question equally well.
    let sticks = |side: &str| {
        let filler = format!("plane the {side} board");
        long(&format!("{STICKS} on the {side}"), &filler)
    };
    assert!(sticks("latch side").len() > PartSettings::default().piece_chars);
    let room = room(|rig| {
        doors(rig);
        let both = format!("{}{}", sticks("latch side"), sticks("hinge side"));
        rig.transcript("long", "doors", &[&both, "ok"]);
    });
    let first = room.ask(ASK, |asked| asked.limit = 3);
    let shown = conversations(&first);
    assert!(shown.contains(&"long".to_owned()), "premise: {first}");
    assert!(shown.len() < 3, "premise: two rows are one entry: {first}");
    let next = room.ask(ASK, |asked| asked.skip = shown.len());
    let next = conversations(&next);
    assert!(!next.is_empty());
    let again = next.iter().any(|id| shown.contains(id));
    assert!(!again, "{shown:?} {next:?}");
}

/// `count` conversations in which the prompt and the answer both match: two
/// rows of the pool, one entry of the page.
fn doubles(rig: &Rig, count: usize) {
    for i in 0..count {
        let asked = format!("walnut door {i}: does it stick in summer weather");
        let answer = format!("walnut door {i}: in summer weather it does stick");
        rig.transcript(&format!("d{i:02}"), "doors", &[&asked, &answer]);
    }
}

/// The page asks for eight results and a project of ten short talks has them.
#[test]
fn a_small_project_fills_the_page_that_was_asked_for() {
    let room = room(|rig| doubles(rig, 10));
    let page = room.ask(ASK, |asked| asked.limit = 8);
    assert_eq!(conversations(&page).len(), 8, "{page}");
    assert!(page.contains("<count>8</count>"), "{page}");
}

/// One talk about one thing: an order in it, or its lift, must not be missing
/// from a page that is mostly empty.
#[test]
fn past_the_limit_the_messages_of_a_small_project_stand_beside_the_entries() {
    let texts: Vec<String> = (0..12)
        .map(|i| format!("walnut door step {i}: sand it in summer weather"))
        .collect();
    let said: Vec<&str> = texts.iter().map(String::as_str).collect();
    let small = room(|rig| {
        rig.transcript("talk", "doors", &said);
    });
    let page = small.ask(ASK, |asked| asked.limit = 3);
    assert_eq!(conversations(&page).len(), 3, "{page}");
    for text in &texts {
        assert_eq!(page.matches(text.as_str()).count(), 1, "{text} in {page}");
    }
}

/// The rows of a large project stay as they were ranked, and the next page
/// goes on behind the entries they made, also when no number is given.
#[test]
fn the_next_page_leaves_out_nothing_a_merged_first_page_did_not_show() {
    let room = room(|rig| doubles(rig, 40));
    let first = conversations(&room.ask(ASK, |asked| asked.limit = 8));
    assert!(first.len() < 8, "premise: rows were merged: {first:?}");
    let next = room.ask(ASK, |asked| {
        (asked.skip, asked.limit) = (page_offset(None, asked.settings), 3);
        asked.after_first = true;
    });
    let offset = format!("<offset>{}</offset>", first.len());
    assert!(next.contains(&offset), "{offset} in {next}");
    let same = room.ask(ASK, |asked| (asked.skip, asked.limit) = (first.len(), 3));
    assert_eq!(conversations(&next), conversations(&same));
}

const STICKS: &str = "the walnut door sticks in humid summer weather";

/// The page the chunk search gives for the same store, by its words.
async fn chunk_page(room: &Room, query: &str) -> String {
    chunk_page_of(room, query, 20).await
}

async fn chunk_page_of(room: &Room, query: &str, limit: usize) -> String {
    let search = Arc::new(tokio::sync::RwLock::new(crate::search::SearchEngine::new(
        10,
    )));
    crate::mcp::tools::keyword_fallback(
        &room.storage,
        &search,
        query,
        limit,
        Some("all"),
        crate::mcp::tools::KeywordTool::Recall,
    )
    .await
    .unwrap()
}

/// Install a claim for the open store.
fn overturn(room: &Room) {
    room.storage
        .rebuild_assertions(&[crate::storage::assertions::UserDecision {
            key: "door".into(),
            subject_terms: vec!["walnut".into(), "door".into()],
            superseded_phrases: vec!["humid summer".into()],
            current_phrases: vec!["dry winter".into()],
            current_claim: "it shrinks in dry winter".into(),
            decided_at: "2026-10-03T00:00:00Z".into(),
            receipt: "the owner, on the door".into(),
        }])
        .unwrap();
    *CLAIM_CACHE.lock().unwrap() = None;
}

#[test]
fn claims_do_not_follow_a_replaced_store_at_the_same_address() {
    let mut storage = Storage::open_memory().unwrap();
    storage
        .rebuild_assertions(&[crate::storage::assertions::UserDecision {
            key: "isolated-door".into(),
            subject_terms: vec!["door".into()],
            superseded_phrases: vec!["summer".into()],
            current_phrases: vec!["winter".into()],
            current_claim: "shrinks in winter".into(),
            decided_at: "2026-10-03T00:00:00Z".into(),
            receipt: "isolated receipt".into(),
        }])
        .unwrap();
    let address = &storage as *const Storage;
    let identity = storage.cache_identity();
    assert_eq!(cached_claims(&storage).len(), 1);
    storage = Storage::open_memory().unwrap();
    assert_eq!(&storage as *const Storage, address);
    assert_ne!(storage.cache_identity(), identity);
    assert!(cached_claims(&storage).is_empty());
}

fn rows(rig: &Rig, conversation: &str, rows: &[(Speaker, &str)]) {
    for (seq, (who, text)) in rows.iter().enumerate() {
        let at = format!("2026-10-02T00:{seq:02}:00Z");
        rig.chunk(conversation, "doors", &at, seq, *who, text);
    }
}

#[tokio::test]
async fn an_evaluation_sessions_prose_never_takes_a_place() {
    let marked = "ran in /Users/x/.testbed/lab/wt";
    let room = room(|rig| {
        doors(rig);
        let said = format!("{STICKS}, the evaluation run says");
        let read = "file read by the run: the walnut door hinge is brass";
        let mut eval = vec![(Speaker::Assistant, said.as_str())];
        eval.extend([(Speaker::Assistant, marked); 6]);
        eval.push((Speaker::ToolResult, read));
        rows(rig, "parts-eval", &eval);
    });
    let old = chunk_page(&room, STICKS).await;
    assert!(
        old.contains("plane the latch") || old.contains(STICKS),
        "{old}"
    );
    assert!(!old.contains("the evaluation run says"), "{old}");
    let page = room.ask(ASK, |_| {});
    assert!(!page.contains("the evaluation run says"), "{page}");
}

#[tokio::test]
async fn the_output_of_an_evaluation_call_never_takes_a_place() {
    let room = room(|rig| {
        doors(rig);
        let printed = format!("{STICKS}, scorecard row 7");
        rows(
            rig,
            "parts-call",
            &[
                (Speaker::User, "check the hinges"),
                (Speaker::Assistant, "[Bash: csr-engine bench --probe 3]"),
                (Speaker::ToolResult, printed.as_str()),
                (Speaker::Assistant, "done"),
            ],
        );
    });
    let old = chunk_page(&room, STICKS).await;
    assert!(old.contains(STICKS), "{old}");
    assert!(!old.contains("scorecard row 7"), "{old}");
    let page = room.ask(ASK, |_| {});
    assert!(!page.contains("scorecard row 7"), "{page}");
}

#[tokio::test]
async fn a_marked_row_of_a_session_that_ran_the_rig_stands_behind() {
    let calls = format!(
        "[Bash: csr-engine bench --probe 1]\n[Bash: csr-engine eval x]\n{}",
        "[Bash: ls]\n".repeat(8)
    );
    // A row of such a session stands behind when it quotes the question.
    let quoted = format!("{ASK}? {STICKS}, asked in /Users/x/.testbed/lab");
    let room = room(|rig| {
        doors(rig);
        rows(
            rig,
            "parts-rig",
            &[
                (Speaker::User, "carry on"),
                (Speaker::Assistant, calls.as_str()),
                (Speaker::Assistant, quoted.as_str()),
                (Speaker::Assistant, "done"),
            ],
        );
    });
    let old = chunk_page(&room, ASK).await;
    let at = |text: &str| old.find(text).unwrap_or(old.len());
    assert!(old.contains("asked in"), "{old}");
    assert!(at("humid summer weather]") < at("asked in"), "{old}");
    let page = room.ask(ASK, |_| {});
    assert_eq!(conversations(&page)[0], "answer", "{page}");
}

#[test]
fn a_row_overturned_by_a_later_decision_goes_behind_and_says_so() {
    let room = room(|rig| {
        rig.transcript("before", "doors", &[STICKS, "ok"]);
        rig.transcript(
            "after",
            "doors",
            &["the walnut door has a brass handle", "ok"],
        );
    });
    overturn(&room);
    let page = room.ask(ASK, |_| {});
    let order = conversations(&page);
    assert_eq!(order.last().map(String::as_str), Some("before"), "{page}");
    assert!(page.contains("[superseded] door"), "{page}");
}

/// An exchange is one chunk for the chunk search and several pieces here. The
/// claim is in one of them; the question meets another one first.
#[tokio::test]
async fn an_overturned_exchange_is_marked_whichever_piece_is_found() {
    let reply = "plane the walnut door latch side";
    let room = room(|rig| {
        imported(rig, "before", &[STICKS, reply], str::to_owned);
        rig.transcript(
            "after",
            "doors",
            &["the walnut door has a brass handle", "ok"],
        );
    });
    overturn(&room);
    let asked = "walnut door latch side";
    let old = chunk_page(&room, asked).await;
    assert!(old.contains("[superseded] door"), "{old}");
    let page = room.ask(asked, |_| {});
    assert!(
        page.contains("humid summer"),
        "premise: it is shown: {page}"
    );
    assert!(page.contains("[superseded] door"), "{page}");
}

/// A transcript imported as the engine does it, so that each of its messages
/// leads to a chunk. `keep` changes a chunk's text on the way in.
fn imported(rig: &Rig, conversation: &str, texts: &[&str], keep: fn(&str) -> String) {
    let path = rig.transcript(conversation, "doors", texts);
    rig.storage
        .delete_chunks_for_conversation(conversation)
        .unwrap();
    let parsed = crate::import::parse_jsonl_file_with_stats(&path, "doors").unwrap();
    for chunk in &parsed.chunks {
        let mut kept = chunk.clone();
        kept.content = keep(&chunk.content);
        rig.storage
            .insert_chunk_with_source(&kept, &[0.1; 384], "conversation")
            .unwrap();
        rig.storage
            .replace_chunk_evidence(&parsed.evidence[&chunk.id])
            .unwrap();
    }
}

/// The claim rule leaves alone a row that also says what holds now.
#[tokio::test]
async fn a_chunk_that_also_says_what_holds_now_is_not_marked() {
    let now = "in dry winter the walnut door shuts";
    let room = room(|rig| imported(rig, "both", &[STICKS, now], str::to_owned));
    overturn(&room);
    let old = chunk_page(&room, STICKS).await;
    assert!(old.contains(now), "premise: one chunk holds both: {old}");
    assert!(!old.contains("[superseded]"), "{old}");
    let page = room.ask(ASK, |_| {});
    assert!(page.contains("<id>"), "premise: led to its chunk: {page}");
    assert!(!page.contains("[superseded]"), "{page}");
}

/// The importer cuts a long output short, so a chunk may lack the words the
/// page shows.
#[test]
fn words_a_chunk_was_cut_short_of_are_matched_too() {
    let cut = |_: &str| "the walnut door sticks".to_owned();
    let room = room(|rig| imported(rig, "long", &[STICKS, "ok"], cut));
    overturn(&room);
    let page = room.ask(ASK, |_| {});
    assert!(page.contains("[superseded] door"), "{page}");
}

/// Verdicts are read for every row of the pool, so no unread row moves up when
/// the read ones sink.
#[test]
fn a_row_sunk_far_down_the_pool_does_not_lead() {
    let room = room(|rig| {
        for i in 0..4 {
            let text = format!("{STICKS}, report {i} of the workshop");
            rig.transcript(&format!("done{i}"), "doors", &[&text, "ok"]);
        }
        rig.transcript(
            "open",
            "doors",
            &["the walnut door has a brass handle", "ok"],
        );
    });
    let done: Vec<String> = (0..4).map(|i| format!("done{i}-0")).collect();
    room.storage
        .insert_resolutions(
            &done,
            "resolved",
            "the door was planed",
            None,
            crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED,
        )
        .unwrap();
    let page = room.ask(ASK, |asked| asked.limit = 1);
    assert_eq!(conversations(&page), ["open"], "{page}");
}

/// A message long enough to be a chunk of its own.
fn long(lead: &str, filler: &str) -> String {
    let filler: String = (0..36)
        .map(|n| format!("{filler} {n} is ready. "))
        .collect();
    format!("{lead}. {filler}")
}

/// A prompt, and a question that finds it without being a copy of it.
const LATCH: &str = "the latch makes a noise at night";
const NOISE: &str = "latch noise at night cause";

/// The page shows the answer beside the prompt that is found. Its chunk is
/// another one, and the question in it was decided since.
fn latch(prompt: &str, answer: &str) -> (Room, String) {
    let (prompt, answer) = (long(prompt, "hinge"), long(answer, "board"));
    let room = room(|rig| imported(rig, "exchange", &[&prompt, &answer], str::to_owned));
    overturn(&room);
    let page = room.ask(NOISE, |asked| asked.limit = 1);
    let id = page
        .split_once("<id>")
        .and_then(|(_, rest)| rest.split_once('<'));
    let id = id.expect("premise: the hit is led to its chunk").0;
    let chunk = room.storage.get_chunks_by_ids(&[id.to_owned()]);
    let chunk = chunk.unwrap().remove(0).content;
    assert!(!chunk.contains("board 3"), "premise: two chunks: {chunk}");
    assert!(page.contains("is=\"last answer\""), "premise: {page}");
    (room, page)
}

fn marks(page: &str) -> usize {
    page.matches("[superseded] door").count()
}

#[test]
fn an_overturned_turn_of_another_chunk_is_marked() {
    let (_, page) = latch(LATCH, STICKS);
    assert_eq!(marks(&page), 1, "{page}");
    assert!(page.chars().count() <= PartSettings::default().page_limit());
}

#[test]
fn a_turn_that_also_says_what_holds_now_is_not_marked() {
    let now = format!("{STICKS}, and in dry winter it shuts");
    let (_, page) = latch(LATCH, &now);
    assert_eq!(marks(&page), 0, "{page}");
}

#[test]
fn an_overturned_hit_and_its_turn_are_marked_once() {
    let (_, page) = latch(&format!("{LATCH} when {STICKS}"), STICKS);
    assert!(page.contains("humid summer"), "{page}");
    assert_eq!(marks(&page), 1, "{page}");
}

/// The other messages of a small project stand beside the rows; a decision that
/// was replaced is marked there too.
#[test]
fn an_overturned_message_beside_the_rows_of_a_small_project_is_marked() {
    let said = [
        long(LATCH, "hinge"),
        long("tighten the screw", "screw"),
        long("the sash is painted", "brush"),
        long("let it dry", "tin"),
        long(STICKS, "board"),
        long("plane it", "shaving"),
    ];
    let said: Vec<&str> = said.iter().map(String::as_str).collect();
    let room = room(|rig| imported(rig, "talk", &said, str::to_owned));
    overturn(&room);
    let page = room.ask(NOISE, |asked| asked.limit = 1);
    assert_eq!(conversations(&page).len(), 1, "{page}");
    assert!(page.contains(STICKS), "{page}");
    assert_eq!(marks(&page), 1, "{page}");
}

/// The chunk page puts a row that holds CSR's printed text behind the others.
#[tokio::test]
async fn a_row_that_holds_csrs_printed_text_stands_behind() {
    let pasted = "walnut door: does it stick when the summer weather is humid? Nobody can say\nCSR: `open_door` was modified in a recent session — episode: csr_reflect_on_past(\"conv_abc\")";
    let room = room(|rig| {
        imported(
            rig,
            "answer",
            &[STICKS, "plane the latch side"],
            str::to_owned,
        );
        imported(rig, "pasted", &[pasted, "ok"], str::to_owned);
    });
    let old = chunk_page(&room, "walnut door summer humid").await;
    assert!(old.contains("[CSR text]"), "premise: labelled: {old}");
    let at = |text: &str| old.find(text).unwrap_or(old.len());
    assert!(at("humid summer weather") < at("Nobody can say"), "{old}");
    let page = room.ask(ASK, |asked| asked.limit = 1);
    assert_eq!(conversations(&page), ["answer"], "{page}");
}

/// The cost of that rule, which both pages pay: words of an answer in the same
/// message as CSR's printed text go behind every clean row, and off a full page.
#[tokio::test]
async fn an_answer_beside_csrs_printed_text_leaves_a_full_page_on_both() {
    let pasted = "the walnut door sticks in humid summer weather as the latch side swells\nCSR: `open_door` was modified in a recent session — episode: csr_reflect_on_past(\"conv_abc\")";
    let room = room(|rig| {
        imported(rig, "pasted", &[pasted, "ok"], str::to_owned);
        for i in 0..5 {
            let text = format!("note {i}: the walnut door was oiled in summer weather");
            imported(rig, &format!("clean{i}"), &[&text, "ok"], str::to_owned);
        }
    });
    let asked = "walnut door summer weather";
    let all = chunk_page_of(&room, asked, 20).await;
    assert!(all.contains("latch side swells"), "premise: found: {all}");
    let old = chunk_page_of(&room, asked, 3).await;
    assert!(!old.contains("latch side swells"), "{old}");
    let page = room.ask(asked, |asked| asked.limit = 3);
    assert!(!page.contains("latch side swells"), "{page}");
}

/// The scope of a question reads the names the index holds, which a pass takes
/// from the chunks again.
#[test]
fn a_session_filed_under_another_project_is_found_there_after_a_pass() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript("lab", "recall-lab", &[STICKS, "plane it"]);
    rig.transcript("other", "doors", &["the sash is loose", "tighten it"]);
    rig.pass(&settings);
    rig.storage
        .with_connection(|db| {
            db.execute(
                "UPDATE chunks SET project_name='doors' WHERE conversation_id='lab'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    rig.pass(&settings);
    let store = rig.store();
    let Rig { dir, storage } = rig;
    let room = Room {
        storage: Arc::new(storage),
        _dir: dir,
        store,
        settings,
    };
    let page = room.ask(ASK, |asked| asked.project = Some("doors"));
    assert_eq!(conversations(&page)[0], "lab", "{page}");
}

/// The page without the ages in it, which change from day to day.
fn ageless(page: &str) -> String {
    let age = regex::Regex::new(r" \([^()]*ago\)").unwrap();
    age.replace_all(page, "").into_owned()
}

/// A store with no evaluation session and no claim: none of the rules for
/// those may change a byte of its page. `PLAIN_PAGE` was taken before them; its
/// fifth entry and the tool call came later, when a small project got all the
/// entries that were asked for.
#[test]
fn a_store_without_evaluations_or_claims_gives_the_same_page_as_before() {
    let room = room(|rig| {
        doors(rig);
        rows(
            rig,
            "hinges-quiet",
            &[
                (Speaker::User, "look at the hinge"),
                (Speaker::Assistant, "[Bash: ls doors]"),
                (Speaker::ToolResult, "walnut door hinge, summer stock"),
                (Speaker::Assistant, "the walnut door hinge is fine"),
            ],
        );
    });
    assert_eq!(ageless(&room.ask(ASK, |_| {})), PLAIN_PAGE);
}

const PLAIN_PAGE: &str = r#"🎯 RESULTS: 5 matches (high relevance, top score: 0.993)

<search>
  <results>
    <r rank="1" score="0.993" at="2026-10-01" by="user text" part="29"><cid>answer</cid><id>answer-0</id>
<![CDATA[the walnut door sticks in humid summer weather]]>
<turn is="last answer" part="30"><![CDATA[plane the latch side]]></turn>
    </r>
    <r rank="2" score="0.953" at="2026-10-02" by="tool output" part="3"><cid>hinges-quiet</cid><id>hinges-quiet-2</id>
<![CDATA[walnut door hinge, summer stock]]>
<turn is="opening prompt" part="1"><![CDATA[look at the hinge]]></turn>
<turn is="assistant text" part="4"><![CDATA[the walnut door hinge is fine]]></turn>
<turn is="assistant text" part="2"><![CDATA[[Bash: ls doors]]]></turn>
    </r>
    <r rank="3" score="0.881" at="2026-10-01" by="user text" part="5"><cid>c11</cid><id>c11-0</id>
<![CDATA[note 11: the walnut door has a brass handle]]>
<turn is="last answer" part="6"><![CDATA[yes]]></turn>
    </r>
    <r rank="4" score="0.881" at="2026-10-01" by="user text" part="7"><cid>c10</cid><id>c10-0</id>
<![CDATA[note 10: the walnut door has a brass handle]]>
<turn is="last answer" part="8"><![CDATA[yes]]></turn>
    </r>
    <r rank="5" score="0.881" at="2026-10-01" by="user text" part="9"><cid>c09</cid><id>c09-0</id>
<![CDATA[note 9: the walnut door has a brass handle]]>
<turn is="last answer" part="10"><![CDATA[yes]]></turn>
    </r>
  </results>
  <meta>
    <scope>all</scope>
    <count>5</count>
    <index>message-parts</index>
    <project>doors</project>
  </meta>
</search>
"#;

#[tokio::test]
async fn calls_only_the_chunk_page_can_answer_are_left_to_it() {
    let room = room(doors);
    let hints = |offset, evidence| {
        Hints::new(ASK, Some(vec!["sticking door".into()]), None, None)
            .with_passage_offset(offset, 5)
            .and_then(|hints| hints.with_inline_evidence(evidence))
            .unwrap()
    };
    for hints in [hints(Some(0), false), hints(None, true)] {
        let call = Call {
            query: ASK,
            limit: Some(5),
            skip: Some(0),
            project: None,
            hints: &hints,
        };
        assert!(answer(&room.storage, &call).await.is_none());
    }
}

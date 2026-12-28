use super::*;
use crate::provenance::{ChunkProvenance, Speaker};

const QUERY: &str = "the walnut cabinet door sticks in winter";
const COPY: &str = "Report from the joiner: the walnut cabinet door sticks in winter. Humidity swells the frame, so plane the edge by two millimetres.";
/// One word to the keyword query, which drops the colons, and four to the
/// index. It is no identifier either, so only the phrase can find its copy.
const JOINED_QUERY: &str = "damp:swollen:frame:wedge";
const JOINED_COPY: &str = "The label reads damp:swollen:frame:wedge on the back. The joiner numbered every panel that way.";
const DECOYS: usize = 11;

/// Cross-encoder policy, no encoder, no Gemma, lookup on; restored on drop.
struct Lab {
    storage: Arc<Storage>,
    search: Arc<RwLock<SearchEngine>>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        POLICY_OVERRIDE.set(None);
        ce_stage::DEV_NO_ENCODER.set(false);
        crate::index_gen::gemma::DEV_DIMS.set(None);
        LIVE_SESSION_OVERRIDE.with(|cell| *cell.borrow_mut() = None);
        OFF.set(false);
    }
}

fn chunk(id: &str, conversation: &str, project: &str, text: &str) -> ConversationChunk {
    ConversationChunk {
        id: id.into(),
        conversation_id: conversation.into(),
        project_name: project.into(),
        timestamp: "2026-10-12T00:00:00Z".into(),
        content: text.into(),
        message_count: 1,
        summary: None,
        author: Speaker::Assistant,
        seq: 0,
        is_sidechain: false,
    }
}

fn row(chunk: ConversationChunk) -> EnrichedResult {
    EnrichedResult {
        score: 0.5,
        chunk,
        resolution: None,
        trust: crate::provenance::TrustTier::Unknown,
        validity_demoted: false,
    }
}

impl Lab {
    /// Decoys that both lanes find: near in cosine, sharing the query's words
    /// but never its phrase. `tag` keeps the conversation ids of one test out
    /// of the process-wide verdict cache of another.
    fn new(tag: &str) -> Self {
        POLICY_OVERRIDE.set(Some(RetrievalPolicy::CrossEncoder));
        ce_stage::DEV_NO_ENCODER.set(true);
        crate::index_gen::gemma::DEV_DIMS.set(Some(None));
        OFF.set(false);
        let storage = Arc::new(Storage::open_memory().unwrap());
        let mut index = SearchEngine::new(16);
        for n in 0..DECOYS {
            let decoy = chunk(
                &format!("decoy-{n}"),
                &format!("{tag}-decoy-{n}"),
                "walnutshop",
                &format!("Walnut cabinet note {n}: a door in winter sometimes sticks. Drawing {n} shows the hinge side and the screws to replace."),
            );
            let cosine = 0.9 - 0.02 * n as f32;
            let vector = vec![cosine, (1.0 - cosine * cosine).sqrt(), 0.0, 0.0];
            storage.insert_chunk(&decoy, &vector).unwrap();
            index.insert_chunk(decoy.id, vector);
        }
        Self {
            storage,
            search: Arc::new(RwLock::new(index)),
        }
    }

    /// A stored row the vector index does not hold.
    fn put(&self, id: &str, conversation: &str, project: &str, text: &str) {
        self.storage
            .insert_chunk(
                &chunk(id, conversation, project, text),
                &[0.0, 0.0, 1.0, 0.0],
            )
            .unwrap();
    }

    fn author(&self, id: &str, conversation: &str, author: Speaker) {
        self.storage
            .insert_chunk_provenance(
                id,
                &ChunkProvenance {
                    author,
                    source_conv_id: conversation.into(),
                    supersedes: None,
                },
            )
            .unwrap();
    }

    fn scope(&self, project: &str) -> SearchProjectScope {
        SearchProjectScope::resolve_with(&self.storage, Some(project), None, None, None).unwrap()
    }

    /// The rows of one page as rendered, without the timings above them.
    async fn page(&self, query: &str, limit: usize, project: &str) -> String {
        let page = reflect_on_past_with_vec_in_scope(
            &self.storage,
            &self.search,
            &[1.0, 0.0, 0.0, 0.0],
            query,
            limit,
            0.0,
            &self.scope(project),
            0,
            true,
            ConsumptionMode::Off,
            false,
        )
        .await
        .unwrap();
        let rows = page.split_once("<results>").expect("a result page").1;
        rows.split("  <summary ").next().expect("rows").into()
    }

    /// The same page with the lookup on and with it switched off.
    async fn on_off(&self, query: &str, limit: usize, project: &str) -> (String, String) {
        let on = self.page(query, limit, project).await;
        OFF.set(true);
        let off = self.page(query, limit, project).await;
        OFF.set(false);
        (on, off)
    }

    async fn more(&self, query: &str, offset: usize, limit: usize) -> String {
        get_more_results_in_scope(
            &self.storage,
            &self.search,
            &[1.0, 0.0, 0.0, 0.0],
            query,
            offset,
            limit,
            0.0,
            &self.scope("all"),
            ConsumptionMode::Off,
            false,
        )
        .await
        .unwrap()
    }
}

fn tagged<'a>(page: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    page.split(open.as_str())
        .skip(1)
        .filter_map(|part| part.split(close.as_str()).next())
        .collect()
}

fn ids(page: &str) -> Vec<&str> {
    tagged(page, "id")
}

#[test]
fn a_phrase_is_split_where_the_index_splits() {
    let phrase = |query: &str| expression(query);
    for (query, want) in [
        ("src/storage/mod.rs", "\"src storage mod rs\""),
        ("capacity_tests.rs:320", "\"capacity tests rs 320\""),
        ("0.5GB RAM free, 1GB", "\"0 5GB RAM free 1GB\""),
        ("say \"no\" OR NEAR(x) * -y", "\"say no OR NEAR x y\""),
    ] {
        assert_eq!(phrase(query).as_deref(), Some(want), "{query}");
    }
    for short in ["", "???", "retry budget limit", "tools_page.rs"] {
        assert_eq!(phrase(short), None, "{short}");
    }
    assert!(phrase(&"word ".repeat(MAX_WORDS)).is_some());
    assert!(phrase(&"word ".repeat(MAX_WORDS + 1)).is_none());
    assert!(phrase(&format!("one two three {}", "x".repeat(MAX_QUERY_BYTES))).is_none());
}

#[test]
fn only_a_phrase_that_few_conversations_hold_counts() {
    let rows = |conversations: usize, each: usize| -> Vec<ConversationChunk> {
        (0..conversations * each)
            .map(|n| {
                let conversation = format!("c{}", n % conversations);
                chunk(&format!("r{n}"), &conversation, "p", "text")
            })
            .collect()
    };
    assert_eq!(
        few_conversations(rows(MAX_CONVERSATIONS, 1)).len(),
        MAX_CONVERSATIONS
    );
    assert!(few_conversations(rows(MAX_CONVERSATIONS + 1, 1)).is_empty());
    let kept = few_conversations(rows(2, 10));
    assert_eq!(kept.len(), 2 * ROWS_PER_CONVERSATION);
    assert_eq!((&*kept[0].id, &*kept[1].id), ("r0", "r1"), "best first");
    // A full window may hide more conversations than it shows.
    assert!(few_conversations(rows(1, WINDOW)).is_empty());
}

#[test]
fn the_switch_gemma_and_the_legacy_policy_turn_it_off() {
    assert!(enabled_from(None) && enabled_from(Some("1")));
    assert!(!enabled_from(Some("0")));
    assert!(serves(false, RetrievalPolicy::CrossEncoder));
    assert!(!serves(true, RetrievalPolicy::CrossEncoder));
    assert!(!serves(false, RetrievalPolicy::Legacy));
    OFF.set(true);
    let off = serves(false, RetrievalPolicy::CrossEncoder);
    OFF.set(false);
    assert!(!off);
}

#[test]
fn a_failed_read_is_no_hit_and_other_modes_never_read() {
    let storage = Storage::open_memory().unwrap();
    storage
        .insert_chunk(&chunk("copy", "failed-read", "p", COPY), &[1.0, 0.0])
        .unwrap();
    let found = |mode| read(&storage, QUERY, mode, None, &mut Vec::new()).len();
    assert_eq!(found(SearchMode::Hybrid), 1);
    assert_eq!(found(SearchMode::Fts), 0);
    assert_eq!(found(SearchMode::Vector), 0);
    storage
        .with_connection(|conn| {
            conn.execute_batch("DROP TABLE chunks_fts")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(found(SearchMode::Hybrid), 0);
}

#[tokio::test]
async fn the_lane_and_the_inline_read_find_the_same_rows() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::open(&dir.path().join("csr-engine.db")).unwrap());
    for (id, conversation, text) in [
        ("copy", "lane-copy", COPY),
        ("other", "lane-other", "The cabinet sticks."),
    ] {
        storage
            .insert_chunk(&chunk(id, conversation, "p", text), &[1.0, 0.0, 0.0, 0.0])
            .unwrap();
    }
    let scope = SearchProjectScope::resolve_with(&storage, Some("all"), None, None, None).unwrap();
    let inline = keyword_legs(&storage, QUERY, 30, SearchMode::Hybrid, None).unwrap();
    let lane = spawn_keyword_lane(&storage, QUERY, 30, &scope, SearchMode::Hybrid)
        .expect("a file store has a lane")
        .await
        .unwrap()
        .expect("the lane opened");
    for legs in [inline, lane] {
        let found: Vec<_> = legs.phrase.iter().map(|chunk| chunk.id.as_str()).collect();
        assert_eq!(found, ["copy"]);
    }
}

#[test]
fn a_pick_takes_one_slot_and_the_rows_it_beat_leave() {
    let storage = Storage::open_memory().unwrap();
    let names = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| id.to_string()).collect() };
    let mut extra = Vec::new();
    let phrase = Phrase::admit(
        ["refused", "best", "status", "held"]
            .map(|id| chunk(id, &format!("choose-{id}"), "p", COPY))
            .into(),
        &[row(chunk("held", "choose-held", "p", COPY))],
        &[],
        &mut extra,
    );
    let added: Vec<_> = extra.iter().map(|chunk| chunk.id.as_str()).collect();
    assert_eq!(
        added,
        ["refused", "best", "status"],
        "held is not added twice"
    );
    let dropped = HashSet::from(["best".to_string(), "held".to_string()]);
    assert_eq!(phrase.other_drops(&dropped), 1);

    let mut enriched: Vec<EnrichedResult> = ["other", "refused", "best", "status", "held"]
        .map(|id| row(chunk(id, &format!("choose-{id}"), "p", COPY)))
        .into();
    let mut keywords = names(&["other", "held"]);
    let mut reranked = names(&["other", "refused", "best", "status", "held"]);
    let kept = HashMap::from([("choose-status".to_string(), "status".to_string())]);
    let pick = phrase.choose(
        &storage,
        QUERY,
        &mut enriched,
        &mut keywords,
        &mut reranked,
        &kept,
        |row| row.chunk.id != "refused",
    );
    assert_eq!(pick.as_deref(), Some("best"));
    let left: Vec<_> = enriched.iter().map(|row| row.chunk.id.as_str()).collect();
    assert_eq!(left, ["other", "best", "status", "held"]);
    assert_eq!(reranked, names(&["other", "best", "status", "held"]));
    assert_eq!(keywords, names(&["best", "other", "held"]));
}

#[test]
fn promotion_keeps_one_row_per_session_and_the_order_of_the_rest() {
    let names = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| id.to_string()).collect() };
    let keys: HashMap<String, String> = ["a1", "a2", "a3", "b1", "c1"]
        .iter()
        .map(|id| (id.to_string(), id[..1].to_string()))
        .collect();
    let lift = |order: &[&str], pick: Option<&str>| {
        promoted(names(order), pick.map(str::to_string).as_ref(), &keys)
    };
    assert_eq!(lift(&["b1", "a1", "c1"], None), names(&["b1", "a1", "c1"]));
    assert_eq!(
        lift(&["b1", "c1", "a1"], Some("a1")),
        names(&["a1", "b1", "c1"])
    );
    // Its session is shown by another row: that row gives its place up.
    assert_eq!(
        lift(&["b1", "a1", "c1"], Some("a2")),
        names(&["a2", "b1", "c1"])
    );
    // An independent second passage of the session keeps its own place.
    assert_eq!(
        lift(&["a1", "b1", "a2"], Some("a2")),
        names(&["a2", "a1", "b1"])
    );
    assert_eq!(
        lift(&["a1", "b1", "a2"], Some("a3")),
        names(&["a3", "b1", "a2"])
    );
}

#[tokio::test]
async fn an_exact_copy_leads_the_page_it_was_missing_from() {
    let lab = Lab::new("lead");
    lab.put("copy", "lead-copy", "walnutshop", COPY);
    let (on, off) = lab.on_off(QUERY, 5, "all").await;
    assert_eq!(ids(&on)[0], "copy", "{on}");
    assert!(!ids(&off).contains(&"copy"), "{off}");
    assert_eq!(ids(&on)[1..], ids(&off)[..4], "the rest keeps its order");
}

#[tokio::test]
async fn a_copy_no_other_lane_can_read_is_found() {
    let lab = Lab::new("joined");
    lab.put("copy", "joined-copy", "walnutshop", JOINED_COPY);
    let (on, off) = lab.on_off(JOINED_QUERY, 20, "all").await;
    assert_eq!(ids(&on)[0], "copy", "{on}");
    assert!(!ids(&off).contains(&"copy"), "{off}");
    assert_eq!(ids(&on)[1..], ids(&off)[..], "the rest is untouched");
}

#[tokio::test]
async fn a_pasted_path_the_identifier_lane_also_holds_is_shown_once() {
    let lab = Lab::new("path");
    lab.put(
        "copy",
        "path-copy",
        "walnutshop",
        "The build stopped at src/storage/mod.rs:42:17 because the borrow outlives the guard. Scoping the lock fixed it.",
    );
    let on = lab.page("src/storage/mod.rs:42:17", 20, "all").await;
    assert_eq!(ids(&on)[0], "copy", "{on}");
    assert_eq!(ids(&on).iter().filter(|id| **id == "copy").count(), 1);
}

#[tokio::test]
async fn nothing_changes_when_no_row_or_too_many_conversations_hold_the_phrase() {
    let lab = Lab::new("none");
    lab.put(
        "near",
        "none-near",
        "walnutshop",
        "In winter the door sticks. The walnut cabinet is by the window, away from the stove.",
    );
    let (on, off) = lab.on_off(QUERY, 20, "all").await;
    assert_eq!(on, off);
    // Three words are under the floor even when a row holds them.
    let (on, off) = lab.on_off("walnut cabinet note", 20, "all").await;
    assert_eq!(on, off);

    let lab = Lab::new("many");
    for n in 0..MAX_CONVERSATIONS {
        let text = format!("{COPY} This was case {n}.");
        lab.put(
            &format!("copy-{n}"),
            &format!("many-{n}"),
            "walnutshop",
            &text,
        );
    }
    let (on, off) = lab.on_off(QUERY, 5, "all").await;
    assert!(ids(&on)[0].starts_with("copy-"), "{on}");
    assert!(ids(&off).iter().all(|id| id.starts_with("decoy-")), "{off}");
    lab.put("copy-last", "many-last", "walnutshop", COPY);
    let (on, off) = lab.on_off(QUERY, 5, "all").await;
    assert_eq!(on, off, "one conversation over the ceiling");
}

#[tokio::test]
async fn a_row_the_filters_take_is_never_lifted() {
    // A tool result that holds the query is the log of a call.
    let lab = Lab::new("tool");
    lab.put("copy", "tool-copy", "walnutshop", JOINED_COPY);
    lab.author("copy", "tool-copy", Speaker::ToolResult);
    let (on, off) = lab.on_off(JOINED_QUERY, 20, "all").await;
    assert!(!on.contains("<id>copy</id>"), "{on}");
    assert_eq!(on, off);
    drop(lab);

    // A session of the eval rig.
    let lab = Lab::new("rig");
    for n in 0..6 {
        lab.put(
            &format!("rig-{n}"),
            "exact-phrase-rig",
            "walnutshop",
            &format!("ran the rig under .testbed/run{n}"),
        );
    }
    lab.put("copy", "exact-phrase-rig", "walnutshop", JOINED_COPY);
    let (on, off) = lab.on_off(JOINED_QUERY, 20, "all").await;
    assert!(!on.contains("<id>copy</id>"), "{on}");
    assert_eq!(on, off);
    drop(lab);

    // The question typed again carries no answer.
    let lab = Lab::new("echo");
    lab.put("copy", "echo-copy", "walnutshop", QUERY);
    let (on, off) = lab.on_off(QUERY, 20, "all").await;
    assert_ne!(ids(&on)[0], "copy", "{on}");
    assert_eq!(on, off);
}

#[tokio::test]
async fn a_resolved_or_live_copy_gives_way_to_the_next_one() {
    let second = format!("{COPY} The second visit found the same fault on the left side.");
    let lab = Lab::new("resolved");
    lab.put("first", "resolved-first", "walnutshop", COPY);
    lab.put("second", "resolved-second", "walnutshop", &second);
    assert_eq!(ids(&lab.page(QUERY, 5, "all").await)[0], "first");
    lab.storage
        .insert_resolutions(
            &["first".to_string()],
            "resolved",
            "planed",
            None,
            crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED,
        )
        .unwrap();
    assert_eq!(ids(&lab.page(QUERY, 5, "all").await)[0], "second");
    drop(lab);

    let lab = Lab::new("live");
    lab.put("first", "live-first", "walnutshop", COPY);
    lab.put("second", "live-second", "walnutshop", &second);
    LIVE_SESSION_OVERRIDE.with(|cell| *cell.borrow_mut() = Some("live-first".into()));
    assert_eq!(ids(&lab.page(QUERY, 5, "all").await)[0], "second");
}

#[tokio::test]
async fn a_conversation_already_on_the_page_is_shown_once() {
    let lab = Lab::new("once");
    // The copy sits in a conversation the page already shows by another row.
    lab.put("copy", "once-decoy-3", "walnutshop", COPY);
    let (on, off) = lab.on_off(QUERY, 20, "all").await;
    assert!(ids(&off).contains(&"decoy-3") || ids(&off).contains(&"copy"));
    assert_eq!(ids(&on)[0], "copy", "{on}");
    assert!(!ids(&on).contains(&"decoy-3"), "{on}");
    let conversations = tagged(&on, "cid");
    let distinct: HashSet<_> = conversations.iter().collect();
    assert_eq!(conversations.len(), DECOYS);
    assert_eq!(distinct.len(), DECOYS, "{conversations:?}");
}

#[tokio::test]
async fn a_scoped_search_lifts_only_its_own_projects_copy() {
    let lab = Lab::new("scoped");
    lab.put("foreign", "scoped-foreign", "gardenshed", COPY);
    let (on, off) = lab.on_off(QUERY, 20, "walnutshop").await;
    assert!(!on.contains("foreign"), "{on}");
    assert_eq!(on, off);
    let longer = format!("{COPY} It was the workshop's own cabinet.");
    lab.put("own", "scoped-own", "walnutshop", &longer);
    let on = lab.page(QUERY, 20, "walnutshop").await;
    assert_eq!(ids(&on)[0], "own", "{on}");
    assert!(!on.contains("foreign"), "{on}");
}

#[tokio::test]
async fn paging_neither_repeats_nor_drops_a_row() {
    let lab = Lab::new("paging");
    lab.put("copy", "paging-copy", "walnutshop", COPY);
    // Later pages print no ids: read each row by the words only it holds.
    let names = |page: &str| -> Vec<String> {
        tagged(page, "preview")
            .into_iter()
            .map(|text| {
                text.split_once("cabinet note ").map_or_else(
                    || "copy".to_string(),
                    |(_, rest)| format!("decoy-{}", rest.split(':').next().unwrap()),
                )
            })
            .collect()
    };
    let first = lab.page(QUERY, 5, "all").await;
    let second = lab.more(QUERY, 5, 5).await;
    let third = lab.more(QUERY, 10, 5).await;
    let mut paged: Vec<String> = ids(&first).into_iter().map(str::to_string).collect();
    assert_eq!((paged.len(), paged[0].as_str()), (5, "copy"));
    paged.extend(names(&second));
    paged.extend(names(&third));
    let distinct: HashSet<_> = paged.iter().cloned().collect();
    assert_eq!((paged.len(), distinct.len()), (DECOYS + 1, DECOYS + 1));
    let whole = lab.page(QUERY, 20, "all").await;
    assert_eq!(ids(&whole), paged);
    // A pool that expired between two pages is rebuilt in the same order.
    clear_pool_cache(&lab.storage);
    assert_eq!(names(&lab.more(QUERY, 5, 5).await), names(&second));
}

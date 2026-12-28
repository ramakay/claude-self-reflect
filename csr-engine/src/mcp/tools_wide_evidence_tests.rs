use super::*;
use crate::mcp::multiquery::Hints;
use crate::provenance::{ChunkProvenance, Speaker};
use rusqlite::params;

const QUERY: &str = "why does the walnut door jam in january";

/// Cross-encoder policy, no encoder, no Gemma, both lanes on; restored on drop.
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

fn unit(cosine: f32) -> Vec<f32> {
    vec![cosine, (1.0 - cosine * cosine).sqrt(), 0.0, 0.0]
}

impl Lab {
    /// Eleven near misses, one session each, so a page of five is always full.
    fn new(tag: &str) -> Self {
        POLICY_OVERRIDE.set(Some(RetrievalPolicy::CrossEncoder));
        ce_stage::DEV_NO_ENCODER.set(true);
        crate::index_gen::gemma::DEV_DIMS.set(Some(None));
        OFF.set(false);
        let lab = Self {
            storage: Arc::new(Storage::open_memory().unwrap()),
            search: Arc::new(RwLock::new(SearchEngine::new(16))),
        };
        for n in 0..11 {
            lab.put(
                &format!("near-{n}"),
                &format!("{tag}-near-{n}"),
                "walnutshop",
                &format!("Walnut door note {n}: in january the jam gets a new hinge. Drawing {n} lists the screws to order for that side."),
                0.95 - 0.01 * n as f32,
                "assistant_message",
            );
        }
        lab
    }

    /// A stored row with a speaker receipt, held by both indexes.
    fn put(&self, id: &str, conv: &str, project: &str, text: &str, cosine: f32, channel: &str) {
        let vector = unit(cosine);
        self.storage
            .insert_chunk(&chunk(id, conv, project, text), &vector)
            .unwrap();
        self.storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO provenance_events (event_id, conversation_id, message_key, seq, channel, receipt_kind, observed_at) VALUES (?1,?2,?1,0,?3,'jsonl','2026-10-12')",
                    params![format!("e-{id}"), conv, channel],
                )?;
                conn.execute(
                    "INSERT INTO chunk_spans (chunk_id,event_id,start_char,end_char,content_hash) VALUES (?1,?2,0,1,'test')",
                    params![id, format!("e-{id}")],
                )?;
                Ok(())
            })
            .unwrap();
        self.search
            .try_write()
            .expect("no search is running")
            .insert_chunk(id.into(), vector);
    }

    async fn page(&self, alternates: &[&str], project: &str) -> String {
        self.page_for(QUERY, alternates, project).await
    }

    async fn page_for(&self, query: &str, alternates: &[&str], project: &str) -> String {
        let hints = Hints::new(
            query,
            Some(alternates.iter().map(|text| (*text).to_owned()).collect()),
            None,
            None,
        );
        let extras = vec![unit(0.5); hints.phrases.len()];
        let scope =
            SearchProjectScope::resolve_with(&self.storage, Some(project), None, None, None)
                .unwrap();
        multiquery_recall::with_hints(
            hints,
            extras,
            reflect_on_past_with_vec_in_scope(
                &self.storage,
                &self.search,
                &unit(1.0),
                query,
                5,
                0.0,
                &scope,
                0,
                true,
                ConsumptionMode::Off,
                false,
            ),
        )
        .await
        .unwrap()
    }
}

/// The page without its timings, and the ids of the added block.
fn split(page: &str) -> (String, Vec<String>) {
    let rows = page.split_once("<results>").expect("a result page").1;
    let rows = rows.split("  <summary ").next().expect("rows");
    let Some((before, rest)) = rows.split_once("  <more-passages") else {
        return (rows.to_owned(), Vec::new());
    };
    let (block, after) = rest.split_once("  </more-passages>\n").unwrap();
    let ids = block
        .split(" id=\"")
        .skip(1)
        .filter_map(|part| part.split('"').next().map(str::to_owned))
        .collect();
    (format!("{before}{after}"), ids)
}

const REPHRASED: &[&str] = &["swollen timber frame humidity"];
const ANSWER: &str = "The timber frame had swollen from the humidity of the unheated workshop, so we planed two millimetres off the latch side and sealed the end grain.";

#[tokio::test]
async fn a_passage_only_a_rephrasing_finds_is_added_and_the_page_is_unchanged() {
    let lab = Lab::new("wide-find");
    lab.put(
        "answer",
        "wide-find-a",
        "walnutshop",
        ANSWER,
        0.2,
        "assistant_message",
    );
    let (page, added) = split(&lab.page(REPHRASED, "all").await);
    assert!(added.contains(&"answer".to_owned()) || page.contains("<id>answer</id>"));
    assert!(!added.is_empty() && added.len() <= SHOWN);
    for id in &added {
        assert!(
            !page.contains(&format!("<id>{id}</id>")),
            "{id} shown twice"
        );
    }
    OFF.set(true);
    let (plain, none) = split(&lab.page(REPHRASED, "all").await);
    assert!(none.is_empty());
    assert_eq!(page, plain);
}

#[tokio::test]
async fn the_block_stands_under_the_results_and_above_the_notices() {
    let lab = Lab::new("wide-order");
    lab.put(
        "answer",
        "wide-order-a",
        "walnutshop",
        ANSWER,
        0.2,
        "assistant_message",
    );
    let page = lab.page(REPHRASED, "all").await;
    let at = |mark: &str| page.find(mark).unwrap_or_else(|| panic!("{mark}: {page}"));
    let order = [
        "  <results>\n",
        "  </results>\n",
        "  <more-passages",
        "  </more-passages>\n",
        "  <summary ",
        "  <meta>\n",
        "  </meta>\n</search>\n",
    ]
    .map(at);
    assert!(order.is_sorted(), "{order:?}: {page}");
    assert!(page[..at("<excerpt>")].chars().count() < 350, "{page}");
}

#[tokio::test]
async fn a_call_without_a_rephrasing_gets_no_block() {
    let lab = Lab::new("wide-bare");
    let (_, added) = split(&lab.page(&[], "all").await);
    assert!(added.is_empty());
}

#[tokio::test]
async fn rows_the_page_would_hide_stay_hidden_here() {
    let lab = Lab::new("wide-hide");
    let text = |n: usize| format!("Case {n}. {ANSWER}");
    let put = |id: &str, project: &str, text: &str| {
        lab.put(
            id,
            &format!("wide-hide-{id}"),
            project,
            text,
            0.2,
            "assistant_message",
        );
    };
    put("kept", "walnutshop", &text(1));
    put("copy", "walnutshop", &text(1));
    put("live", "walnutshop", &text(2));
    put("resolved", "walnutshop", &text(3));
    put("foreign", "otherproject", &text(4));
    put("logged", "walnutshop", &format!("{QUERY}\n{}", text(5)));
    lab.storage
        .insert_chunk_provenance(
            "logged",
            &ChunkProvenance {
                author: Speaker::User,
                source_conv_id: "wide-hide-logged".into(),
                supersedes: None,
            },
        )
        .unwrap();
    lab.storage
        .insert_resolutions(
            &["resolved".to_owned()],
            "resolved",
            "confirmed",
            None,
            crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED,
        )
        .unwrap();
    LIVE_SESSION_OVERRIDE.with(|cell| *cell.borrow_mut() = Some("wide-hide-live".into()));
    let (page, added) = split(&lab.page(REPHRASED, "walnutshop").await);
    let shown =
        |id: &str| added.iter().any(|x| x == id) || page.contains(&format!("<id>{id}</id>"));
    assert!(
        shown("kept") != shown("copy"),
        "one text, one row: {added:?}"
    );
    for hidden in ["live", "resolved", "foreign", "logged"] {
        assert!(
            !added.iter().any(|id| id == hidden),
            "{hidden} in {added:?}"
        );
    }
}

/// The page labels a statement a later decision overturned and puts it last.
/// The block has no label, so it must not show the statement at all. Another
/// session holds each text too, and that copy still stands: it takes the place.
#[tokio::test]
async fn an_overturned_statement_is_not_shown_and_its_standing_copy_is() {
    let lab = Lab::new("wide-old");
    for n in 0..8 {
        for copy in ["a", "b"] {
            lab.put(
                &format!("case-{n}-{copy}"),
                &format!("wide-old-{n}-{copy}"),
                "walnutshop",
                &format!("Case {n}. {ANSWER}"),
                0.2,
                "assistant_message",
            );
        }
    }
    let is_case = |id: &&String| id.starts_with("case-");
    let (_, before) = split(&lab.page(REPHRASED, "walnutshop").await);
    let old = before.iter().find(is_case).expect("a case in the block");
    let twin = match old.strip_suffix("-a") {
        Some(case) => format!("{case}-b"),
        None => format!("{}-a", &old[..old.len() - 2]),
    };
    assert!(!before.contains(&twin), "one text, one row: {before:?}");
    lab.storage
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO assertions (source,target_kind,target_id,state,pattern_json,receipt) VALUES ('csr_resolve','chunk',?1,'superseded','{\"status\":\"resolved\",\"ledger_source\":\"user_confirmed\"}','owner said fixed')",
                params![old],
            )?;
            Ok(())
        })
        .unwrap();
    let (rows, after) = split(&lab.page(REPHRASED, "walnutshop").await);
    assert!(!after.contains(old), "{old} in {after:?}");
    assert!(!rows.contains(&format!("<id>{old}</id>")), "{rows}");
    assert!(after.contains(&twin), "{twin} not in {after:?}");
}

/// A question longer than the echo check reads, stored again as a user turn.
#[tokio::test]
async fn a_stored_copy_of_a_long_question_is_not_a_passage() {
    let lab = Lab::new("wide-long");
    let query = "why does the walnut door jam ".repeat(30);
    lab.put(
        "asked",
        "wide-long-asked",
        "walnutshop",
        &format!("user: {query}"),
        0.2,
        "assistant_message",
    );
    lab.put(
        "answer",
        "wide-long-answer",
        "walnutshop",
        ANSWER,
        0.2,
        "assistant_message",
    );
    let page = lab.page_for(&query, REPHRASED, "walnutshop").await;
    let (_, added) = split(&page);
    assert!(!added.is_empty(), "{page}");
    assert!(!added.contains(&"asked".to_owned()), "{added:?}");
}

/// Import must know every page this server can print, or CSR indexes its own
/// answers. The block, the pagination line and the hint are on this one.
#[tokio::test]
async fn a_page_with_the_block_is_still_one_whole_envelope_for_import() {
    use crate::import::contamination::is_whole_search_envelope;
    let lab = Lab::new("wide-import");
    lab.put(
        "answer",
        "wide-import-a",
        "walnutshop",
        &format!("{ANSWER} </search> & \"done\""),
        0.2,
        "assistant_message",
    );
    let page = lab.page(REPHRASED, "all").await;
    assert!(page.contains("  <more-passages shown="), "{page}");
    let hints = Hints::new(QUERY, Some(vec![REPHRASED[0].to_owned()]), None, None);
    let page = hints.advise(page);
    assert!(page.contains("    <pagination>"), "{page}");
    assert!(is_whole_search_envelope(&page), "{page}");
    let hinted = page.replace(
        "</search>\n",
        "  <recall_hint>Supply exact if you know a literal identifier, path, or phrase.</recall_hint>\n</search>\n",
    );
    assert!(is_whole_search_envelope(&hinted), "{hinted}");
    // The order of an older page: the notices first, the block last.
    let at = page.find("  <summary ").unwrap();
    let (head, notices) = page.split_at(at);
    let notices = notices.strip_suffix("</search>\n").unwrap();
    let (top, rows) = head.split_once("<search>\n").unwrap();
    let older = format!("{top}<search>\n{notices}{rows}</search>\n");
    assert!(is_whole_search_envelope(&older), "{older}");
    for other in [
        page.replace("  </more-passages>\n", "BUILD FAILED\n  </more-passages>\n"),
        page.replace("  </more-passages>\n", "  </more-passages>\nBUILD FAILED\n"),
        page.replace("  </meta>\n", ""),
        page.replace("<r rank=\"1\"", "<x rank=\"1\""),
        page.replace("    </r>\n  </results>\n", "BUILD FAILED\n  </results>\n"),
        page.replace(
            "  <meta>\n    <q>",
            "  <meta>\n    <scope>all</scope>\n    <q>",
        ),
    ] {
        assert!(!is_whole_search_envelope(&other), "{other}");
    }
}

#[test]
fn two_assistant_places_then_one_of_any_voice() {
    let ranks = vec![vec!["t1", "t2", "a1", "t3", "a2", "a3"], vec!["t1", "a1"]];
    let order = mixed_order(&ranks, |id| id.starts_with('a'));
    assert_eq!(order, ["a1", "a2", "t1", "a3", "t2", "t3"]);
    assert!(mixed_order(&[], |_| true).is_empty());
}

#[test]
fn an_excerpt_is_the_stretch_with_the_most_query_words() {
    let words: HashSet<String> = ["alpha", "beta"].map(String::from).into();
    assert_eq!(excerpt("alpha here", &words), ("alpha here".into(), false));
    let long = format!(
        "alpha {}alpha beta {}",
        "filler ".repeat(200),
        "tail ".repeat(200)
    );
    let (text, cut) = excerpt(&long, &words);
    assert!(cut && text.contains("alpha beta"));
    assert!(text.starts_with("filler"), "starts on a word: {text}");
    assert_eq!(text.chars().count(), EXCERPT_CHARS);
    let wide = "界".repeat(EXCERPT_CHARS + 5);
    assert_eq!(excerpt(&wide, &words).0.chars().count(), EXCERPT_CHARS);
}

#[test]
fn the_block_escapes_its_text_and_stays_inside_the_budget() {
    let passage = |text: &str| Passage {
        chunk: chunk("i\"d", "c", "p", ""),
        role: "assistant",
        trust: crate::provenance::TrustTier::Unknown,
        text: text.into(),
        cut: false,
    };
    let page = "<search>\n  <meta>same</meta>\n</search>\n".to_owned();
    let out = append(page.clone(), &[passage("</search><b>&")]);
    assert!(out.contains("&lt;/search&gt;&lt;b&gt;&amp;</passage>"));
    assert!(out.contains("id=\"i&quot;d\"") && out.contains("shown=\"1\""));
    let (start, end) = (
        out.find("  <more-passages").unwrap(),
        out.find("  </more-passages>\n").unwrap() + "  </more-passages>\n".len(),
    );
    assert_eq!(format!("{}{}", &out[..start], &out[end..]), page);
    let ten: Vec<_> = (0..10).map(|_| passage(&"x".repeat(900))).collect();
    let grown = append(page.clone(), &ten);
    assert!(grown.len() <= page.len() + MAX_BLOCK_BYTES);
    let full = format!("<search>{}</search>\n", "a".repeat(MAX_PAGE_BYTES - 200));
    assert_eq!(append(full.clone(), &ten), full);
    assert_eq!(append("no page".into(), &ten), "no page");
    assert_eq!(append(page.clone(), &[]), page);
}

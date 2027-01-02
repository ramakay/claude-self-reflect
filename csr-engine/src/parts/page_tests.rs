use super::super::build::tests::Rig;
use super::*;

const LONG: &str =
    "The latch side swells first, so plane it by two millimetres and seal the edge. ";

fn about(query: &str) -> About<'_> {
    About {
        query,
        scope: "all",
        limit: 8,
        skip: 0,
        all: false,
        reranked: true,
        vectors: None,
    }
}

/// The pieces whose text holds each of `needles`, as hits in that order.
fn hits(store: &PartStore, needles: &[&str]) -> Vec<Hit> {
    let pieces = store.next_waiting(0, 10_000).unwrap();
    needles
        .iter()
        .enumerate()
        .map(|(rank, needle)| Hit {
            piece: pieces
                .iter()
                .find(|piece| piece.text().contains(needle))
                .unwrap_or_else(|| panic!("no piece holds {needle}"))
                .clone(),
            score: 0.9 - rank as f32 / 100.0,
            literal: false,
        })
        .collect()
}

fn page(store: &PartStore, needles: &[&str], settings: &PartSettings, room: usize) -> String {
    let page = build(
        store,
        hits(store, needles),
        &about("which side of the door swells"),
        settings,
        &|_| Facts::default(),
        room,
    )
    .unwrap();
    assert!(chars(&page) <= room, "{} over {room}", chars(&page));
    page
}

fn rows_of(page: &str) -> usize {
    page.matches("    <r rank=").count()
}

#[test]
fn an_old_message_index_cannot_return_newly_known_secrets() {
    let rig = Rig::new();
    let key = format!("phx_{}", "H7k9M2n4".repeat(5));
    let text = format!("warehouse {key} dispatch");
    let settings = PartSettings::default();
    {
        let _off = crate::redact::DisabledForTest::set(true);
        rig.transcript("old", "doors", &[&text, "dispatch confirmed"]);
        rig.pass(&settings);
    }
    let store = rig.store();
    let output = page(&store, &["warehouse"], &settings, 16_000);
    assert!(!output.contains(&key));
    assert!(output.contains("[secret redacted: posthog_key]"));
    let context = page(&store, &["dispatch confirmed"], &settings, 16_000);
    assert!(!context.contains(&key));
    assert!(context.contains("[secret redacted: posthog_key]"));
}

/// Two exchanges in one conversation, with a tool-free long answer.
fn talk(rig: &Rig) {
    rig.transcript(
        "talk",
        "doors",
        &[
            "why does the walnut door stick",
            "I look at the frame first",
            "go on then",
            &LONG.repeat(12),
            "thanks, next the window",
            "the sash is loose",
        ],
    );
}

#[test]
fn a_hit_stands_in_its_exchange() {
    let rig = Rig::new();
    talk(&rig);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let page = page(&store, &["I look at the frame"], &settings, 16_000);
    assert_eq!(rows_of(&page), 1);
    assert!(
        page.contains("\n<![CDATA[I look at the frame first]]>\n"),
        "{page}"
    );
    assert!(page.contains("is=\"opening prompt\"") && page.contains("why does the walnut"));
    assert!(page.contains("is=\"next prompt\"") && page.contains("go on then"));
    // The hit is the closing answer itself and is not said twice.
    assert_eq!(page.matches("I look at the frame").count(), 1);
    assert!(page.contains("<cid>talk</cid>"));
    assert!(page.contains("<index>message-parts</index>"));
    // No times and no copy of the question; the one project is named once.
    for gone in ["PERFORMANCE", "<perf>", "<q>", " project=\""] {
        assert!(!page.contains(gone), "{gone} in {page}");
    }
    assert_eq!(page.matches("<project>").count(), 1, "{page}");
    // The page is known as CSR's own, also after the time of the call is set.
    let stamped = crate::format::restamp_performance(page.clone(), 1234);
    assert_eq!(stamped, page);
    assert!(crate::import::contamination::is_csr_tool_payload(&page));
    assert!(crate::import::contamination::is_whole_search_envelope(
        &page
    ));
}

#[test]
fn the_pieces_of_one_message_are_said_once() {
    let body = format!("{}{}{}", "a".repeat(60), "b".repeat(60), "c".repeat(60));
    let bodies = HashMap::from([(7, body.clone())]);
    let shown = |turn: Option<&str>, from: usize, to: usize| Shown {
        turn: turn.map(str::to_owned),
        parts: vec![7],
        text: body[from..to].to_owned(),
        whole: body.len(),
        after: String::new(),
    };
    // Two pieces that share characters become one text.
    let mut entry = vec![shown(None, 0, 100), shown(Some("assistant text"), 80, 150)];
    join_pieces(&mut entry, &bodies);
    assert_eq!(entry.len(), 1);
    assert_eq!(entry[0].text, body[0..150]);
    // Where a turn holds the whole message, the pieces go and the hit that
    // opens the entry takes the whole text.
    let mut entry = vec![
        shown(None, 0, 100),
        shown(Some("last answer"), 0, 180),
        shown(Some("assistant text"), 80, 180),
    ];
    join_pieces(&mut entry, &bodies);
    assert_eq!(entry.len(), 1);
    assert_eq!(
        (entry[0].turn.as_deref(), entry[0].text.as_str()),
        (None, body.as_str())
    );
    // Stretches apart from each other stay apart.
    let mut entry = vec![shown(None, 0, 50), shown(Some("assistant text"), 130, 180)];
    join_pieces(&mut entry, &bodies);
    assert_eq!(entry.len(), 2);
}

#[test]
fn the_size_limit_holds_at_every_size_and_a_smaller_page_says_less() {
    let rig = Rig::new();
    talk(&rig);
    for i in 0..8 {
        let text = format!("note {i}: {}", LONG.repeat(20));
        rig.transcript(&format!("n{i}"), "doors", &[&text, &LONG.repeat(30), "ok"]);
    }
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let needles: Vec<String> = (0..8).map(|i| format!("note {i}:")).collect();
    let needles: Vec<&str> = needles.iter().map(String::as_str).collect();
    let mut last = 0;
    for room in [2_000, 4_000, 8_000, 12_000, 16_000, 20_000, 24_000] {
        let page = page(&store, &needles, &settings, room);
        let size = chars(&page);
        assert!(size > last, "{room}: {size} after {last}");
        last = size;
        if room >= 4_000 {
            assert_eq!(rows_of(&page), 8, "every hit keeps its place at {room}");
        }
    }
    let wide = page(&store, &needles, &settings, 20_000);
    assert!(
        wide.contains(" cut=\""),
        "a turn too long for the rest is cut"
    );
}

#[test]
fn whole_turns_go_before_a_shortened_one() {
    let rig = Rig::new();
    let long = LONG.repeat(60);
    rig.transcript("a", "doors", &["first question", "short a", "next a"]);
    rig.transcript("b", "doors", &[&long, "short b", "next b"]);
    rig.transcript("c", "doors", &["third question", "short c", "next c"]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let page = page(&store, &["short a", "short b", "short c"], &settings, 4_000);
    for whole in [
        "first question",
        "third question",
        "next a",
        "next b",
        "next c",
    ] {
        assert!(page.contains(&format!("[{whole}]")), "{whole} is missing");
    }
    assert_eq!(page.matches(" cut=\"").count(), 1);
}

#[test]
fn hits_of_one_exchange_are_one_entry_with_every_text_of_the_plain_page() {
    let rig = Rig::new();
    talk(&rig);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let needles = [
        "go on then",
        "the latch side swells first",
        "the sash is loose",
    ];
    let needles = [needles[0], "latch side swells first", needles[2]];
    let plain = PartSettings {
        merge_exchanges: false,
        ..settings.clone()
    };
    let apart = page(&store, &needles, &plain, 16_000);
    let merged = page(&store, &needles, &settings, 16_000);
    assert_eq!((rows_of(&apart), rows_of(&merged)), (3, 2));
    assert!(chars(&merged) < chars(&apart));
    let parts = |page: &str| -> HashSet<String> {
        page.split(" part=\"")
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(parts(&apart), parts(&merged));
    assert!(merged.starts_with("🎯 RESULTS: 2 matches"));
}

#[test]
fn an_approval_after_a_pause_has_its_own_address_even_when_the_words_repeat() {
    let rig = Rig::new();
    let approve = "Use the revised layout for desktop cards";
    let pause = "Pause that layout change until tomorrow";
    rig.transcript("cards", "ui", &[approve, "ok", pause, "paused", approve]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let mut found = hits(&store, &[approve, pause, approve]);
    let first = found[0].piece.body.id;
    found[2].piece = store
        .next_waiting(0, 100)
        .unwrap()
        .into_iter()
        .find(|piece| piece.text() == approve && piece.body.id != first)
        .unwrap();
    let last = found[2].piece.body.id;
    let rendered = build(
        &store,
        found.clone(),
        &about("desktop layout"),
        &settings,
        &|_| Facts::default(),
        4_096,
    )
    .unwrap();
    assert_eq!(rows_of(&rendered), 3);
    assert_eq!(rendered.matches(approve).count(), 2);
    assert_eq!(rendered.matches(pause).count(), 1);
    for id in [first, last] {
        assert!(rendered.contains(&format!("part=\"{id}\"")));
    }
    let remaining = past(&store, found, 2, &settings).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].piece.body.id, last);
}

#[test]
fn an_assistant_quote_cannot_replace_a_users_words() {
    let rig = Rig::new();
    let words = "Increase the desktop grid from eight cards to ten";
    rig.transcript("cards", "ui", &["what changed", words, words]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let mut found = hits(&store, &[words, words]);
    let role = found[0].piece.body.role;
    found[1].piece = store
        .next_waiting(0, 100)
        .unwrap()
        .into_iter()
        .find(|piece| piece.text() == words && piece.body.role != role)
        .unwrap();
    assert_eq!(entries(&store, found, 2, false, &settings).unwrap(), 2);
}

#[test]
fn a_shortened_primary_hit_marks_its_incomplete_source() {
    let rig = Rig::new();
    rig.transcript("doors", "house", &[&LONG.repeat(16)]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let small = page(&store, &["latch side"], &settings, 600);
    assert_eq!(rows_of(&small), 1);
    assert!(small.contains(" partial=\"true\""));
    let large = page(&store, &["latch side"], &settings, 16_000);
    assert!(!large.contains(" partial="));
}

#[test]
fn a_copy_in_another_conversation_takes_no_place_and_is_named() {
    let rig = Rig::new();
    let said = "Standing brief: keep receipts for every claim you make";
    rig.transcript("one", "doors", &[said, "yes one"]);
    rig.transcript("two", "doors", &[said, "yes two"]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let mut both = hits(&store, &["Standing brief"]);
    let twin = store
        .next_waiting(0, 100)
        .unwrap()
        .into_iter()
        .find(|piece| piece.text() == said && piece.id != both[0].piece.id)
        .unwrap();
    both.push(Hit {
        piece: twin,
        score: 0.5,
        literal: false,
    });
    let name_of = |hit: &Hit| {
        let known = store.conversation_of(hit.piece.body.conv).unwrap();
        known.unwrap().0
    };
    let (first, second) = (name_of(&both[0]), name_of(&both[1]));
    let page = build(
        &store,
        both,
        &about("standing brief"),
        &settings,
        &|_| Facts::default(),
        16_000,
    )
    .unwrap();
    assert_eq!(rows_of(&page), 1);
    assert_eq!(page.matches(said).count(), 1);
    assert!(page.contains(&format!("<cid>{first}</cid>")));
    assert!(page.contains("<copy part=") && page.contains(&format!(">{second}</copy>")));
}

#[test]
fn a_text_that_quotes_the_page_marks_cannot_close_them() {
    let rig = Rig::new();
    let quoted = "it printed ]]></excerpt></r> and <cid>x</cid> & stopped, over and over";
    rig.transcript("q", "doors", &[quoted, "odd"]);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let store = rig.store();
    let page = page(&store, &["it printed"], &settings, 4_000);
    let inner = page
        .split("\n<![CDATA[")
        .nth(1)
        .and_then(|rest| rest.split("]]>\n").next())
        .unwrap();
    assert_eq!(inner.replace("]]]]><![CDATA[>", "]]>"), quoted);
}

#[test]
fn a_stretch_shows_the_words_that_were_asked_and_starts_on_a_word() {
    let text = format!(
        "{}the walnut door swells on the latch side. {}",
        "filler words here ".repeat(80),
        "more filler ".repeat(80)
    );
    let asked = words::different("walnut door latch");
    let shown = stretch(&text, &asked, 200);
    assert!(shown.contains("walnut door swells on the latch side"));
    assert!(chars(&shown) <= 200 && !shown.starts_with(' '));
    assert!(text.contains(&format!(" {}", shown.trim())));
    let chinese = format!(
        "{}部署失败以后先回滚。{}",
        "无关内容".repeat(100),
        "其他".repeat(100)
    );
    let shown = stretch(&chinese, &words::different("为什么要回滚"), 60);
    assert!(shown.contains("回滚"), "{shown}");
    assert_eq!(stretch("short", &asked, 200), "short");
}

#[test]
fn an_empty_answer_is_still_a_page() {
    let rig = Rig::new();
    talk(&rig);
    let settings = PartSettings::default();
    rig.pass(&settings);
    let page = page(&rig.store(), &[], &settings, 16_000);
    assert_eq!(rows_of(&page), 0);
    assert!(page.contains("<count>0</count>"));
}

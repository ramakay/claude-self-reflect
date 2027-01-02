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

use super::*;
use crate::hooks::reaction::Reaction;

/// A transcript of plain messages, and what one pass over it would hand to the database: the
/// events, then the two messages the Stop hook carries to its next run.
fn stored_from(messages: &[(&str, String)]) -> (Vec<IntentEvent>, String, String) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.jsonl");
    let raw: String = messages
        .iter()
        .map(|(role, text)| {
            let line = serde_json::json!({"type": role, "message": {"content": text}});
            format!("{line}\n")
        })
        .collect();
    std::fs::write(&path, &raw).unwrap();
    let sources = source_texts(&path).unwrap();
    let context = EventContext {
        raw_transcript: &raw,
        session_id: "s",
        project: "p",
        transcript_path: &path,
        byte_base: 0,
        min_turn_exclusive: 0,
        initial_prior_user: "",
        initial_prior_assistant: "",
    };
    let (_, turns) = classification_plan(&sources, 0, "");
    extract_from_sources(&sources, &context, &turns, |_, _| ClassifierEvidence {
        reaction: Some(Reaction::Correction),
        proposed: Some(Reaction::Correction),
        confidence: 1.0,
    })
}

#[test]
fn a_secret_in_a_correction_or_beside_it_is_never_stored() {
    // Built at run time, so no credential-shaped text sits in the source.
    let key = format!("ghp_{}", "A1b2C3d4".repeat(5));
    let value = "q7".repeat(12);
    let (events, user, assistant) = stored_from(&[
        ("user", "Build the first approach".into()),
        ("assistant", format!("I set {key} in `src/old.rs`.")),
        (
            "user",
            format!("No, use {key} with\u{e9} \"quotes\" in `src/new.rs`"),
        ),
        ("assistant", format!("Done. export DB_PASSWORD={value}")),
        ("user", format!("Don't send Bearer {value} again")),
        ("assistant", format!("The last token is {key}")),
    ]);
    let all = format!("{events:?} {user} {assistant}");
    assert_eq!(events.len(), 2, "{all}");
    assert!(!all.contains(&key) && !all.contains(&value), "{all}");
    assert_eq!(events[0].file.as_deref(), Some("src/new.rs"));
    // Still the inside of a JSON string, as every reader expects.
    let said: String = serde_json::from_str(&format!("\"{}\"", events[0].quote)).unwrap();
    assert!(said.starts_with("No, use [secret redacted"), "{said}");
    assert!(
        said.ends_with("with\u{e9} \"quotes\" in `src/new.rs`"),
        "{said}"
    );
}

#[test]
fn private_text_is_never_a_quote_not_even_a_sentence_cut_from_inside_the_tag() {
    let (events, user, assistant) = stored_from(&[
        ("user", "Build the first approach".into()),
        ("assistant", "I billed <private>Northstar</private>.".into()),
        (
            "user",
            "<PRIVATE>Northstar pays.\nNo, bill Northstar.\nStop.</Private> thanks".into(),
        ),
        (
            "user",
            "No, call <private>Northstar\ntoday</private> later".into(),
        ),
        ("user", "see <private>\nNo, Northstar again".into()),
    ]);
    let all = format!("{events:?} {user} {assistant}");
    assert!(!all.contains("Northstar"), "{all}");
    assert_eq!(events.len(), 1, "{all}");
    assert_eq!(events[0].quote, "No, call [private]");
    assert_eq!(events[0].prior_claim, "I billed [private].");
    assert_eq!(user, "see [private]");
}

use super::*;
use crate::parts::build::tests::Rig;
use crate::parts::PartSettings;

#[test]
fn show_strips_controls_from_every_stored_field() {
    let opened = Opened {
        session: "session\u{1b}[31m".to_owned(),
        project: "doors\u{1b}[31m".to_owned(),
        target: 0,
        source: "the saved copy (message index)",
        messages: vec![Message {
            seq: 0,
            role: super::super::Role::User,
            kind: super::super::Kind::Text,
            at: "date\u{1b}[31m".to_owned(),
            text: "line one\n\tline two\u{1b}[31m".to_owned(),
        }],
    };
    let mut output = Vec::new();
    write_opened(&mut output, &opened).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(!output.contains('\u{1b}'));
    assert!(output.contains("line one\n\tline two"));
}

#[test]
fn show_reads_live_then_saved_message_and_rejects_a_bad_id() {
    let rig = Rig::new();
    let path = rig.transcript(
        "session",
        "doors",
        &["First message", "The latch needs a shim.", "Third message"],
    );
    rig.pass(&PartSettings::default());
    let store = rig.store();
    let piece = store
        .next_waiting(0, 100)
        .unwrap()
        .into_iter()
        .find(|piece| piece.text().contains("latch"))
        .unwrap();
    let live = read_message(
        &rig.storage,
        &store,
        rig.dir.path(),
        rig.dir.path(),
        piece.id,
        1,
    )
    .unwrap();
    assert_eq!(live.source, "live transcript");
    assert!(live.messages.iter().any(|row| row.text.contains("latch")));
    assert!(live
        .messages
        .iter()
        .any(|row| row.text.contains("First message")));
    assert!(live
        .messages
        .iter()
        .any(|row| row.text.contains("Third message")));
    std::fs::remove_file(path).unwrap();
    let saved = read_message(
        &rig.storage,
        &store,
        rig.dir.path(),
        rig.dir.path(),
        piece.id,
        0,
    )
    .unwrap();
    assert_eq!(saved.source, "the saved copy (message index)");
    assert!(saved.messages.iter().any(|row| row.text.contains("latch")));
    assert!(read_message(
        &rig.storage,
        &store,
        rig.dir.path(),
        rig.dir.path(),
        i64::MAX,
        0
    )
    .unwrap_err()
    .to_string()
    .contains("No message"));
}

#[test]
fn show_prefers_the_transcript_mirror_when_the_live_file_is_gone() {
    use crate::parts::mirrored::tests::{mirrored, row};
    use serde_json::json;
    let rig = Rig::new();
    let (path, _copy) = mirrored(
        &rig,
        "session",
        &[
            row("user", 0, json!("Where is the latch?")),
            row("assistant", 1, json!("The latch is on the walnut door.")),
        ],
    );
    rig.pass(&PartSettings::default());
    let store = rig.store();
    let piece = store
        .next_waiting(0, 100)
        .unwrap()
        .into_iter()
        .find(|piece| piece.text().contains("walnut"))
        .unwrap();
    std::fs::remove_file(path).unwrap();
    let saved = read_message(
        &rig.storage,
        &store,
        rig.dir.path(),
        rig.dir.path(),
        piece.id,
        0,
    )
    .unwrap();
    assert_eq!(saved.source, "the saved copy (transcript mirror)");
    assert!(saved.messages.iter().any(|row| row.text.contains("walnut")));
}

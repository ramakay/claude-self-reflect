use super::*;

/// Forwarded dreams, forwarded side-agent notes and prose that only
/// mentions them all import byte-identical; the detector may label a
/// forward, never cut it.
#[test]
fn forwarded_notes_and_mentions_import_byte_identical() {
    use crate::extraction::provenance::probes;
    let forward = probes::hindi_forward();
    let inputs = vec![
        probes::CARD_REQUEST.to_string(),
        probes::attribution_talk(),
        format!("{forward}\n\nNo, keep the current palette.\n\n{forward}"),
        YSK_FORWARD.to_string(),
        format!("{YSK_FORWARD}\n\nwhat do you think about this?"),
        format!("First, my own line.\n\n{YSK_FORWARD}\n\nand this is after."),
        "Here is a note offered by CSR (claude-self-reflect):\n\n> **Settled**\n>\n> The cap landed [commit f154ead].".to_string(),
        YSK_FORWARD.replace('\n', "\r\n"),
        format!("{YSK_FORWARD}\n\n  ship it  \n"),
        "what if the dreamer asked fewer questions while I work?".to_string(),
        "Here is a note offered by a side agent: it was wrong.".to_string(),
        "> Here is a note offered by a side agent:\n>\n> quoted by me".to_string(),
    ];
    for (n, input) in inputs.iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("forward-{n}.jsonl"));
        std::fs::write(
            &path,
            serde_json::json!({
                "type": "user",
                "uuid": "m1",
                "timestamp": "2026-10-13T00:00:00Z",
                "message": {"content": input}
            })
            .to_string(),
        )
        .unwrap();
        let parsed = parse_jsonl_file_with_stats(&path, "project").unwrap();
        let stored: String = parsed.chunks.iter().map(|c| c.content.as_str()).collect();
        if parsed.chunks.len() == 1 {
            assert_eq!(stored, input.trim(), "input {n} was edited at import");
        } else {
            // chunk edges trim the whitespace they split at; nothing else moves
            let squeeze = |t: &str| t.split_whitespace().collect::<String>();
            assert_eq!(
                squeeze(&stored),
                squeeze(input),
                "input {n} was edited at import"
            );
        }
    }
    // the forwarded side-agent note is a detector hit (a label), not a cut
    assert!(contamination::has_csr_text(YSK_FORWARD));
    assert!(!contamination::has_csr_text(probes::CARD_REQUEST));
}

use super::*;

fn labeled(text: &str) -> bool {
    crate::import::contamination::has_csr_text(text)
}

/// The readers that make derived artifacts agree on `input`: extraction and
/// the query-side emission stripper. (The stored conversation is not one of
/// them: import keeps every byte, and the detector only labels.)
fn own_words_agree(input: &str, mine: Option<&str>) {
    assert_eq!(extractable(input).as_deref(), mine, "extractable: {input}");
    assert_eq!(
        strip_csr_emissions(input),
        mine.unwrap_or(""),
        "strip_csr_emissions: {input}"
    );
}

/// The v2 emitters' normalization: an inner ” becomes a straight quote.
fn straight(text: &str) -> String {
    text.replace('\u{201d}', "\"")
}

/// `<head>“<body>”` within `most` characters, the body cut with `…` (still closed) when it does not fit.
fn envelope(head: &str, body: &str, most: usize) -> String {
    let body = straight(body);
    let room = most - head.chars().count() - 2;
    let body = if body.chars().count() > room {
        format!(
            "{}\u{2026}",
            body.chars().take(room - 1).collect::<String>()
        )
    } else {
        body
    };
    format!("{head}\u{201c}{body}\u{201d}")
}

fn v2_pane(question: &str, reasoning: &str) -> String {
    let head = format!(
        "CSR's dreamer asked this while you worked, quoted: \u{201c}{}\u{201d} Its reasoning: ",
        straight(question)
    );
    envelope(&head, reasoning, 700)
}

fn v2_card(stage: &str, body: &str) -> String {
    envelope(
        &format!("CSR's compaction card ({stage}), quoted: "),
        body,
        1200,
    )
}

fn v2_story(rev: usize, body: &str) -> String {
    envelope(
        &format!("CSR's story of this session, rev {rev}, quoted: "),
        body,
        700,
    )
}

fn v2_band(question: &str, title: &str, reasoning: &str) -> String {
    format!(
        "\u{201c}{}\u{201d}\n\nCSR's dreamer asked this while you worked, quoted. Its reasoning:\n\n> **{title}**\n> {reasoning}",
        straight(question)
    )
}

#[test]
fn v2_forwards_round_trip_to_exactly_the_typed_reply() {
    let long = "Two surfaces already read the same inks, and the \u{201c}deck\u{201d} does too. "
        .repeat(30);
    let sends = [
        v2_pane("What if we cache it?", "Two callers read the same file."),
        v2_pane("What if we cache it?", &long),
        v2_card(
            "compacted by csr",
            "Context: 274k \u{2192} 70k tokens. Learnt: \u{201c}Never\u{201d} skip validation.",
        ),
        v2_card("compacting", &long),
        v2_story(3, "The session covered iOS fixes for Bold."),
        v2_story(3, &long),
    ];
    for send in &sends {
        own_words_agree(send, None);
        own_words_agree(
            &format!("Before I send this: {send} and after it, my reply."),
            Some("Before I send this: and after it, my reply."),
        );
        own_words_agree(&format!("2{send}\nmy reply"), Some("my reply"));
        // A quoted line is a mention to the import remover (every byte
        // stays); extraction and the query side still cut the forward.
        let quoted = format!("> {send} Keep it.");
        assert_eq!(extractable(&quoted).as_deref(), Some("Keep it."));
        assert_eq!(strip_csr_emissions(&quoted), "Keep it.");
        assert!(!labeled(&quoted), "a quoted line is a mention");
    }
    // The cut ones end on `…”` inside their limit.
    assert_eq!(sends[1].chars().count(), 700);
    assert!(sends[1].ends_with("\u{2026}\u{201d}"));
    assert_eq!(sends[3].chars().count(), 1200);
    // Two forwards on one line, the person's words between them.
    own_words_agree(&format!("{} then {}", sends[0], sends[2]), Some("then"));

    let band = v2_band("What if we reuse the palette?", "Reuse", "Shared colours.");
    own_words_agree(&band, None);
    own_words_agree(
        &format!("Earlier note.\n\n{band}\n\nNo, keep the current palette."),
        Some("Earlier note.\n\nNo, keep the current palette."),
    );
}

#[test]
fn nested_host_memory_cuts_only_attributable_ranges() {
    let text = format!("Current request: preserve the check.\n{HOST_MEMORY_SENTINEL}\nOld score +2.5\n{HOST_MEMORY_SENTINEL}\nPut the wine back.\n{HOST_MEMORY_END}\n{HOST_MEMORY_END}\nCurrent directive: pause the release.");
    let cleaned = strip_host_memory(&text);
    assert_eq!(
        cleaned,
        "Current request: preserve the check.\nCurrent directive: pause the release."
    );
    assert_eq!(extractable(&text).as_deref(), Some(cleaned.as_str()));
    assert!(is_csr_emission(&text));
    let literal = format!("Preserve the {HOST_MEMORY_SENTINEL} marker in the parser.");
    assert_eq!(strip_host_memory(&literal), literal);
    assert_eq!(extractable(&literal).as_deref(), Some(literal.as_str()));
    let code = format!("```text\n{HOST_MEMORY_SENTINEL}\nexample\n{HOST_MEMORY_END}\n```");
    assert_eq!(strip_host_memory(&code), code);
}

#[test]
fn story_recap_and_remembered_sends_are_cut_out() {
    let story = "CSR's story of this session, rev 2: The session covered iOS fixes for Bold and a new look family.\n\nis this accurate? what is left";
    assert_eq!(strip_csr_emissions(story), "is this accurate? what is left");
    let recap = "recap [1m ago]: Which memory profiling fix shipped as 9.5.6: PR #302 memory-mapped the vectors... [[CSR:RECAP]]\n\nwhy is this the recap? I was working on the pane";
    assert_eq!(
        strip_csr_emissions(recap),
        "why is this the recap? I was working on the pane"
    );
    let note = "CSR remembered: “Radio metric break 1 landed” (2 weeks ago · Campaigns). does this still hold?";
    assert_eq!(strip_csr_emissions(note), "does this still hold?");
    let session = "CSR remembered a past session: “Bold separation work” (yesterday · EnhanceMe). The rest of it: csr_reflect_on_past(\"conv_00000000-0000-4000-8000-000000000001\") pick it up";
    assert_eq!(strip_csr_emissions(session), "pick it up");
}

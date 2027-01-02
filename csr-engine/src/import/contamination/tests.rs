use super::*;

fn assert_unlabeled(text: &str) {
    assert!(detect(text).is_empty(), "labeled a mention: {text:?}");
}

/// The companion's agents envelope (the removed `bin/agents.py`): an opening marker line, one
/// JSON line, a closing marker line. All three lines are one hit; a marker line
/// without that shape is still a hit on its own.
#[test]
fn a_complete_agents_envelope_is_one_hit_and_a_lone_marker_line_still_is() {
    let envelope = "[[CSR:AGENTS:v1]]\n{\"kind\":\"handoff\",\"session\":\"synthetic-session\",\"request\":\"req-0123456789abcdef\",\"thread\":\"000000000001\",\"instruction\":\"Copy this envelope unchanged into the background agent's prompt.\"}\n[[/CSR:AGENTS:v1]]\n";
    let hits = detect(envelope);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].formatter, "plugin_agents_v1");
    assert_eq!(
        (hits[0].start_byte, hits[0].end_byte),
        (0, envelope.len()),
        "marker, JSON and marker are one span"
    );
    // after the person's words, and with CRLF line ends
    let pasted = format!("here it is:\n{}", envelope.replace('\n', "\r\n"));
    let hits = detect(&pasted);
    assert_eq!(hits.len(), 1, "{pasted:?}");
    assert_eq!(hits[0].end_byte, pasted.len());

    // not the envelope's shape: each marker line is still a hit, nothing else is
    fn marker_only(text: &str) -> Vec<&str> {
        detect(text)
            .iter()
            .map(|hit| &text[hit.start_byte..hit.end_byte])
            .collect()
    }
    let open = "[[CSR:AGENTS:v1]]";
    let close = "[[/CSR:AGENTS:v1]]";
    for (name, text) in [
        (
            "JSON that is not an object",
            format!("{open}\n[1,2]\n{close}\n"),
        ),
        ("prose between", format!("{open}\nsome words\n{close}\n")),
        (
            "two lines between",
            format!("{open}\n{{}}\n{{}}\n{close}\n"),
        ),
        ("nothing between", format!("{open}\n{close}\n")),
    ] {
        assert_eq!(
            marker_only(&text),
            [format!("{open}\n"), format!("{close}\n")],
            "{name}"
        );
    }
    assert_eq!(marker_only(&format!("{open}\n")), [format!("{open}\n")]);
    assert_eq!(marker_only(close), [close]);
    // a mention is not one
    assert_unlabeled("the marker [[CSR:AGENTS:v1]] opens it");
    assert_unlabeled("`[[CSR:AGENTS:v1]]`");
    assert_unlabeled("> [[CSR:AGENTS:v1]]");
    assert_unlabeled(&format!("```\n{envelope}```\n"));
}

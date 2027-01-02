use super::*;

#[test]
fn a_short_fallback_abstains_on_every_path() {
    // The first task has no clean rendering and no clause to cut; the
    // heaviest other segment is a 3-word side request: abstain.
    let long = format!("{} end", "word ".repeat(40));
    let mut lines = segment(&long, "a", 5);
    lines.extend(segment("stopped check now", "b", 40));
    let ep = extract(&lines);
    assert_eq!(ep.anchor_request, None);
    // The recap, CONTINUUM fallback and EPISODE INDEX (which the pickup
    // renders through) all read the same anchor.
    assert_eq!(crate::hooks::recap::recap_intent(&ep), None);
    let continuum = crate::hooks::session_start::format_tier0_block(&ep, &[], "now");
    assert!(
        continuum.starts_with("CSR CONTINUUM [now]: (no clean intent)\n"),
        "{continuum}"
    );
    let index = crate::hooks::session_start::format_episode_index(&[(ep.clone(), "now".into())]);
    assert!(index.contains("- [now] (no clean intent) — "), "{index}");
    assert!(!index.contains("stopped check now"), "{index}");

    // Six words or more: the fallback stands.
    let mut lines = segment(&long, "a", 5);
    lines.extend(segment("stopped, check the render log now", "b", 40));
    assert_eq!(
        extract(&lines).anchor_request.as_deref(),
        Some("stopped, check the render log now")
    );
}

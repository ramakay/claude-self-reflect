use super::*;

const LINE: &str = "Which verifier check would settle “Pillar 3 — Release/Mirror Safety”?";
const TITLE: &str = "Check “Pillar 3 — Release/Mirror Safety”";

#[test]
fn an_entry_keeps_its_two_fields_whatever_they_hold() {
    for (line, title) in [
        (LINE, Some(TITLE)),
        ("Is a — b?", None),
        ("a\",\"b", Some("[1]")),
    ] {
        let seen = Seen::read(&seen_entry(line, title));
        assert_eq!((seen.line.as_str(), seen.title.as_deref()), (line, title));
        assert_eq!(seen.question(), line);
    }
    // An empty title is none, and an old text stays readable.
    assert_eq!(Seen::read(&seen_entry(LINE, Some(""))).title, None);
    let old = Seen::read(&format!("{LINE} — {TITLE}"));
    assert_eq!(old.question(), LINE);
    assert_eq!(old.shown(), format!("{LINE} — {TITLE}"));
    // Not ours, though it starts like one.
    assert_eq!(
        Seen::read("[draft] What if?").question(),
        "[draft] What if?"
    );
}

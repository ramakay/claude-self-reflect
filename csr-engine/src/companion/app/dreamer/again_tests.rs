use super::*;

const LINE: &str = "Which verifier check would settle “Pillar 3 — Release/Mirror Safety”?";
const TITLE: &str = "Check “Pillar 3 — Release/Mirror Safety”";

fn dream(line: &str, text: &str) -> Dream {
    Dream {
        line: line.into(),
        title: TITLE.into(),
        text: text.into(),
    }
}

fn row(sid: &str, line: &str, text: &str) -> Value {
    json!({"kind":"dream","id":"d","session":sid,"line":line,"title":TITLE,"text":text,"at":1})
}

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

#[test]
fn a_question_comes_back_only_on_a_receipt_it_did_not_have() {
    let first = "On 08-26 [session dc24d328]. Fixed in [commit f46448c1].";
    let log = [row("s", LINE, first), row("other", "Q?", "")];
    let asked = before(&log, "s");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked_here(&dream(LINE, first), &asked), Asked::Before);
    // Fewer receipts, other words, or a receipt nobody found: the same evidence.
    for text in [
        "",
        "Said another way.",
        "See [session dc24d328].",
        "See [commit abcdef12] (not found in this repo: unchecked).",
    ] {
        assert_eq!(asked_here(&dream(LINE, text), &asked), Asked::Before);
    }
    let new = dream(LINE, "Now [commit 0123456789] failed.");
    assert_eq!(asked_here(&new, &asked), Asked::NewEvidence);
    assert_eq!(asked_here(&dream("Another?", first), &asked), Asked::Never);
    // Across the first two forms of it, each receipt counts as had.
    let twice = before(
        &[
            row("s", LINE, first),
            row("s", LINE, "Now [commit 0123456789] failed."),
        ],
        "s",
    );
    assert_eq!(asked_here(&new, &twice), Asked::Before);
}

#[test]
fn what_the_person_had_thought_of_never_comes_back() {
    let asked = before(&[row("s", LINE, "")], "s");
    let new = dream(LINE, "Now [commit 0123456789] failed.");
    let entry = seen_entry(LINE, Some(TITLE));
    assert!(!repeats(&new, std::slice::from_ref(&entry), &[], &asked));
    assert!(repeats(&new, &[], std::slice::from_ref(&entry), &asked));
    // Seen in another session: a repeat here whatever it cites.
    assert!(repeats(&new, &[entry], &[], &[]));
}

#[test]
fn the_log_s_text_and_batches_are_read_for_this_session_only() {
    let batch = json!({"kind":"batch","session":"s","at":2,"dreams":[
        {"id":"a","line":"A?"},{"id":"b","line":"B?","session":"t"}]});
    let log = format!("{}\nnot json s\n{batch}\n", row("t", LINE, ""));
    let lines = |sid| -> Vec<String> { before_in(&log, sid).into_iter().map(|b| b.line).collect() };
    assert_eq!(lines("s"), ["A?"]);
    assert_eq!(lines("t"), [LINE, "B?"]);
    assert!(lines("").is_empty());
}

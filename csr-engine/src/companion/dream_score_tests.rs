use super::*;

const NOW: f64 = 1_800_000_000.;

fn dream(id: &str, days_ago: f64, reader: Option<&str>) -> Value {
    let mut row = json!({"kind":"dream","id":id,"at":NOW - days_ago * DAY,"line":"What if?"});
    if let Some(reader) = reader {
        row["reader"] = json!(reader);
    }
    row
}

/// An answer row written `hours` after the dream's day began; `extra` adds the verdict fields.
fn answer(id: &str, word: &str, hours: f64, extra: Value) -> Value {
    let mut row =
        json!({"kind":"answer","id":id,"answer":word,"at":NOW - 40. * DAY + hours * 3600.});
    for (key, value) in extra.as_object().into_iter().flatten() {
        row[key] = value.clone();
    }
    row
}

fn verdict(id: &str, by: &str, label: &str, hours: f64, words: &str, wrong: bool) -> Value {
    answer(
        id,
        &format!("{by}_{label}"),
        hours,
        json!({"by": by, "label": label, "premise_wrong": wrong, "words": words}),
    )
}

/// Mixed Claude and Neon dreams over 40 days and what became of them.
fn log() -> Vec<Value> {
    let mut rows = vec![
        // Neon: made inside 7 days.
        dream("n1", 1., Some("neon")),
        dream("n2", 2., Some("neon")),
        dream("n3", 3., Some("neon")),
        dream("n4", 5., Some("neon")),
        dream("n5", 6., Some("neon")),
        // Neon: 8 to 35 days old.
        dream("n10", 8., Some("neon")),
        dream("n9", 12., Some("neon")),
        dream("n6", 10., Some("neon")),
        dream("n7", 20., Some("neon")),
        dream("n8", 35., Some("neon")),
        // Claude's own.
        dream("c1", 1., None),
        dream("c1", 1., None),
        dream("c2", 4., None),
        dream("c3", 9., None),
        dream("c4", 40., None),
        dream("c5", 3., None),
        // A batch: its dream takes the batch's time and reader.
        json!({"kind":"batch","at":NOW - 2. * DAY,"reader":"neon","dreams":[
            {"id":"b1","line":"What if batched?"}]}),
    ];
    rows.extend([
        // n1: sent, first queued, then built (the later verdict counts).
        answer("n1", "sent", 1., json!({})),
        verdict("n1", "claude", "queued", 2., "", false),
        verdict("n1", "claude", "built", 3., "", false),
        // n2 and n3: rejected for the same reason, spelt twice; the premise of n2 was wrong.
        answer("n2", "sent", 1., json!({})),
        verdict("n2", "claude", "rejected", 2., "already finished", true),
        answer("n3", "sent", 1., json!({})),
        verdict("n3", "codex", "rejected", 2., "“already  finished”", false),
        answer("n4", "ignored", 1., json!({})),
        // n5 was only carried to the next chapter: no answer.
        answer("n5", "carried", 1., json!({})),
        answer("b1", "ignored", 1., json!({})),
        // 8 to 35 days old.
        answer("n6", "sent", 1., json!({})),
        verdict("n6", "claude", "queued", 2., "", false),
        answer("n7", "sent", 1., json!({})),
        verdict("n7", "agy", "partial", 2., "", false),
        verdict("n8", "claude", "built", 2., "", false),
        answer("n9", "helpful", 1., json!({})),
        // The person's own no: a reason in `said`, and Claude never saw it.
        answer("n10", "rejected", 1., json!({"said": "wrong repo"})),
        // Claude's dreams.
        answer("c1", "sent", 1., json!({})),
        verdict("c1", "claude", "built", 2., "", true),
        answer("c2", "ask_claude", 1., json!({})),
        answer("c3", "sent", 1., json!({})),
        verdict("c4", "claude", "built", 1., "", false),
        // Ignored first, then sent: one dream, counted as sent only.
        answer("c5", "ignored", 1., json!({})),
        answer("c5", "sent", 2., json!({})),
        // An answer to a dream the log does not hold names no reader.
        answer("ghost", "ignored", 1., json!({})),
    ]);
    rows
}

fn scores() -> Vec<Score> {
    let (dreams, answers) = split(&log());
    all(&dreams, &answers, NOW)
}

#[test]
fn milestone_t2_3_score_splits_7d_30d_by_reader_and_groups_rejections() {
    let [neon7, neon30, claude7, claude30] = <[Score; 4]>::try_from(scores()).unwrap();
    let reasons = |pairs: &[(&str, usize)]| -> Vec<(String, usize)> {
        pairs.iter().map(|(w, n)| (w.to_string(), *n)).collect()
    };
    assert_eq!(
        neon7,
        Score {
            reader: "Neon".into(),
            days: 7,
            offered: 6,
            answered: 5,
            sent: 3,
            adopted: 1,
            built: 1,
            queued: 0,
            partial: 0,
            rejected: 2,
            ignored: 2,
            premise_wrong: 1,
            rejected_premise_wrong: 1,
            reasons: reasons(&[("already finished", 2)]),
        }
    );
    assert_eq!(
        neon30,
        Score {
            reader: "Neon".into(),
            days: 30,
            offered: 10,
            answered: 9,
            sent: 5,
            adopted: 2,
            built: 1,
            queued: 1,
            partial: 1,
            rejected: 3,
            ignored: 2,
            premise_wrong: 1,
            rejected_premise_wrong: 1,
            reasons: reasons(&[("already finished", 2), ("wrong repo", 1)]),
        }
    );
    assert_eq!(
        claude7,
        Score {
            reader: "Claude".into(),
            days: 7,
            offered: 3,
            answered: 3,
            sent: 2,
            adopted: 1,
            built: 1,
            premise_wrong: 1,
            ..Score::default()
        }
    );
    assert_eq!(
        (claude30.offered, claude30.answered, claude30.sent),
        (4, 4, 3)
    );
    assert_eq!(
        (claude30.built, claude30.ignored, claude30.premise_wrong),
        (1, 0, 1)
    );
    for s in [&neon7, &neon30, &claude7, &claude30] {
        assert!(s.offered >= s.sent && s.sent >= s.built, "{s:?}");
    }
    assert_eq!(
        learn_line(&neon7),
        "Neon 7d: 6 offered, 3 sent, 1 built, 2 rejected (1 wrong premise), 2 ignored"
    );
    assert_eq!(
        learn_line(&neon30),
        "Neon 30d: 10 offered, 5 sent, 1 helpful, 1 built, 1 queued, 1 partial, \
         3 rejected (1 wrong premise), 2 ignored"
    );
    assert_eq!(
        learn_line(&claude7),
        "Claude 7d: 3 offered, 2 sent, 1 built, 1 wrong premise"
    );
    assert_eq!(
        reasons_line(&neon30).as_deref(),
        Some("Neon 30d said no: “already finished” ×2, “wrong repo” ×1")
    );
    assert_eq!(reasons_line(&claude30), None);
}

#[test]
fn routed_dreams_keep_the_reader_separate_from_the_judge() {
    let rows = [
        dream("legacy", 1., None),
        dream("host", 2., Some("host")),
        dream("claude", 2., Some("claude")),
        dream("sol", 1., Some("codex-sol")),
        json!({
            "kind": "batch", "at": NOW - 8. * DAY, "reader": "agy-claude",
            "dreams": [{"id": "agy-c"}, {"id": "agy-g", "reader": "agy-gpt"}],
        }),
        dream("unknown", 1., Some("other\u{1b}[2J")),
        json!({"kind": "dream", "id": "invalid", "at": NOW - DAY, "reader": false}),
        verdict("sol", "claude", "built", 1., "", false),
        verdict("agy-c", "codex", "partial", 1., "", false),
        verdict("agy-g", "claude", "queued", 1., "", false),
    ];
    let (dreams, answers) = split(&rows);
    let scored = all(&dreams, &answers, NOW);
    let summaries: Vec<_> = scored
        .iter()
        .map(|s| {
            (
                s.reader.as_str(),
                s.days,
                s.offered,
                s.built,
                s.partial,
                s.queued,
            )
        })
        .collect();
    assert_eq!(
        summaries,
        [
            ("Neon", 7, 0, 0, 0, 0),
            ("Neon", 30, 0, 0, 0, 0),
            ("Claude", 7, 3, 0, 0, 0),
            ("Claude", 30, 3, 0, 0, 0),
            ("Codex Sol", 7, 1, 1, 0, 0),
            ("Codex Sol", 30, 1, 1, 0, 0),
            ("Claude via AGY", 7, 0, 0, 0, 0),
            ("Claude via AGY", 30, 1, 0, 1, 0),
            ("GPT via AGY", 7, 0, 0, 0, 0),
            ("GPT via AGY", 30, 1, 0, 0, 1),
            ("Unknown reader", 7, 2, 0, 0, 0),
            ("Unknown reader", 30, 2, 0, 0, 0),
        ]
    );
    let old = [dream("expired-sol", 31., Some("codex-sol"))];
    assert_eq!(all(&old, &[], NOW).len(), 4);
}

#[test]
fn no_answers_says_so_and_never_a_rate() {
    let none = score(&[], &[], NOW, Reader::Neon, 7);
    assert_eq!(learn_line(&none), "Neon 7d: no answers yet");
    // Dreams made, none answered.
    let only = [dream("x", 1., Some("neon")), dream("y", 2., Some("neon"))];
    let line = learn_line(&score(&only, &[], NOW, Reader::Neon, 7));
    assert_eq!(line, "Neon 7d: 2 offered, no answers yet");
    for s in scores() {
        assert!(!learn_line(&s).contains('%'), "{}", learn_line(&s));
    }
}

#[test]
fn the_verdict_label_reads_prefixed_answers_and_the_label_field_only() {
    let row = |answer: &str| json!({"answer": answer});
    assert_eq!(verdict_label(&row("claude_built")), Some("built"));
    assert_eq!(verdict_label(&row("agy_unclear")), Some("unclear"));
    assert_eq!(verdict_label(&row("rejected")), Some("rejected"));
    assert_eq!(
        verdict_label(&json!({"answer":"x","label":"queued"})),
        Some("queued")
    );
    for word in [
        "ask_claude",
        "not_relevant",
        "thought_of_it",
        "got_it",
        "sent",
        "helpful",
    ] {
        assert_eq!(verdict_label(&row(word)), None, "{word}");
    }
}

#[test]
fn read_keeps_a_tail_of_the_log_and_scores_what_was_appended() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_path_buf());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let file = paths.keep.join("dreams.jsonl");
    let lines = |rows: &[Value]| {
        rows.iter()
            .map(|r| r.to_string() + "\n")
            .collect::<String>()
    };
    let first = lines(&[
        dream("a", 1., Some("neon")),
        json!({"kind":"look","at":NOW}),
    ]);
    std::fs::write(&file, first).unwrap();
    let before = read(&paths, NOW);
    assert_eq!(before[0]["offered"], 1);
    assert_eq!(before[0]["answered"], 0);
    let more = lines(&[
        answer("a", "sent", 1., json!({})),
        verdict("a", "claude", "built", 2., "", false),
    ]);
    let mut open = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    std::io::Write::write_all(&mut open, more.as_bytes()).unwrap();
    let after = read(&paths, NOW);
    assert_eq!(
        (after[0]["sent"].as_u64(), after[0]["built"].as_u64()),
        (Some(1), Some(1))
    );
}

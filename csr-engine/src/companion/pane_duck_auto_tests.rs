use super::*;
use serde_json::json;

#[test]
fn an_answer_that_ends_in_a_question_waits_for_the_person() {
    for said in [
        "Done.\n\nShall I push it?",
        "Which one? ",
        "**Merge it now?**\n\n",
        "はい、進めますか？",
    ] {
        assert!(asks(said), "{said}");
    }
    for said in [
        "",
        "Done.",
        "Why? Because it was slow.",
        "Is it ready?\nYes, it is.",
    ] {
        assert!(!asks(said), "{said}");
    }
}

#[test]
fn a_compaction_that_counts_or_runs_is_seen_for_both_agents() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().into());
    let dir = paths.keep.join("codex-compact");
    std::fs::create_dir_all(&dir).unwrap();
    const THREAD: &str = "01a2ae3a-c318-79f3-bfc5-b760e8094fbe";
    let sid = format!("codex:{THREAD}");
    let file = |end: &str| dir.join(format!("{sid}{end}"));
    let codex = |state: Value| {
        std::fs::write(file(".json"), state.to_string()).unwrap();
        compacts(&paths, &sid, 1000.)
    };
    // An older companion may have left a countdown and its heartbeat on disk.
    // Keep recognizing it until the old run is gone.
    let beat = |at: f64| std::fs::write(file(".beat"), json!({ "at": at }).to_string()).unwrap();
    beat(998.);
    assert!(codex(json!({"state":"countdown","at":985.})));
    beat(900.);
    assert!(
        !codex(json!({"state":"countdown","at":900.})),
        "its run is gone"
    );
    assert!(codex(json!({"state":"compacting","at":800.})));
    assert!(!codex(json!({"state":"compacting","at":500.})));
    assert!(!codex(json!({"state":"planned","at":999.})));
    assert!(!compacts(&paths, "codex:other", 1000.));
    // Claude Code's own band keeps its state in the companion's store.
    assert!(!compacts(&paths, "s1", 1000.));
    let store = crate::companion::store::Store::at(paths.keep.join("companion.db"));
    let claude = |view: Value| {
        store.set("s1", "compact", &view).unwrap();
        compacts(&paths, "s1", 1000.)
    };
    assert!(claude(json!({"kind":"countdown","endsAt":1_015_000.})));
    assert!(!claude(json!({"kind":"countdown","endsAt":900_000.})));
    assert!(!claude(json!({"kind":"offer"})));
}

#[test]
fn a_press_ends_the_look_that_runs_and_not_the_next_one() {
    let mut auto = Auto::default();
    let runs = Arc::downgrade(&auto.wanted);
    assert_eq!(runs.strong_count(), 1);
    auto.halt();
    assert_eq!(runs.strong_count(), 0);
    assert_eq!(Arc::downgrade(&auto.wanted).strong_count(), 1);
}

#[test]
fn every_wait_has_its_own_words_and_none_names_a_code_word() {
    let all = [
        Wait::Working,
        Wait::Question,
        Wait::Focused,
        Wait::Draft,
        Wait::Unread,
        Wait::NoWindow,
        Wait::Compact,
        Wait::Turn,
        Wait::Day,
        Wait::Elsewhere,
        Wait::Slow,
    ];
    let words: std::collections::BTreeSet<_> = all.into_iter().filter_map(why).collect();
    assert_eq!(words.len(), all.len());
    // Whoever reads a card sees the page: this reason would be untrue the moment it is read.
    assert_eq!(why(Wait::Unseen), None);
    for line in words {
        assert!(line.starts_with("Waits") && line.len() <= 40, "{line}");
        assert!(!line.to_lowercase().contains("rune") && !line.contains("RSI"));
    }
}

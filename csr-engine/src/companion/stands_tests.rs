use super::*;
use crate::bridge::team::{RunRef, TeamMember};
use serde_json::json;

const NOW: f64 = 1_800_000_000.;

fn composition() -> Composition {
    Composition::build(&json!({}), &json!({"id": "s"}), NOW)
}

fn texts(lines: &[Line]) -> Vec<String> {
    lines.iter().map(|l| l.text.clone()).collect()
}

#[test]
fn four_lines_each_with_a_label_and_a_source() {
    let lines = lines(&Facts::default());
    assert_eq!(
        lines.iter().map(|l| l.label.as_str()).collect::<Vec<_>>(),
        ["Done", "Now", "Next", "Blocked"]
    );
    assert!(lines.iter().all(|l| !l.source.is_empty()));
    assert_eq!(
        texts(&lines),
        [
            "Unknown.",
            "Claude waits for your prompt.",
            "Unknown.",
            "Nothing blocks the work."
        ]
    );
}

#[test]
fn every_line_is_twelve_words_at_most() {
    let facts = Facts {
        story: Some(("the API lane bills the key, not the plan".into(), false)),
        runs: vec![
            ("Codex".into(), "usage card".into()),
            ("agy".into(), "bulk".into()),
        ],
        api: 2,
        next_task: Some("review the masthead design".into()),
        asks: 3,
        ..Facts::default()
    };
    for line in lines(&facts) {
        assert!(line.text.split_whitespace().count() <= 12);
    }
}

#[test]
fn done_is_the_story_claim_and_says_when_no_receipt_grounds_it() {
    let mut c = composition();
    c.shifts = vec![
        json!({"claim": "the API lane bills the key, not the plan", "grounded": false}),
        json!({"claim": "older claim", "grounded": true}),
    ];
    let done = &lines(&Facts::of(&c, &json!({}), None))[0];
    assert_eq!(done.text, "The API lane bills the key, not the plan.");
    assert_eq!(done.note, "(not checked)");
    c.shifts[0]["grounded"] = json!(true);
    assert_eq!(lines(&Facts::of(&c, &json!({}), None))[0].note, "");
}

#[test]
fn with_no_story_done_counts_the_commits_in_this_repo() {
    let since = NOW - 3600.;
    let facts = Facts {
        commits: Some(Commits { count: 5, since }),
        ..Facts::default()
    };
    let done = &lines(&facts)[0];
    assert_eq!(
        done.text,
        format!("5 commits in this repo since {}.", clock(since))
    );
    assert_eq!(done.source, "git log in the session's folder");
    let one = Facts {
        commits: Some(Commits { count: 1, since }),
        ..Facts::default()
    };
    assert!(lines(&one)[0].text.starts_with("1 commit in this repo"));
}

#[test]
fn now_names_the_running_workers_and_next_the_bridge_task() {
    let mut c = composition();
    c.bridge.team = vec![
        TeamMember {
            provider: "codex".into(),
            session: "w".into(),
            role: "worker".into(),
            state: "running".into(),
            run: Some(RunRef {
                id: "r1".into(),
                label: "usage card".into(),
                lane: "codex".into(),
                task_item: None,
            }),
            ..TeamMember::default()
        },
        TeamMember {
            provider: "claude".into(),
            session: "s".into(),
            you: true,
            state: "busy".into(),
            ..TeamMember::default()
        },
    ];
    c.bridge.card.next_task = Some("review the masthead design".into());
    c.bridge.card.waiting_rows = vec![0];
    c.should_be = vec![json!({"line": "x", "next": "make it a skill"})];
    let got = texts(&lines(&Facts::of(&c, &json!({"busy": true}), None)));
    assert_eq!(got[1], "Codex runs \"usage card\".");
    assert_eq!(got[2], "Review the masthead design.");
    assert_eq!(got[3], "1 ask waits for you.");
    c.bridge.card.next_task = None;
    let got = lines(&Facts::of(&c, &json!({"busy": true}), None));
    assert_eq!(got[2].text, "Make it a skill.");
    assert_eq!(got[2].source, "the dreamer's last look");
}

#[test]
fn now_counts_api_workers_and_falls_back_to_the_turn_state() {
    let facts = Facts {
        api: 1,
        ..Facts::default()
    };
    assert_eq!(lines(&facts)[1].text, "1 API worker runs.");
    let busy = Facts {
        busy: true,
        ..Facts::default()
    };
    assert_eq!(lines(&busy)[1].text, "Claude works on your prompt.");
}

#[test]
fn the_commit_window_starts_at_the_last_compaction_or_twelve_hours_ago() {
    assert_eq!(window_start(&json!({}), NOW), NOW - GIT_WINDOW);
    assert_eq!(
        window_start(&json!({"compacts": [NOW - 50_000., NOW - 600.]}), NOW),
        NOW - 600.
    );
    assert_eq!(count_since("100\n200\n300\nbad\n", 200.), 2);
}

#[test]
fn git_log_runs_off_the_frame_and_a_slow_one_is_cut_at_its_timeout() {
    let d = tempfile::tempdir().unwrap();
    // Not a repo: git fails, the count stays unknown.
    assert_eq!(git_times(d.path(), Duration::from_secs(5)), None);
    // No folder: no git at all.
    assert_eq!(commits(Path::new(""), 0., NOW), None);
    // The first frame never waits: it has no answer yet.
    let started = Instant::now();
    assert_eq!(commits(d.path(), NOW - 10., NOW), None);
    assert!(started.elapsed() < GIT_TIMEOUT);
    // A timeout of 0 kills the run before it answers.
    assert_eq!(git_times(d.path(), Duration::ZERO), None);
}

#[test]
fn sentence_capitalizes_and_ends_with_a_stop() {
    assert_eq!(sentence("  review   it "), "Review it.");
    assert_eq!(sentence("Done!"), "Done!");
    assert_eq!(sentence(""), "");
}

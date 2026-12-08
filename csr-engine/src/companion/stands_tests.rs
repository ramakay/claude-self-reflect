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
    assert!(
        texts(&lines)
            == [
                "Unknown.",
                "The session waits for your prompt.",
                "Unknown.",
                "Nothing blocks the work."
            ],
        "work sheet content"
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
    let done = &lines(&Facts::of(&c, &json!({}), "s", None))[0];
    assert_eq!(done.text, "The API lane bills the key, not the plan.");
    assert_eq!(done.note, "(not checked)");
    c.shifts[0]["grounded"] = json!(true);
    assert!(
        lines(&Facts::of(&c, &json!({}), "s", None))[0]
            .note
            .is_empty(),
        "grounded claim has no note"
    );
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
    let got = texts(&lines(&Facts::of(&c, &json!({"busy": true}), "s", None)));
    assert_eq!(got[1], "Codex runs \"usage card\".");
    assert_eq!(got[2], "Review the masthead design.");
    assert_eq!(got[3], "1 ask waits for you.");
    c.bridge.card.next_task = None;
    let got = lines(&Facts::of(&c, &json!({"busy": true}), "s", None));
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
        provider: Some(Provider::Claude),
        ..Facts::default()
    };
    assert_eq!(lines(&busy)[1].text, "Claude works on your prompt.");
}

#[test]
fn now_uses_the_sessions_provider_and_leaves_an_unidentified_session_unnamed() {
    let mut c = composition();
    c.bridge.team.push(TeamMember {
        you: true,
        provider: "claude".into(),
        ..TeamMember::default()
    });
    for (sid, s, name) in [
        ("s", json!({"transcript": true}), "Claude"),
        ("codex:s", json!({}), "Codex"),
        ("agy:s", json!({}), "agy"),
        ("s", json!({}), "The session"),
        ("other:s", json!({}), "The session"),
    ] {
        let facts = Facts::of(&c, &s, sid, None);
        assert!(
            lines(&facts)[1].text == format!("{name} waits for your prompt."),
            "work sheet content"
        );
        let facts = Facts {
            busy: true,
            ..facts
        };
        assert!(
            lines(&facts)[1].text == format!("{name} works on your prompt."),
            "work sheet content"
        );
    }
}

#[test]
fn the_sheet_keeps_claudes_figures_and_uses_only_the_right_week() {
    let d = tempfile::tempdir().unwrap();
    let paths = super::super::paths::Paths::new(d.path().into());
    let mut c = composition();
    c.csr_cost.share = Some(0.001);
    c.tally = json!({"by_csr": 1, "gross": 500, "cost": 100, "payback": 400});
    c.figure["asks"] = json!(2);
    c.codex_week = json!({"percent": 42.5, "resets_at": NOW + 3600.});
    c.figure["agy"] = json!({"groups": [
        {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.75}]},
        {"name": "Claude and GPT models", "buckets": [{"window": "weekly", "left": 0.}]}]
    });

    let claude = sheet(&c, &json!({"transcript": true}), &paths, "s");
    assert_eq!(claude.bars[0].value, Some(500.));
    assert!(
        claude.bars[3].label == "\u{2212} Claude looks",
        "work sheet content"
    );
    assert!(claude.bars[3].text == "0", "work sheet content");
    assert!(
        claude.headline == "CSR saved 400* tokens after its known costs. 2 costs are unknown.",
        "work sheet content"
    );
    assert!(
        claude.rings[3].label == "of Claude's week",
        "work sheet content"
    );

    let codex = sheet(&c, &json!({}), &paths, "codex:s");
    assert!(codex.bars.iter().all(|bar| bar.value.is_none()));
    assert!(codex.bars[..4]
        .iter()
        .all(|bar| bar.text == "not measured for Codex"));
    assert!(
        codex.headline == "CSR measured no token costs or savings for this session.",
        "work sheet content"
    );
    assert_eq!(codex.rings.len(), 2);
    assert!(codex.rings[0].label == "recalls used", "work sheet content");
    assert!(
        codex.rings[1]
            == Ring {
                number: "42.5%".into(),
                label: "Codex weekly quota used".into(),
                fill: Some(0.425),
            },
        "work sheet content"
    );
    assert!(!copy_text(&codex).contains("Claude"));

    let agy = sheet(&c, &json!({}), &paths, "agy:s");
    assert_eq!(agy.rings.len(), 3);
    assert!(
        agy.rings[1].label == "agy Gemini weekly quota used",
        "work sheet content"
    );
    assert_eq!(agy.rings[1].fill, Some(0.25));
    assert!(
        agy.rings[2].label == "agy Claude/GPT weekly quota used",
        "work sheet content"
    );

    c.figure["asks"] = json!(0);
    let unknown = sheet(&c, &json!({}), &paths, "s");
    assert!(unknown.rings.is_empty());
    assert!(unknown.bars.iter().all(|bar| bar.value.is_none()));
    assert!(unknown.bars[0].text == "not measured", "work sheet content");
    c.codex_week["resets_at"] = json!(NOW);
    assert!(sheet(&c, &json!({}), &paths, "codex:s").rings.is_empty());
    c.codex_week = Value::Null;
    assert!(sheet(&c, &json!({}), &paths, "codex:s").rings.is_empty());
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
    assert_eq!(commits(Path::new(""), 0., NOW), (None, false));
    // The first frame never waits: the sheet will ask for a redraw.
    let started = Instant::now();
    assert_eq!(commits(d.path(), NOW - 10., NOW), (None, true));
    assert!(started.elapsed() < GIT_TIMEOUT);
    // A timeout of 0 kills the run before it answers.
    assert_eq!(git_times(d.path(), Duration::ZERO), None);
}

#[test]
fn an_open_sheet_redraws_when_the_first_commit_count_arrives() {
    use super::super::render::observation::PopupAt;
    let d = tempfile::tempdir().unwrap();
    let paths = super::super::paths::Paths::new(d.path().into());
    let s = json!({"id": "codex:s", "cwd": d.path()});
    let mut c = composition();
    let open = Open {
        popup: Some(PopupAt {
            card: ObsCard::Bridge,
            index: 0,
            copied: false,
            note: None,
            scroll: 0,
        }),
        ..Open::default()
    };
    // Model the worker's state so the test does not depend on when Git is scheduled.
    git_kept().lock().unwrap().insert(
        d.path().to_path_buf(),
        GitRead {
            at: NOW,
            pending: true,
            output: None,
        },
    );
    attach(&mut c, &paths, "codex:s", &s);
    assert!(
        c.bridge_items[0]["stands"]["lines"][0]["text"] == "Checking commits.",
        "work sheet content"
    );
    let deadline = c
        .next_change_at(open)
        .expect("the open sheet schedules a redraw");
    assert!(deadline <= NOW + 1.);
    assert_eq!(commit_deadline(&c, Open::default()), None);

    // Deliver a successful first read.
    {
        let mut kept = git_kept().lock().unwrap();
        let read = kept.get_mut(d.path()).unwrap();
        read.output = Some(format!("{}\n", NOW - 1.));
        read.pending = false;
    }
    c.now = deadline;
    attach(&mut c, &paths, "codex:s", &s);
    assert!(string(&c.bridge_items[0]["stands"]["lines"][0]["text"])
        .starts_with("1 commit in this repo"));
    assert_eq!(commit_deadline(&c, open), None);
}

#[test]
fn sentence_capitalizes_and_ends_with_a_stop() {
    assert_eq!(sentence("  review   it "), "Review it.");
    assert_eq!(sentence("Done!"), "Done!");
    assert_eq!(sentence(""), "");
}

use super::*;
use crate::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    run_state::Run,
    scope,
    store::{BridgeStore, Mode, PublishRequest},
    store_lead::LeadTermRow,
};
use serde_json::json;
use std::path::PathBuf;

// 2026-12-06 17:20:00 PST (UTC-8) = 2026-12-07 01:20:00 UTC = 1796606400.0
const NOW: f64 = 1_796_606_400.0;
const ROOM: &str = "r_feedtest0001";

struct Fixture {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    db: BridgeStore,
    room: String,
}

fn setup_room() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = std::process::Command::new("git")
        .arg("init")
        .arg(&repo)
        .output()
        .unwrap();
    assert!(git.status.success(), "git init failed");
    scope::set_enabled(
        &keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let (room, _) = scope::resolve_room_in(
        &keep,
        &repo,
        Instant::now() + std::time::Duration::from_secs(5),
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    Fixture {
        _tmp: tmp,
        keep,
        repo,
        db,
        room,
    }
}

fn origin(provider: Provider, session: &str, repo: &Path) -> Origin {
    Origin {
        provider,
        session: session.into(),
        worktree: repo.to_string_lossy().into_owned(),
    }
}

fn join_session(fx: &Fixture, who: &Origin, mode: Mode, model: Option<&str>) {
    store::explicit_join(&fx.db, &fx.room, who, None, NOW - 5.).unwrap();
    fx.db
        .note_presence(&who.session, mode, false, NOW - 5.)
        .unwrap();
    if let Some(m) = model {
        lead::observe_model(&fx.db, who, Some(m)).unwrap();
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_item(
    fx: &Fixture,
    who: &Origin,
    kind: ItemKind,
    summary: &str,
    data: Value,
    caused_by: Option<String>,
    observed_at: f64,
    key: &str,
) -> String {
    fx.db
        .publish(
            PublishRequest {
                room: fx.room.clone(),
                origin: who.clone(),
                kind,
                summary: summary.into(),
                data,
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: key.into(),
                caused_by,
                observed_at,
                ttl_secs: None,
            },
            Some(&fx.keep),
        )
        .unwrap()
        .item
        .id
}

#[allow(clippy::too_many_arguments)]
fn save_run(
    fx: &Fixture,
    id: &str,
    label: &str,
    provider: Provider,
    model: &str,
    conv: &str,
    lead_orig: &Origin,
    created: f64,
    state: &str,
    detail: &str,
    ready: bool,
) {
    let dir = fx.keep.join("run-work").join(id);
    std::fs::create_dir_all(dir.join("outbox")).unwrap();
    let run_ctl = fx.keep.join("bridge-control").join(id);
    std::fs::create_dir_all(&run_ctl).unwrap();
    let (pid, start) = if state == "running" {
        let p = scope::proc_info(std::process::id()).unwrap();
        (p.pid, p.started_at_us)
    } else {
        (0, 0)
    };
    let run = Run {
        supervisor: None,
        id: id.into(),
        lane: label.into(),
        worktree: fx.repo.clone(),
        directory: dir.clone(),
        label: label.into(),
        room: fx.room.clone(),
        lead: lead_orig.clone(),
        task_key: format!("task-{label}"),
        conversation: Some(conv.into()),
        provider,
        model: model.into(),
        created,
        pid,
        start,
        argv: String::new(),
        state: state.into(),
        detail: detail.into(),
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: String::new(),
        grants: vec![],
        unguarded: false,
        guard_incident: None,
        budget: None,
        before: vec![],
        after: vec![],
        window: Some(super::super::gate_delta::RunWindow {
            started_at: created,
            ended_at: (state != "running").then_some(created + 90.),
            settled: state != "running",
            ..Default::default()
        }),
        attempt: 1,
        seat: false,
        lead_term: 1,
    };
    run_state::save(&fx.keep, &run).unwrap();
    if ready {
        std::fs::write(dir.join("outbox/ready-for-review.md"), "ready").unwrap();
    }
}

#[test]
fn feed_order_is_newest_first_and_file_changed_folds_per_session() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Agy, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    join_session(&fx, &worker, Mode::Headless, Some("gemini-4-neon-high"));
    save_run(
        &fx,
        &uuid::Uuid::new_v4().to_string(),
        "tool-approvals",
        Provider::Agy,
        "gemini-4-neon-high",
        &worker.session,
        &lead,
        NOW - 1200.,
        "running",
        "",
        false,
    );

    publish_item(
        &fx,
        &lead,
        ItemKind::Decision,
        "First decision",
        json!({}),
        None,
        NOW - 900.,
        "d1",
    );
    // 14 file_changed items from 17:02 to 17:20 PST
    for i in 0..14 {
        let at = NOW - 1080. + (i as f64) * (1080. / 13.);
        publish_item(
            &fx,
            &worker,
            ItemKind::FileChanged,
            &format!("Edited file_{i}.rs"),
            json!({"path": format!("src/file_{i}.rs")}),
            None,
            at,
            &format!("fc-{i}"),
        );
    }
    publish_item(
        &fx,
        &worker,
        ItemKind::ContextState,
        "agy context at 42%",
        json!({}),
        None,
        NOW - 60.,
        "ctx-1",
    );
    publish_item(
        &fx,
        &lead,
        ItemKind::Blocker,
        "Latest blocker",
        json!({}),
        None,
        NOW - 30.,
        "b1",
    );

    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    // file_changed and context_state never get their own row.
    assert!(feed
        .rows
        .iter()
        .all(|r| r.kind != "file_changed" && r.kind != "context_state"));
    // Newest first: Latest blocker -> First decision -> run_state started.
    let summaries: Vec<&str> = feed.rows.iter().map(|r| r.summary.as_str()).collect();
    let blocker_pos = summaries
        .iter()
        .position(|s| *s == "Latest blocker")
        .unwrap();
    let dec_pos = summaries
        .iter()
        .position(|s| *s == "First decision")
        .unwrap();
    let start_pos = summaries
        .iter()
        .position(|s| s.contains("started"))
        .unwrap();
    assert!(blocker_pos < dec_pos && dec_pos < start_pos);

    let rendered = render_text(&feed);
    assert!(
        rendered.contains("tool-approvals (agy): 14 files edited, 1 ctx update, 17:02 to 17:20")
    );
    // Header names full session IDs and live runs.
    assert!(rendered.contains("lead-sess-0001"));
    assert!(rendered.contains("work-sess-0002"));
    assert!(rendered.contains("Live runs (1): tool-approvals"));
}

#[test]
fn asks_show_answered_latency_or_owed_age_and_footer_stats() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Codex, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    join_session(&fx, &worker, Mode::Headless, Some("gpt-5.3-astra"));

    let a1 = publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Need schema decision",
        json!({}),
        None,
        NOW - 400.,
        "ask-1",
    );
    let ans1 = publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Keep schema v1",
        json!({}),
        Some(a1.clone()),
        NOW - 370.,
        "ans-1",
    );
    let a2 = publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Need port number",
        json!({}),
        None,
        NOW - 300.,
        "ask-2",
    );
    let ans2 = publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Use port 8080",
        json!({}),
        Some(a2.clone()),
        NOW - 210.,
        "ans-2",
    );
    let a3 = publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Unanswered question",
        json!({}),
        None,
        NOW - 120.,
        "ask-3",
    );

    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    let row1 = feed
        .rows
        .iter()
        .find(|r| r.summary == "Need schema decision")
        .unwrap();
    assert!(
        row1.state.as_deref() == Some("answered"),
        "room feed result"
    );
    assert!(
        row1.proof.as_deref() == Some(ans1.as_str()),
        "room feed result"
    );
    assert_eq!(row1.latency_secs, Some(30.0));

    let row2 = feed
        .rows
        .iter()
        .find(|r| r.summary == "Need port number")
        .unwrap();
    assert!(
        row2.state.as_deref() == Some("answered"),
        "room feed result"
    );
    assert!(
        row2.proof.as_deref() == Some(ans2.as_str()),
        "room feed result"
    );
    assert_eq!(row2.latency_secs, Some(90.0));

    let row3 = feed
        .rows
        .iter()
        .find(|r| r.summary == "Unanswered question")
        .unwrap();
    assert!(row3.state.as_deref() == Some("owed"), "room feed result");
    assert!(
        row3.proof.as_deref() == Some(a3.as_str()),
        "room feed result"
    );
    assert_eq!(row3.latency_secs, None);

    assert_eq!(feed.ask_stats.answered_count, 2);
    assert_eq!(feed.ask_stats.median_secs, Some(60.0));
    assert_eq!(feed.ask_stats.worst_secs, Some(90.0));
    assert_eq!(feed.ask_stats.owed_count, 1);

    let text = render_text(&feed);
    assert!(text.contains(&format!("answered {ans1} in 30s")));
    assert!(text.contains("owed 2m"));
    assert!(text.contains("Asks: 2 answered (median 1m, worst 2m) · 1 owed"));
}

#[test]
fn linked_decisions_settle_addressed_asks_only_for_the_right_session_and_term() {
    let fx = setup_room();
    let first = origin(Provider::Claude, "first-lead", &fx.repo);
    let current = origin(Provider::Codex, "new-lead", &fx.repo);
    let asker = origin(Provider::Agy, "asker", &fx.repo);
    for (term, leader, at) in [(1, &first, NOW - 100.), (2, &current, NOW - 50.)] {
        fx.db
            .log_lead_term(&LeadTermRow {
                room: fx.room.clone(),
                term,
                session: leader.session.clone(),
                provider: leader.provider,
                model: None,
                effort: None,
                mode: Mode::Interactive,
                seat_lane: None,
                how: "manual".into(),
                reason: "test".into(),
                scores: None,
                at,
                gap_secs: None,
                handoff_tokens: None,
                handoff_cache_read_tokens: None,
                runs_finished: 0,
                accept_secs: Vec::new(),
            })
            .unwrap();
    }
    let publish = |who: &Origin,
                   kind,
                   summary: &str,
                   data: Value,
                   to: Option<&Origin>,
                   caused_by: Option<&str>,
                   at| {
        fx.db
            .publish(
                PublishRequest {
                    room: fx.room.clone(),
                    origin: who.clone(),
                    kind,
                    summary: summary.into(),
                    data,
                    to: to.map(|recipient| recipient.session.clone()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: summary.into(),
                    caused_by: caused_by.map(str::to_owned),
                    observed_at: at,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap()
            .item
            .id
    };
    let role = publish(
        &asker,
        ItemKind::Ask,
        "Role question",
        json!({"to_role": "lead", "thread": "shared-thread"}),
        None,
        None,
        NOW - 60.,
    );
    let private = publish(
        &asker,
        ItemKind::Ask,
        "Private question",
        json!({"to_role": "lead"}),
        Some(&first),
        None,
        NOW - 60.,
    );
    publish(
        &first,
        ItemKind::Decision,
        "Stale role decision",
        json!({"in_reply_to": role}),
        Some(&asker),
        None,
        NOW - 45.,
    );
    publish(
        &current,
        ItemKind::Decision,
        "Unlinked role decision",
        json!({"thread": "shared-thread"}),
        Some(&asker),
        None,
        NOW - 40.,
    );
    publish(
        &current,
        ItemKind::Decision,
        "Private decision for somebody else",
        json!({}),
        Some(&first),
        Some(&role),
        NOW - 35.,
    );
    publish(
        &current,
        ItemKind::Decision,
        "Private decision from the wrong person",
        json!({}),
        Some(&asker),
        Some(&private),
        NOW - 30.,
    );
    let role_reply = publish(
        &current,
        ItemKind::Decision,
        "Valid role decision",
        json!({"in_reply_to": role}),
        Some(&asker),
        None,
        NOW - 20.,
    );
    let private_reply = publish(
        &first,
        ItemKind::Decision,
        "Valid private decision",
        json!({}),
        Some(&asker),
        Some(&private),
        NOW - 10.,
    );
    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    for (summary, reply, latency) in [
        ("Role question", role_reply, 40.),
        ("Private question", private_reply, 50.),
    ] {
        let row = feed.rows.iter().find(|row| row.summary == summary).unwrap();
        assert_eq!(row.state.as_deref(), Some("answered"));
        assert_eq!(row.proof.as_deref(), Some(reply.as_str()));
        assert_eq!(row.latency_secs, Some(latency));
    }
}

#[test]
fn an_answer_with_a_parent_only_settles_that_ask() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Codex, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, None);
    join_session(&fx, &worker, Mode::Headless, None);

    let thread = json!({"thread": "shared"});
    let ask_b = publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Ask B",
        thread.clone(),
        None,
        NOW - 300.,
        "ask-b",
    );
    let ask_a = publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Ask A",
        thread.clone(),
        None,
        NOW - 120.,
        "ask-a",
    );
    let answer = publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Answer B",
        thread,
        Some(ask_b),
        NOW - 60.,
        "answer-b",
    );

    // The three-minute window excludes B but still contains A and the answer.
    for since_mins in [None, Some(3.0)] {
        let feed = collect(
            &fx.keep,
            Some(&fx.db),
            &fx.room,
            FeedOptions {
                since_mins,
                ..FeedOptions::default()
            },
            NOW,
        )
        .unwrap();
        let a = feed.rows.iter().find(|r| r.summary == "Ask A").unwrap();
        assert!(a.state.as_deref() == Some("owed"), "room feed result");
        assert!(
            a.proof.as_deref() == Some(ask_a.as_str()),
            "room feed result"
        );
        assert!(a.answer_id.is_none(), "room feed result");
        assert_eq!(feed.ask_stats.owed_count, 1);

        let b = feed.rows.iter().find(|r| r.summary == "Ask B");
        if since_mins.is_none() {
            let b = b.unwrap();
            assert!(b.state.as_deref() == Some("answered"), "room feed result");
            assert!(
                b.proof.as_deref() == Some(answer.as_str()),
                "room feed result"
            );
            assert!(
                b.answer_id.as_deref() == Some(answer.as_str()),
                "room feed result"
            );
            assert_eq!(feed.ask_stats.answered_count, 1);
        } else {
            assert!(b.is_none());
            assert_eq!(feed.ask_stats.answered_count, 0);
        }
    }
}

#[test]
fn a_thread_only_answer_still_settles_its_ask() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Codex, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, None);
    join_session(&fx, &worker, Mode::Headless, None);

    let thread = json!({"thread": "shared"});
    publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Ask A",
        thread.clone(),
        None,
        NOW - 120.,
        "ask-a",
    );
    let answer = publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Answer on thread",
        thread,
        None,
        NOW - 60.,
        "answer-a",
    );
    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    let ask = feed.rows.iter().find(|r| r.kind == "ask").unwrap();
    assert!(ask.state.as_deref() == Some("answered"), "room feed result");
    assert!(
        ask.proof.as_deref() == Some(answer.as_str()),
        "room feed result"
    );
    assert!(
        ask.answer_id.as_deref() == Some(answer.as_str()),
        "room feed result"
    );
    assert_eq!(feed.ask_stats.answered_count, 1);
    assert_eq!(feed.ask_stats.owed_count, 0);
}

#[test]
fn an_answer_parented_to_a_visible_task_still_matches_by_thread() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Codex, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, None);
    join_session(&fx, &worker, Mode::Headless, None);

    let task = publish_item(
        &fx,
        &worker,
        ItemKind::Task,
        "Thread task",
        json!({}),
        None,
        NOW - 180.,
        "thread-task",
    );
    let thread = json!({"thread": "shared"});
    publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Thread question",
        thread.clone(),
        None,
        NOW - 120.,
        "thread-ask",
    );
    let answer = publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Thread answer",
        thread,
        Some(task),
        NOW - 60.,
        "thread-answer",
    );

    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    let ask = feed.rows.iter().find(|row| row.kind == "ask").unwrap();
    assert!(ask.state.as_deref() == Some("answered"), "room feed result");
    assert!(
        ask.proof.as_deref() == Some(answer.as_str()),
        "thread answer proof"
    );
    assert_eq!(feed.ask_stats.answered_count, 1);
    assert_eq!(feed.ask_stats.owed_count, 0);
}

#[test]
fn an_answer_matches_by_thread_when_its_parent_kind_is_folded() {
    let (fx, _, answer) = thread_with_non_ask_parent(ItemKind::FileChanged);
    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    assert_thread_answered(&feed, &answer);
}

#[test]
fn an_answer_matches_by_thread_when_its_decision_parent_leaves_the_window() {
    let (fx, parent, answer) = thread_with_non_ask_parent(ItemKind::Decision);

    for (now, since_mins, parent_visible) in [
        (NOW, None, true),
        (NOW + 61., None, false),
        (NOW, Some(3.), false),
    ] {
        let feed = collect(
            &fx.keep,
            Some(&fx.db),
            &fx.room,
            FeedOptions {
                since_mins,
                ..FeedOptions::default()
            },
            now,
        )
        .unwrap();
        let decision_present = feed
            .rows
            .iter()
            .any(|row| row.kind == "decision" && row.proof.as_deref() == Some(parent.as_str()));
        assert_eq!(decision_present, parent_visible, "decision visibility");
        assert_thread_answered(&feed, &answer);
    }
}

fn thread_with_non_ask_parent(kind: ItemKind) -> (Fixture, String, String) {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Codex, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, None);
    join_session(&fx, &worker, Mode::Headless, None);

    let parent = fx
        .db
        .publish(
            PublishRequest {
                room: fx.room.clone(),
                origin: worker.clone(),
                kind,
                summary: "Thread parent".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "thread-parent".into(),
                caused_by: None,
                observed_at: NOW - 300.,
                ttl_secs: Some(360.),
            },
            Some(&fx.keep),
        )
        .unwrap()
        .item
        .id;
    let thread = json!({"thread": "shared"});
    publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Thread question",
        thread.clone(),
        None,
        NOW - 120.,
        "thread-ask",
    );
    let answer = publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Thread answer",
        thread,
        Some(parent.clone()),
        NOW - 60.,
        "thread-answer",
    );
    (fx, parent, answer)
}

fn assert_thread_answered(feed: &RoomFeed, answer: &str) {
    let ask = feed.rows.iter().find(|row| row.kind == "ask").unwrap();
    assert!(ask.state.as_deref() == Some("answered"), "room feed result");
    assert!(ask.proof.as_deref() == Some(answer), "thread answer proof");
    assert_eq!(feed.ask_stats.answered_count, 1);
    assert_eq!(feed.ask_stats.owed_count, 0);
}

#[test]
fn thread_parent_lookup_searches_the_item_id_index() {
    let fx = setup_room();
    let plan = fx
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {PARENT_KINDS_SQL}"))?;
            let rows = stmt.query_map([r#"["b1_first_fixture", "b1_second_fixture"]"#], |row| {
                row.get::<_, String>(3)
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.starts_with("SEARCH bridge_items USING INDEX")
                && step.ends_with("(id=?)")),
        "parent lookup searches the item ID index"
    );
    assert!(
        plan.iter()
            .all(|step| !step.starts_with("SCAN bridge_items")),
        "parent lookup avoids a full item scan"
    );
}

#[test]
fn json_output_has_stable_keys_and_parses() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    publish_item(
        &fx,
        &lead,
        ItemKind::Task,
        "SL-FEED implement feed",
        json!({"task": "SL-FEED", "status": "open"}),
        None,
        NOW - 60.,
        "task-1",
    );
    let json_str = run_output(
        &fx.keep,
        &fx.repo,
        FeedOptions {
            limit: 10,
            since_mins: Some(60.0),
        },
        true,
        NOW,
    )
    .unwrap();
    let parsed: Vec<Value> = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed.len(), 1);
    let mut keys: Vec<&str> = parsed[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert!(
        keys == [
            "at",
            "kind",
            "latency_secs",
            "model",
            "proof",
            "role",
            "state",
            "summary",
            "thread",
            "vendor",
            "who",
        ],
        "room feed result"
    );
    assert!(parsed[0]["kind"] == "task", "room feed result");
    assert!(parsed[0]["state"] == "open", "room feed result");
}

#[test]
fn empty_room_without_db_prints_header_and_no_items_without_creating_db() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = std::process::Command::new("git")
        .arg("init")
        .arg(&repo)
        .output()
        .unwrap();
    assert!(git.status.success());
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let db_path = store::default_path(&keep);
    assert!(!db_path.exists());

    let text = run_output(&keep, &repo, FeedOptions::default(), false, NOW).unwrap();
    assert!(text.contains("Room feed:"));
    assert!(text.contains("Meters: Left:"));
    assert!(text.contains("Team (0): none"));
    assert!(text.contains("Live runs (0): none"));
    assert!(text.contains("\nno items\n"));
    assert!(text.contains("Asks: 0 answered (median --, worst --) · 0 owed"));
    assert!(!db_path.exists(), "feed must never create bridge.db");

    let json_text = run_output(&keep, &repo, FeedOptions::default(), true, NOW).unwrap();
    assert!(json_text.trim() == "[]", "room feed result");
    assert!(!db_path.exists(), "feed --json must never create bridge.db");
}

#[test]
fn lead_changes_and_run_states_appear_and_since_limit_filter() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    fx.db
        .log_lead_term(&LeadTermRow {
            room: fx.room.clone(),
            term: 14,
            session: lead.session.clone(),
            provider: Provider::Claude,
            model: Some("claude-opus-5-5".into()),
            effort: None,
            mode: Mode::Interactive,
            seat_lane: None,
            how: "take".into(),
            reason: "Fable took lead".into(),
            scores: None,
            at: NOW - 300.,
            gap_secs: None,
            handoff_tokens: None,
            handoff_cache_read_tokens: None,
            runs_finished: 0,
            accept_secs: vec![],
        })
        .unwrap();

    save_run(
        &fx,
        &uuid::Uuid::new_v4().to_string(),
        "parity",
        Provider::Agy,
        "gemini-4-neon-high",
        "parity-sess",
        &lead,
        NOW - 250.,
        "done",
        "all tests green",
        true,
    );
    save_run(
        &fx,
        &uuid::Uuid::new_v4().to_string(),
        "denied-run",
        Provider::Codex,
        "gpt-5.3-astra",
        "denied-sess",
        &lead,
        NOW - 200.,
        "denied",
        "permission check failed",
        false,
    );
    save_run(
        &fx,
        &uuid::Uuid::new_v4().to_string(),
        "stalled-run",
        Provider::Agy,
        "gemini-4-neon-high",
        "stalled-sess",
        &lead,
        NOW - 150.,
        "stalled-background",
        "background wait",
        false,
    );

    // Older item outside 10-minute window:
    publish_item(
        &fx,
        &lead,
        ItemKind::Decision,
        "Old decision",
        json!({}),
        None,
        NOW - 3600.,
        "old-dec",
    );

    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions {
            limit: 20,
            since_mins: Some(10.0),
        },
        NOW,
    )
    .unwrap();
    assert!(!feed.rows.iter().any(|r| r.summary == "Old decision"));
    assert!(feed
        .rows
        .iter()
        .any(|r| r.kind == "lead_change" && r.summary.contains("term 14")));
    let run_states: Vec<&str> = feed
        .rows
        .iter()
        .filter(|r| r.kind == "run_state")
        .filter_map(|r| r.state.as_deref())
        .collect();
    for expected in ["started", "ready-for-review", "done", "denied", "stalled"] {
        assert!(run_states.contains(&expected), "missing {expected}");
    }
    let _ = ROOM;
}

#[test]
fn sample_feed_output() {
    let fx = setup_room();
    let history = format!(
        "{{\"kind\":\"seven_day\",\"at\":{},\"used\":8,\"resets\":{}}}\n\
         {{\"kind\":\"codex:weekly\",\"at\":{},\"used\":69,\"resets\":{}}}\n",
        NOW - 10.,
        NOW + 86_400.,
        NOW - 10.,
        NOW + 86_400.,
    );
    std::fs::write(fx.keep.join("usage-history.jsonl"), history).unwrap();
    let agy = json!({
        "at": NOW - 10.,
        "groups": [
            {"name": "Claude and GPT models", "buckets": [{"window": "weekly", "left": 0.82, "resets": NOW + 86_400.}]},
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.88, "resets": NOW + 86_400.}]}
        ]
    });
    std::fs::write(fx.keep.join("agy-usage.json"), agy.to_string()).unwrap();

    let lead = origin(
        Provider::Claude,
        "d61bbedb-5f65-4aa8-9d7b-2fec67886aa0",
        &fx.repo,
    );
    let worker = origin(
        Provider::Agy,
        "e3524653-014a-478e-a179-f40bd5c3e287",
        &fx.repo,
    );
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    join_session(&fx, &worker, Mode::Headless, Some("gemini-4-neon-high"));
    fx.db
        .log_lead_term(&LeadTermRow {
            room: fx.room.clone(),
            term: 14,
            session: lead.session.clone(),
            provider: Provider::Claude,
            model: Some("claude-opus-5-5".into()),
            effort: None,
            mode: Mode::Interactive,
            seat_lane: None,
            how: "take".into(),
            reason: "Fable took lead for Steady Line".into(),
            scores: None,
            at: NOW - 1800.,
            gap_secs: None,
            handoff_tokens: None,
            handoff_cache_read_tokens: None,
            runs_finished: 0,
            accept_secs: vec![],
        })
        .unwrap();
    save_run(
        &fx,
        &uuid::Uuid::new_v4().to_string(),
        "room-feed",
        Provider::Agy,
        "gemini-4-neon-high",
        &worker.session,
        &lead,
        NOW - 1200.,
        "running",
        "",
        false,
    );
    let task_id = publish_item(
        &fx,
        &lead,
        ItemKind::Task,
        "Brief SL-FEED: room feed, meter polarity, stale tasks",
        json!({"task": "SL-FEED", "status": "open"}),
        None,
        NOW - 1100.,
        "sl-feed-task",
    );
    let ask_id = publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Confirm meter format for Capacity::line",
        json!({"thread": task_id}),
        None,
        NOW - 600.,
        "sl-ask-1",
    );
    publish_item(
        &fx,
        &lead,
        ItemKind::Answer,
        "Use Left: Claude plan ... format",
        json!({"thread": task_id}),
        Some(ask_id),
        NOW - 555.,
        "sl-ans-1",
    );
    for i in 0..4 {
        publish_item(
            &fx,
            &worker,
            ItemKind::FileChanged,
            &format!("Edited file_{i}.rs"),
            json!({}),
            None,
            NOW - 400. + (i as f64) * 60.,
            &format!("sample-fc-{i}"),
        );
    }
    publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Ready to review SL-FEED?",
        json!({"thread": task_id}),
        None,
        NOW - 45.,
        "sl-ask-2",
    );

    let out = run_output(
        &fx.keep,
        &fx.repo,
        FeedOptions {
            limit: 10,
            since_mins: None,
        },
        false,
        NOW,
    )
    .unwrap();
    assert!(out.contains("Room feed:"));
    assert!(out.contains(
        "Left: Claude plan 92% · agy Claude/GPT 82% · agy Gemini 88% wk · Codex 31% · API ?"
    ));
    println!("\n{out}");
}

#[test]
fn folded_block_caps_at_8_busiest_first_with_overflow_summary() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    for s in 1..=11usize {
        let w = origin(Provider::Agy, &format!("sess-{s:02}-0000"), &fx.repo);
        join_session(&fx, &w, Mode::Headless, Some("gemini-4-neon-high"));
        for f in 0..s {
            publish_item(
                &fx,
                &w,
                ItemKind::FileChanged,
                &format!("Edited f{f}.rs"),
                json!({}),
                None,
                NOW - 600. + (f as f64) * 10.,
                &format!("fc-{s}-{f}"),
            );
        }
    }
    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    let text = render_text(&feed);
    let activity = text.split("Activity (folded):\n").nth(1).unwrap();
    let lines: Vec<&str> = activity
        .lines()
        .take_while(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 9);
    assert!(lines[0].contains("11 files edited"));
    assert!(lines[7].contains("4 files edited"));
    assert!(
        lines[8] == "  3 more sessions, 6 files edited",
        "room feed result"
    );
}

#[test]
fn asks_older_than_24h_print_no_linked_answer_and_limit_zero_prints_count() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    let worker = origin(Provider::Codex, "work-sess-0002", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    join_session(&fx, &worker, Mode::Headless, Some("gpt-5.3-astra"));

    publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Old unlinked ask",
        json!({}),
        None,
        NOW - 25. * 3600.,
        "old-ask",
    );
    publish_item(
        &fx,
        &worker,
        ItemKind::Ask,
        "Fresh owed ask",
        json!({}),
        None,
        NOW - 120.,
        "fresh-ask",
    );

    let feed = collect(
        &fx.keep,
        Some(&fx.db),
        &fx.room,
        FeedOptions::default(),
        NOW,
    )
    .unwrap();
    assert_eq!(feed.ask_stats.owed_count, 1);
    let old_row = feed
        .rows
        .iter()
        .find(|r| r.summary == "Old unlinked ask")
        .unwrap();
    assert!(
        old_row.state.as_deref() == Some("no linked answer"),
        "room feed result"
    );

    let text = render_text(&feed);
    assert!(text.contains("[ask · no linked answer]"));
    assert!(text.contains("[ask · owed 2m]"));
    assert!(text.contains("· 1 owed"));

    let zero = run_output(
        &fx.keep,
        &fx.repo,
        FeedOptions {
            limit: 0,
            since_mins: None,
        },
        false,
        NOW,
    )
    .unwrap();
    assert!(zero.contains("0 of 2 rows shown"));
    assert!(!zero.contains("no items"));
}

#[test]
fn live_room_scale_benchmark() {
    let fx = setup_room();
    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    let mut workers = Vec::new();
    for i in 0..24usize {
        let w = origin(Provider::Agy, &format!("bench-w-{i:02}-0000"), &fx.repo);
        join_session(&fx, &w, Mode::Headless, Some("gemini-4-neon-high"));
        workers.push(w);
    }
    for i in 0..33usize {
        save_run(
            &fx,
            &uuid::Uuid::new_v4().to_string(),
            &format!("run-{i:02}"),
            if i % 3 == 0 {
                Provider::Codex
            } else {
                Provider::Agy
            },
            "gemini-4-neon-high",
            &workers[i % 24].session,
            &lead,
            NOW - 7200. + (i as f64) * 60.,
            if i == 32 { "running" } else { "done" },
            "ok",
            i % 2 == 0,
        );
    }
    // 8,359 items: 4,899 file_changed across 24 sessions + 3,460 signal items (incl. 92 asks).
    fx.db
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            for i in 0..8_359usize {
                let (kind, summary, data) = if i < 4_899 {
                    (
                        "file_changed",
                        format!("Edited src/f{i}.rs"),
                        json!({"path": format!("src/f{i}.rs")}),
                    )
                } else if i < 4_899 + 92 {
                    let q = (i - 4_899) as i64;
                    ("ask", format!("Question {q}"), json!({}))
                } else {
                    ("decision", format!("Decision {i}"), json!({}))
                };
                let w = &workers[i % 24];
                tx.execute(
                    "INSERT INTO bridge_items
                     (id, room, origin_session, origin_provider, kind, summary, data,
                      to_session, trust, chain, caused_by, body_kind, body_bytes,
                      observed_at, expires_at, origin_worktree)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'observed', ?8, NULL,
                             NULL, NULL, ?9, ?10, ?11)",
                    rusqlite::params![
                        format!("b1_{i:016x}"),
                        fx.room,
                        w.session,
                        w.provider.as_str(),
                        kind,
                        summary,
                        data.to_string(),
                        serde_json::to_string(&vec![&w.session]).unwrap(),
                        NOW - 7200. + (i as f64) * 0.5,
                        NOW + 86_400.,
                        fx.repo.to_string_lossy().as_ref(),
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .unwrap();

    let t0 = std::time::Instant::now();
    let out = run_output(
        &fx.keep,
        &fx.repo,
        FeedOptions {
            limit: 22,
            since_mins: None,
        },
        false,
        NOW,
    )
    .unwrap();
    let elapsed = t0.elapsed().as_secs_f64();
    let line_count = out.lines().count();
    println!("LIVE_BENCH: {elapsed:.3}s, {line_count} lines for --limit 22");
    assert!(elapsed < 1.0, "room feed exceeded the time limit");
    assert!(line_count <= 70, "room feed exceeded the line limit");
}

#[test]
fn run_rows_keep_run_label_even_when_session_has_roster_name() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join(".claude-self-reflect/csr-companion");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = std::process::Command::new("git")
        .arg("init")
        .arg(&repo)
        .output()
        .unwrap();
    assert!(git.status.success(), "git init failed");
    scope::set_enabled(
        &keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let (room, _) = scope::resolve_room_in(
        &keep,
        &repo,
        Instant::now() + std::time::Duration::from_secs(5),
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let fx = Fixture {
        _tmp: tmp,
        keep,
        repo,
        db,
        room,
    };

    let lead = origin(Provider::Claude, "lead-sess-0001", &fx.repo);
    join_session(&fx, &lead, Mode::Interactive, Some("claude-opus-5-5"));
    let worker = origin(Provider::Agy, "worker-roster-9999", &fx.repo);
    join_session(&fx, &worker, Mode::Headless, Some("gemini-4-neon-high"));
    assert!(team::write_dream_name(&fx.keep, &worker.session, "research", NOW).unwrap());

    publish_item(
        &fx,
        &worker,
        ItemKind::Decision,
        "Shipped patch",
        json!({"status": "done"}),
        None,
        NOW - 100.,
        "dec-worker",
    );
    save_run(
        &fx,
        &uuid::Uuid::new_v4().to_string(),
        "sl-feed-custom-label",
        Provider::Agy,
        "gemini-4-neon-high",
        &worker.session,
        &lead,
        NOW - 120.,
        "done",
        "ok",
        false,
    );

    let json_raw = run_output(
        &fx.keep,
        &fx.repo,
        FeedOptions {
            limit: 20,
            since_mins: None,
        },
        true,
        NOW,
    )
    .unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_str(&json_raw).unwrap();
    let run_rows: Vec<&serde_json::Value> =
        rows.iter().filter(|r| r["kind"] == "run_state").collect();
    assert!(run_rows.len() >= 2, "expected started + done run rows");
    for row in &run_rows {
        assert!(row["who"] == "sl-feed-custom-label", "room feed result");
    }
    let dec_row = rows.iter().find(|r| r["kind"] == "decision").unwrap();
    assert!(dec_row["who"] == "research", "room feed result");

    let text = run_output(
        &fx.keep,
        &fx.repo,
        FeedOptions {
            limit: 20,
            since_mins: None,
        },
        false,
        NOW,
    )
    .unwrap();
    let run_lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("run sl-feed-custom-label"))
        .collect();
    assert!(run_lines.len() >= 2);
    for line in run_lines {
        assert!(line.contains("  sl-feed-custom-label ("));
    }
}

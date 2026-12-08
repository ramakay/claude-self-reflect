use super::*;
use crate::bridge::feed::{collect, FeedOptions};

#[test]
fn a_numbered_answer_from_the_new_lead_settles_its_ask() {
    let h = Harness::new();
    let launcher = h.origin(Provider::Claude, "feed-launcher");
    let worker = h.origin(Provider::Agy, "feed-worker");
    let deputy = h.origin(Provider::Agy, "feed-deputy");
    h.join_live(&launcher, store::Mode::Interactive, h.now - 1200.);
    h.join_live(&worker, store::Mode::Headless, h.now);
    h.save_lead(&launcher, h.now - 1200., false, false);

    let key = "feed-handoff";
    let id = run_state::run_id(&h.room, &launcher, key);
    let mut run = h.register_waiting_run(&launcher, &id, &worker.session);
    run.task_key = key.into();
    run_state::save(&h.keep, &run).unwrap();
    let task = run_state::emit(&h.keep, &run, ItemKind::Task, "Run task", false).unwrap();
    run_state::emit_numbered(&h.keep, &run, ItemKind::Ask, "Which port?", true, Some(1)).unwrap();

    let chain = h.join_live(&deputy, store::Mode::Interactive, h.now);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: deputy.clone(),
        },
        &chain,
        false,
    )
    .unwrap();
    let run = run_state::read(&h.keep, &id).unwrap();
    let previous =
        CALLER_OVERRIDE.with(|caller| caller.replace(Some((h.room.clone(), deputy.clone()))));
    let answer = run_state::emit_numbered(
        &h.keep,
        &run,
        ItemKind::Answer,
        "Use port 8080.",
        false,
        Some(1),
    );
    CALLER_OVERRIDE.with(|caller| *caller.borrow_mut() = previous);
    let answer = answer.unwrap();

    let conn = rusqlite::Connection::open(store::default_path(&h.keep)).unwrap();
    let (origin, parent, data): (String, Option<String>, String) = conn
        .query_row(
            "SELECT origin_session, caused_by, data FROM bridge_items WHERE id = ?1",
            [&answer],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let data: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert!(origin == deputy.session, "new lead answered");
    assert!(parent.as_deref() == Some(task.as_str()), "task parent");
    assert!(data["bridge_run"] == id, "run link");
    assert!(data["question"] == 1, "question number");
    assert!(
        data.get("thread").is_none(),
        "numbered answer has no thread"
    );

    let feed = collect(
        &h.keep,
        Some(&h.db),
        &h.room,
        FeedOptions::default(),
        store::now_secs(),
    )
    .unwrap();
    let ask = feed.rows.iter().find(|row| row.kind == "ask").unwrap();
    assert!(
        ask.state.as_deref() == Some("answered"),
        "handoff answer state"
    );
    assert!(
        ask.proof.as_deref() == Some(answer.as_str()),
        "answer proof"
    );
    assert_eq!(feed.ask_stats.answered_count, 1);
    assert_eq!(feed.ask_stats.owed_count, 0);
}

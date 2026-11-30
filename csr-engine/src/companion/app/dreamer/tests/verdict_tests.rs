//! The dreamer's half of agents' verdicts on sent dreams (T2.3): a queued reply is judged by the
//! reader on the next look, once.

use super::*;
use crate::companion::{
    dream_verdict_queue::{self as queue, Job},
    paths::Paths,
};
use std::{fs, sync::atomic::Ordering};

const JUDGING: &str = "Classify how the main agent responded to a forwarded CSR dream";
const REPLY: &str = "Not needed: the retry queue is already finished in commit abc1234.";

fn verdict_json() -> String {
    "```json\n{\"label\":\"rejected\",\"premise_wrong\":false,\"words\":\"already finished\",\
     \"refuted_fact\":null}\n```"
        .to_string()
}

fn dream_row(id: &str, line: &str) -> String {
    format!(
        "{}\n",
        json!({"kind":"dream","id":id,"line":line,"at":1_791_547_000.,"session":SID,
            "repo":"/repo"})
    )
}

fn answers(paths: &Paths, id: &str) -> Vec<Value> {
    let log = fs::read_to_string(paths.keep.join("dreams.jsonl")).unwrap_or_default();
    log.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["kind"] == "answer" && row["id"] == id)
        .collect()
}

fn judging(r: &Rig) -> usize {
    r.forks().iter().filter(|p| p.contains(JUDGING)).count()
}

fn job(id: &str, at: f64) -> Job {
    Job {
        dream_id: id.into(),
        by: "claude".into(),
        reply: REPLY.into(),
        repo: Some("/repo".into()),
        at,
        tries: 0,
    }
}

async fn tick(r: &Rig) {
    let cx = r.cx();
    let outside: Arc<dyn outside::Outside> = r.out.clone();
    install(&cx, &outside);
    look::dream(&cx, 100., 6., None, look::Trigger::Main)
        .await
        .unwrap();
}

#[tokio::test]
async fn milestone_t2_3_dreamer_tick_judges_queued_reply_and_records_verdict() {
    let r = rig(replies(&[verdict_json(), "dream: none".into()]));
    let paths = Paths::new(r.fx.dir.path().to_path_buf());
    fs::create_dir_all(&paths.keep).unwrap();
    *r.out.folders.lock().unwrap() = Some(paths.clone());
    r.put(SID, "pace", json!({"session": SID, "claude": 2_000_000}));
    let now = r.cx().clock.now() / 1000.;
    let mut log = dream_row("dream:one:aaa", DREAM_LINE);
    log.push_str(&dream_row(
        "dream:two:bbb",
        "What if the notes also read tags?",
    ));
    fs::write(paths.keep.join("dreams.jsonl"), log).unwrap();

    // Tick one: the queued reply is judged, the verdict has verbatim words.
    assert!(queue::enqueue(&paths.keep, &job("dream:one:aaa", now - 5.), now).unwrap());
    tick(&r).await;
    assert_eq!(judging(&r), 1);
    let rows = answers(&paths, "dream:one:aaa");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["answer"], "claude_rejected");
    assert_eq!(rows[0]["by"], "claude");
    assert_eq!(rows[0]["words"], "already finished");
    assert!(REPLY.contains(rows[0]["words"].as_str().unwrap()));
    assert!(!queue::exists(&paths.keep), "the job left the queue");

    // Tick two: the same dream queued again is not judged again.
    assert!(queue::enqueue(&paths.keep, &job("dream:one:aaa", now - 4.), now).unwrap());
    tick(&r).await;
    assert_eq!(judging(&r), 1, "no second judging fork");
    assert_eq!(answers(&paths, "dream:one:aaa").len(), 1);
    assert!(!queue::exists(&paths.keep));

    // The kill switch: a job for another dream waits, and nothing is judged or written.
    r.out.no_verdicts.store(true, Ordering::SeqCst);
    assert!(queue::enqueue(&paths.keep, &job("dream:two:bbb", now - 3.), now).unwrap());
    tick(&r).await;
    assert_eq!(judging(&r), 1);
    assert!(answers(&paths, "dream:two:bbb").is_empty());
    assert!(queue::exists(&paths.keep), "the job was left alone");
}

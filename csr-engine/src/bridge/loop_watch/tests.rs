use super::*;
use std::{
    fs::File,
    io::Write,
    process::{Child, Command},
};

struct Sleeper(Child);

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn daemon_posts_one_room_blocker_without_signaling_the_enrolled_process() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path();
    scope::set_enabled(keep, true, "test", &[Provider::Agy, Provider::Codex]).unwrap();
    let mut agy = Sleeper(Command::new("/bin/sleep").arg("30").spawn().unwrap());
    let pid = agy.0.id();
    let start = scope::proc_info(pid).unwrap().started_at_us;
    let db = BridgeStore::open(&store::default_path(keep)).unwrap();
    let room = crate::bridge::item::room_id("/fixture/.git");
    for (session, provider, agent) in [
        ("raw-agy", Provider::Agy, Some((pid, start))),
        ("lead", Provider::Codex, None),
        ("room-peer", Provider::Codex, None),
    ] {
        let origin = Origin {
            provider,
            session: session.into(),
            worktree: "/fixture".into(),
        };
        store::explicit_join(&db, &room, &origin, agent, store::now_secs()).unwrap();
    }
    let path = keep.join("raw.jsonl");
    declare(keep, "raw-agy", (pid, start), Some(&path), None).unwrap();
    let event = json!({"event":"step_update","step_update":{
        "conversation_id":"raw-agy", "step_index":795, "step_type":"agent_response",
        "state":"ACTIVE", "text_delta":"one repeated date\n".repeat(25),
    }});
    let encoded = event.to_string();
    let mut file = File::create(&path).unwrap();
    write!(file, "{encoded}").unwrap();
    let mut watch = Tailers::default();
    watch.tick(keep, keep).unwrap();
    assert_eq!(blockers(&db), (0, 0));
    writeln!(file).unwrap();
    watch.tick(keep, keep).unwrap();
    assert_eq!(blockers(&db), (1, 2));
    Tailers::default().tick(keep, keep).unwrap();
    assert_eq!(blockers(&db), (1, 2));
    assert!(agy.0.try_wait().unwrap().is_none());
    let reported: String = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "select summary from bridge_items where kind='blocker'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(
        reported.contains(&format!("PID {pid}")),
        "missing process ID"
    );
    assert!(reported.contains("step 795"), "incorrect step count");
}

fn blockers(db: &BridgeStore) -> (i64, i64) {
    db.with_conn(|conn| Ok(conn.query_row(
        "select (select count(*) from bridge_items where kind='blocker'),
                (select count(*) from bridge_inbox join bridge_items on id=item_id where kind='blocker')",
        [], |r| Ok((r.get(0)?,r.get(1)?)),
    )?)).unwrap()
}

#[test]
fn brain_tail_revisits_an_active_response_and_skips_older_steps() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("agy.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "create table steps(idx integer primary key, step_type integer, step_payload blob)",
    )
    .unwrap();
    for (idx, payload) in [
        (794, agy_response("x\n".repeat(25))),
        (795, agy_response("normal".into())),
    ] {
        db.execute(
            "insert into steps values(?1, 15, ?2)",
            rusqlite::params![idx, payload],
        )
        .unwrap();
    }
    let mut tailer = Tailer::new(LoopLimits::default(), Some(795));
    tailer.tail_brain(&path).unwrap();
    assert!(tailer.pending.is_empty());
    db.execute(
        "update steps set step_payload=?1 where idx=795",
        [agy_response("x\n".repeat(25))],
    )
    .unwrap();
    tailer.tail_brain(&path).unwrap();
    tailer.tail_brain(&path).unwrap();
    assert_eq!(tailer.pending.len(), 1);
    assert_eq!(tailer.pending[0].step, Some(795));
}

fn agy_response(text: String) -> Vec<u8> {
    // Protobuf field 20 contains the response, whose string is field 1.
    assert!(text.len() < 125);
    let len = u8::try_from(text.len()).unwrap();
    let mut payload = vec![0xa2, 1, len + 2, 0x0a, len];
    payload.extend(text.into_bytes());
    payload
}

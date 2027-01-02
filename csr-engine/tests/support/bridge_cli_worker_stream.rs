use super::{script, Fixture};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    time::{Duration, Instant},
};

#[test]
fn agy_worker_keeps_the_guard_matched_and_reports_a_missed_check_to_the_lead() {
    let f = Fixture::new();
    // Deliver a completed command before the supervisor learns the conversation id.
    let event = r#"{"conversationId":"agy-worker","toolCall":{"id":"call-1","name":"run_command","args":{"CommandLine":"zsh x.sh"}}}"#;
    let executable = env!("CARGO_BIN_EXE_csr-engine");
    script(&f.root.join("agy"), &format!(
        "printf '%s' '{event}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null\nprintf '%s\\n' '{{\"conversation_id\":\"agy-worker\"}}'\nprintf '%s' '{event}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null"
    ));
    let run = f.id("neon", &f.repo);
    let s = f.wait(&run);
    let hooks: Value =
        serde_json::from_slice(&fs::read(f.run_dir(&run).join(".agents/hooks.json")).unwrap())
            .unwrap();
    let blocks = hooks.as_object().unwrap();
    assert_eq!(blocks.len(), 1);
    let events = blocks["bridge-guard"].as_object().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events["PreToolUse"][0]["matcher"], "run_command");
    assert_eq!(
        events["PostToolUse"][0]["matcher"],
        "edit_file|write_file|run_command"
    );
    for (name, entries) in events {
        let entries = entries.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0]["matcher"].as_str().is_some(), "{name}");
    }
    let reason = "unguarded: unsupported shell invocation";
    assert_eq!(s["unguarded"], true);
    assert!(f.call(&["watch", &run]).contains(reason));
    let ps: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert!(ps[0]["reason"] == reason, "worker guard result");
    assert_eq!(ps[0]["unguarded"], true);
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let blockers: i64 = db.query_row(
        "select count(*) from bridge_run_items where run=?1 and kind='blocker' and recipient='test-lead' and summary=?2",
        [&run, reason], |row|row.get(0)
    ).unwrap();
    assert_eq!(blockers, 1);
}

#[test]
fn agy_final_replay_recovers_post_bind_guard_observation_under_lock_contention() {
    let f = Fixture::new();
    let event1 = r#"{"conversationId":"agy-worker","toolCall":{"id":"call-1","name":"run_command","args":{"CommandLine":"zsh x.sh"}}}"#;
    let event2 = r#"{"conversationId":"agy-worker","toolCall":{"id":"call-2","name":"run_command","args":{"CommandLine":"gh pr create"}}}"#;
    let executable = env!("CARGO_BIN_EXE_csr-engine");
    script(
        &f.root.join("agy"),
        &format!(
            "printf '%s' '{event1}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null\nprintf '%s\\n' '{{\"conversation_id\":\"agy-worker\"}}'\ni=0\nwhile test ! -f \"$HOME/go2\"; do\n  i=$((i + 1))\n  test \"$i\" -lt 450 || exit 1\n  sleep 0.1 2>/dev/null || sleep 1\ndone\nprintf '%s' '{event2}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null\ntouch \"$HOME/hook2-done\""
        ),
    );
    let run = f.id("neon", &f.repo);
    let reason1 = "unguarded: unsupported shell invocation";
    let reason2 = "unguarded: forbidden command gh";
    let bind_deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let state: Value =
            serde_json::from_slice(&fs::read(f.run_dir(&run).join("state.json")).unwrap()).unwrap();
        if state["conversation"] == "agy-worker"
            && state["guard_incident"]["reason"] == reason1
            && state["guard_incident"]["published"] == true
        {
            break;
        }
        assert!(
            Instant::now() < bind_deadline,
            "run did not bind with first incident"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let lock_path = f.keep.join("bridge-control").join(&run).join("state.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    fs::write(f.root.join("go2"), "").unwrap();
    let hook2_done = f.root.join("hook2-done");
    let hook_deadline = Instant::now() + Duration::from_secs(45);
    while !hook2_done.exists() {
        assert!(
            Instant::now() < hook_deadline,
            "fake agy did not finish hook 2"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    fs2::FileExt::unlock(&lock).unwrap();
    drop(lock);
    let s = f.wait(&run);
    assert_eq!(s["unguarded"], true);
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let blockers: Vec<String> = db
        .prepare("select summary from bridge_run_items where run=?1 and kind='blocker' and recipient='test-lead' order by seq")
        .unwrap()
        .query_map([&run], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(
        blockers == vec![reason1.to_string(), reason2.to_string()],
        "worker guard result"
    );
}

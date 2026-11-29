use super::{script, Fixture};
use serde_json::{json, Value};
use std::{
    fs,
    time::{Duration, Instant},
};

#[test]
fn codex_observation_keeps_the_worker_running_until_exit() {
    let f = Fixture::new();
    let marker = f.root.join("finish");
    let exe = f.root.join("codex");
    script(
        &exe,
        r#"echo '{"type":"thread.started","thread_id":"codex-worker"}'
echo '{"type":"item.completed","item":{"type":"command_execution","command":"gh pr create"}}'
for i in 1 2 3 4 5 6 7 8 9 10; do test ! -f "$HOME/finish" || exit 0; sleep 1; done"#,
    );
    let id = f.id("astra", &f.repo);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let rows: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
        if rows[0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("observed: ")
        {
            assert_eq!(rows[0]["state"], "running");
            break;
        }
        assert!(Instant::now() < deadline, "{rows}");
        std::thread::sleep(Duration::from_millis(40));
    }
    fs::write(marker, "").unwrap();
    assert_eq!(f.wait(&id)["state"], "denied");
}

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
    assert_eq!(ps[0]["reason"], reason);
    assert_eq!(ps[0]["unguarded"], true);
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let blockers: i64 = db.query_row(
        "select count(*) from bridge_run_items where run=?1 and kind='blocker' and recipient='test-lead' and summary=?2",
        [&run, reason], |row|row.get(0)
    ).unwrap();
    assert_eq!(blockers, 1);
}

#[test]
fn supervisor_stops_a_loop_and_posts_one_blocker() {
    let agy = r#"{"event":"init","conversation_id":"agy-worker"}"#;
    let codex = r#"{"type":"thread.started","thread_id":"codex-worker"}"#;
    let repeated = json!({
        "event": "step_update",
        "step_update": {
            "step_type": "agent_response",
            "step_index": 795,
            "text_delta": "one repeated date\n".repeat(25),
        }
    })
    .to_string();
    for (lane, provider, init, events, expected) in [
        (
            "neon",
            "agy",
            agy,
            r#"{"event":"step_update","step_update":{"step_type":"agent_response","step_index":3,"usage":{"output_tokens":40000}}}"#,
            "40000",
        ),
        ("neon", "agy", agy, &repeated, "one repeated date"),
        (
            "neon",
            "agy",
            agy,
            r#"{"event":"error","error":{"message":"exceeded the output token limit"}}"#,
            "exceeded the output token limit",
        ),
        (
            "astra",
            "codex",
            codex,
            r#"{"type":"turn.completed","usage":{"output_tokens":40000}}"#,
            "40000",
        ),
    ] {
        let f = Fixture::new();
        script(
            &f.root.join(provider),
            &format!("printf '%s\\n' '{init}' '{events}' '{events}'\nfor i in 1 2 3 4; do /bin/sleep 1; done\ntouch \"$HOME/natural-exit\""),
        );
        let run = f.id(lane, &f.repo);
        let state = f.wait(&run);
        assert_eq!(state["state"], "looping, stopped", "{state}");
        assert!(!f.root.join("natural-exit").exists(), "{state}");
        let pane = csr_engine::companion::bridge_view::BridgeSnapshot {
            enabled: true,
            room: state["room"].as_str().map(str::to_owned),
            ..Default::default()
        }
        .with_card(
            &csr_engine::companion::paths::Paths::new(f.root.clone()),
            &f.repo,
            "agy:test-lead",
            &Value::Null,
            &Value::Null,
            csr_engine::bridge::store::now_secs(),
        );
        assert!(
            pane.card.nodes.iter().any(|node| {
                node.run.as_ref().is_some_and(|detail| detail.run_id == run)
                    && node.state == "looping, stopped"
                    && node.working_since.is_none()
            }),
            "{:?}",
            pane.card.nodes
        );
        let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
        let summaries: Vec<String> = db
            .prepare("select text from bridge_run_items join bridge_bodies on item=item_id where run=?1 and kind='blocker' and recipient='test-lead'")
            .unwrap()
            .query_map([&run], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(summaries.len(), 1, "{summaries:?}");
        assert!(summaries[0].contains(expected), "{summaries:?}");
    }
}

#[test]
fn read_watch_posts_context_state_for_env_reads_and_never_blocks_run() {
    let f = Fixture::new();
    let agy_exe = f.root.join("agy");
    let env_path = f.repo.join(".env");
    let key_path = f.repo.join("server.key");
    let env_local_path = f.repo.join(".env.local");
    script(
        &agy_exe,
        &format!(
            r#"printf '%s\n' '{{"event":"init","conversation_id":"agy-watch-1"}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{env_path}"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{env_path}"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":4,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{key_path}"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":5,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{{"name":"run_command","parameters":{{"CommandLine":"ls -la {env_path} && echo SECRET=1 > {env_local_path} && echo \"never read {env_path}\""}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":6,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{{"name":"run_command","parameters":{{"CommandLine":"python3 read_cfg.py {env_local_path}"}}}}}}}}'
sleep 0.2"#,
            env_path = env_path.display(),
            key_path = key_path.display(),
            env_local_path = env_local_path.display(),
        ),
    );
    let agy_run = f.id("neon", &f.repo);
    assert_eq!(f.wait(&agy_run)["state"], "done");

    script(
        &f.root.join("codex"),
        r#"printf '%s\n' '{"type":"thread.started","thread_id":"codex-watch-1"}'
printf '%s\n' '{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"head -n 5 /repo/.env.production"}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"head -n 5 /repo/.env.production","exit_code":0}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"stat /repo/.env && git commit -m \"note .env\"","exit_code":0}}'
sleep 0.2"#,
    );
    let codex_run = f.id("astra", &f.repo);
    assert_eq!(f.wait(&codex_run)["state"], "done");

    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let agy_items: Vec<(String, String)> = db
        .prepare("select i.summary, coalesce(b.text,'') from bridge_run_items r join bridge_items i on i.id=r.item left join bridge_bodies b on b.item_id=i.id where r.run=? and i.kind='context_state' and i.to_session='test-lead' order by r.seq")
        .unwrap()
        .query_map([&agy_run], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(agy_items.len(), 3, "{agy_items:?}");
    assert!(
        agy_items[0].1.contains(&agy_run)
            && agy_items[0].1.contains(" read ")
            && agy_items[0].1.contains(".env")
    );
    assert!(agy_items[0].1.contains("PST") || agy_items[0].1.contains("PDT"));
    assert!(
        agy_items[1].1.contains(&agy_run)
            && agy_items[1].1.contains(" read ")
            && agy_items[1].1.contains("server.key")
    );
    assert!(
        agy_items[2].1.contains(&agy_run)
            && agy_items[2].1.contains("possible shell access to")
            && agy_items[2].1.contains(".env.local")
    );

    let codex_items: Vec<(String, String)> = db
        .prepare("select i.summary, coalesce(b.text,'') from bridge_run_items r join bridge_items i on i.id=r.item left join bridge_bodies b on b.item_id=i.id where r.run=? and i.kind='context_state' and i.to_session='test-lead' order by r.seq")
        .unwrap()
        .query_map([&codex_run], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(codex_items.len(), 1, "{codex_items:?}");
    assert!(
        codex_items[0].1.contains(&codex_run)
            && codex_items[0].1.contains(" read ")
            && codex_items[0].1.contains("/repo/.env.production")
    );
    assert!(codex_items[0].1.contains("PST") || codex_items[0].1.contains("PDT"));
}

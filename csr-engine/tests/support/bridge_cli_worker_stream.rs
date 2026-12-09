use super::{script, Fixture};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    path::Path,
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
fn agy_guard_observations_survive_state_lock_contention() {
    let f = Fixture::new();
    let event = r#"{"conversationId":"agy-worker","toolCall":{"id":"call-1","name":"run_command","args":{"CommandLine":"zsh x.sh"}}}"#;
    let executable = env!("CARGO_BIN_EXE_csr-engine");
    script(
        &f.root.join("agy"),
        &format!(
            "i=0\nwhile test ! -f \"$HOME/go\"; do\n  i=$((i + 1))\n  test \"$i\" -lt 450 || exit 1\n  sleep 0.1 2>/dev/null || sleep 1\ndone\nprintf '%s' '{event}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null\nprintf '%s\\n' '{{\"conversation_id\":\"agy-worker\"}}'\nprintf '%s' '{event}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null\ntouch \"$HOME/hooks-done\""
        ),
    );
    let run = f.id("neon", &f.repo);
    let lock_path = f.keep.join("bridge-control").join(&run).join("state.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    fs::write(f.root.join("go"), "").unwrap();
    let hooks_done = f.root.join("hooks-done");
    let deadline = Instant::now() + Duration::from_secs(45);
    while !hooks_done.exists() {
        assert!(Instant::now() < deadline, "fake agy did not finish hooks");
        std::thread::sleep(Duration::from_millis(20));
    }
    fs2::FileExt::unlock(&lock).unwrap();
    drop(lock);
    let s = f.wait(&run);
    let reason = "unguarded: unsupported shell invocation";
    assert_eq!(s["unguarded"], true);
    let ps: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert_eq!(ps[0]["reason"], reason);
    assert_eq!(ps[0]["unguarded"], true);
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let blockers: i64 = db
        .query_row(
            "select count(*) from bridge_run_items where run=?1 and kind='blocker' and recipient='test-lead' and summary=?2",
            [&run, reason],
            |row| row.get(0),
        )
        .unwrap();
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

#[test]
fn supervisor_stops_a_loop_and_posts_one_blocker() {
    let agy = r#"{"event":"init","conversation_id":"agy-worker"}"#;
    let codex = r#"{"type":"thread.started","thread_id":"codex-worker"}"#;
    let repeated_codex = json!({"type":"item.completed", "item":{
        "type":"agent_message", "id":"item_0", "text":"one repeated date\n".repeat(25)
    }})
    .to_string();
    let limit_receipt = codex_output_receipt("codex-worker", "response-1", Some(40_000), 40_000);
    let repeated = json!({
        "event": "step_update",
        "step_update": {
            "step_type": "agent_response",
            "step_index": 795,
            "text_delta": "one repeated date\n".repeat(25),
        }
    })
    .to_string();
    for (lane, provider, init, events, receipt, expected) in [
        (
            "neon",
            "agy",
            agy,
            r#"{"event":"step_update","step_update":{"step_type":"agent_response","step_index":3,"usage":{"output_tokens":40000}}}"#,
            None,
            "40000",
        ),
        ("neon", "agy", agy, &repeated, None, "one repeated date"),
        (
            "neon",
            "agy",
            agy,
            r#"{"event":"error","error":{"message":"exceeded the output token limit"}}"#,
            None,
            "exceeded the output token limit",
        ),
        (
            "astra",
            "codex",
            codex,
            r#"{"type":"turn.started"}"#,
            Some(&limit_receipt),
            "step 1 · 40000 output tokens",
        ),
        (
            "astra",
            "codex",
            codex,
            &repeated_codex,
            None,
            "unknown output tokens · consecutive repeated lines",
        ),
        (
            "neon",
            "agy",
            agy,
            r#"{"event":"step_update","step_update":{"step_type":"agent_response","step_index":6,"usage":{"input_tokens":40000,"cache_read_tokens":120000}}}"#,
            None,
            "step 6 · 160000 input tokens",
        ),
    ] {
        let f = Fixture::new();
        let rollout = if let Some(receipt) = receipt {
            write_codex_rollout(&f, CODEX_ROLLOUT, "codex-worker", &[]);
            format!("printf '%s\\n' '{receipt}' '{receipt}' >> \"$CODEX_HOME/sessions/{CODEX_ROLLOUT}\"")
        } else {
            String::new()
        };
        script(
            &f.root.join(provider),
            &format!("printf '%s\\n' '{init}' '{events}' '{events}'\n{rollout}\nfor i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do /bin/sleep 1; done\ntouch \"$HOME/natural-exit\""),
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

const CODEX_ROLLOUT: &str = "rollout-2026-11-29T00-00-00-codex-worker.jsonl";

fn codex_output_receipt(thread: &str, id: &str, output: Option<u64>, total: u64) -> Value {
    let stamp = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();
    json!({"type":"token_usage_record", "timestamp":stamp, "payload":{
        "thread_id":thread, "response_id":id,
        "usage":{"output_tokens":output},
        "turn_token_usage":{"output_tokens":total},
        "thread_token_usage":{"output_tokens":total}
    }})
}

fn write_codex_rollout(f: &Fixture, file: &str, thread: &str, rows: &[Value]) {
    let sessions = f.root.join(".codex/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let meta = json!({"type":"session_meta", "payload":{"id":thread}});
    let jsonl = std::iter::once(&meta)
        .chain(rows)
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    fs::write(sessions.join(file), jsonl).unwrap();
}

#[test]
fn codex_exec_cumulative_output_does_not_stop_progress_or_leak_into_resume() {
    let f = Fixture::new();
    write_codex_rollout(&f, CODEX_ROLLOUT, "codex-worker", &[]);
    write_codex_rollout(
        &f,
        "rollout-2026-11-29T00-00-00-peer.jsonl",
        "peer",
        &[codex_output_receipt(
            "peer",
            "peer-response",
            Some(50_000),
            50_000,
        )],
    );
    let mut progress = String::new();
    for n in 1..=30 {
        let mut usage = codex_output_receipt(
            "codex-worker",
            &format!("response-{n}"),
            Some(2_500),
            n * 2_500,
        );
        usage["payload"]["usage"]["input_tokens"] = json!(98_000);
        let message = json!({"type":"item.completed","item":{
            "id":format!("item_{n}"),"type":"agent_message","text":format!("Finished check {n}")
        }});
        progress.push_str(&format!(
            "printf '%s\\n' '{usage}' >> \"$rollout\"\nprintf '%s\\n' '{message}'\n"
        ));
    }
    let duplicate = codex_output_receipt("codex-worker", "response-30", Some(40_000), 78_264);
    let missing = codex_output_receipt("codex-worker", "response-31", None, 78_264);
    let resumed_receipt = codex_output_receipt("codex-worker", "response-1", Some(33_000), 111_264);
    script(
        &f.root.join("codex"),
        &format!(
            r#"rollout="$CODEX_HOME/sessions/{CODEX_ROLLOUT}"
printf '%s\n' '{{"type":"thread.started","thread_id":"codex-worker"}}' '{{"type":"turn.started"}}'
if test -f "$HOME/natural-exit"; then
    printf '%s\n' '{resumed_receipt}' >> "$rollout"
    /bin/sleep 4
    touch "$HOME/resume-exit"
    exit 0
fi
{progress}printf '%s\n' '{duplicate}' '{missing}' >> "$rollout"
printf '%s\n' '{{"type":"turn.completed","usage":{{"input_tokens":3038000,"output_tokens":78264}}}}'
/bin/sleep 2
touch "$HOME/natural-exit""#
        ),
    );
    let run = f.id("astra", &f.repo);
    let first = f.wait(&run);
    assert_eq!(first["state"], "done", "{first}");
    assert!(f.root.join("natural-exit").is_file());
    f.call(&["resume", &run]);
    let resumed = f.wait(&run);
    assert_eq!(resumed["attempt"], 2);
    assert_eq!(resumed["state"], "looping, stopped", "{resumed}");
    assert!(
        resumed["detail"]
            .as_str()
            .unwrap()
            .contains("step 1 · 33000 output tokens"),
        "{resumed}"
    );
    assert!(!f.root.join("resume-exit").exists());
}

#[test]
fn budget1_inherits_only_the_agy_leads_model_bucket() {
    for (lead_model, worker, gemini, claude_gpt, expected) in [
        (
            Some("gemini-4-neon-high"),
            "sonnet",
            0.80,
            0.80,
            &["claude-gpt", "gemini", "quota"][..],
        ),
        (
            Some("gemini-4-neon-high"),
            "astra",
            0.80,
            0.10,
            &["gemini", "quota"][..],
        ),
        (
            Some("claude-opus-5-5-high"),
            "astra",
            0.10,
            0.80,
            &["claude-gpt", "quota"][..],
        ),
        (None, "astra", 0.80, 0.10, &["gemini", "quota"][..]),
    ] {
        let f = Fixture::new();
        if let Some(model) = lead_model {
            let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO bridge_session_models(session,model) VALUES ('test-lead',?1)",
                [model],
            )
            .unwrap();
        }
        let (head, lanes) = f.policy.split_once("[lanes.neon]").unwrap();
        let (neon, rest) = lanes.split_once("[lanes.astra]").unwrap();
        let neon = neon.replace("gates=[\"quota\"]", "gates=[\"quota\",\"gemini\"]");
        let policy = format!(
            r#"{head}[lanes.neon]{neon}[lanes.astra]{rest}
[gates.gemini]
kind="reading"
group="Gemini Models"
window="weekly"
min_left_pct=15
max_age_secs=3600
[gates.claude-gpt]
kind="reading"
group="Claude and GPT models"
window="weekly"
min_left_pct=15
max_age_secs=3600
[lanes.sonnet]
provider="agy"
binary="{}/agy"
model="claude-sonnet-5-5-medium"
gates=["quota","claude-gpt"]
builder="test"
kit="test"
max_live=3
"#,
            f.root.display()
        );
        fs::write(f.keep.join("bridge.toml"), policy).unwrap();
        let now = csr_engine::bridge::store::now_secs();
        fs::write(
            f.keep.join("agy-usage.json"),
            json!({"at":now,"groups":[
                {"name":"Gemini Models","buckets":[{"window":"weekly","left":gemini}]},
                {"name":"Claude and GPT models","buckets":[{"window":"weekly","left":claude_gpt}]}
            ]})
            .to_string(),
        )
        .unwrap();
        let run = f.id(worker, &f.repo);
        let state = f.wait(&run);
        assert_eq!(state["state"], "done", "{state}");
        let mut names: Vec<_> = state["before"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reading| reading["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(names, expected, "{state}");
    }
}

#[test]
fn budget1_cli_and_lane_default_keep_the_original_before_reading_on_resume() {
    let f = Fixture::new();
    let policy = f
        .policy
        .replace("[lanes.neon]\n", "[lanes.neon]\nbudget=5\n")
        .replace("model=\"test-model\"", "model=\"claude-sonnet-5-5-medium\"");
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();
    let start = csr_engine::bridge::store::now_secs();
    let meter = |at, left| {
        fs::write(
            f.keep.join("agy-usage.json"),
            json!({"at":at,"groups":[
                {"name":"Gemini Models","buckets":[{"window":"weekly","left":0.50}]},
                {"name":"Claude and GPT models","buckets":[
                    {"window":"weekly","left":left,"resets":start+3600.}
                ]}
            ]})
            .to_string(),
        )
        .unwrap();
    };
    meter(start - 1., 0.90);
    let default = f.id("neon", &f.repo);
    assert_eq!(f.wait(&default)["budget"]["points"], 5.);
    let out = f
        .cli()
        .args(["run", "neon", "--budget", "2", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&f.repo)
        .args(["--lead", "agy:test-lead"])
        .output()
        .unwrap();
    let json: Value = serde_json::from_str(&super::ok(out)).unwrap();
    let run = json["run"].as_str().unwrap();
    let first = f.wait(run);
    assert_eq!(first["budget"]["points"], 2.);
    assert_eq!(first["budget"]["baseline"]["before"]["left"], 90.);

    meter(start, 0.89);
    f.call(&["resume", run]);
    let resumed = f.wait(run);
    assert_eq!(resumed["attempt"], 2);
    assert_eq!(resumed["budget"]["baseline"]["before"]["left"], 90.);
    assert_eq!(resumed["budget"]["baseline"]["high_water"], 1.);
}

#[test]
fn budget1_codex_context_guard_tails_only_bound_rollout() {
    let f = Fixture::new();
    let timestamp = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();
    let receipt = |thread: &str, id: &str, input, cached| {
        json!({
            "type": "token_usage_record", "timestamp": timestamp,
            "payload": {"thread_id": thread, "response_id": id,
                "usage": {"input_tokens": input, "cached_input_tokens": cached},
                "turn_token_usage": {"input_tokens": 17000000}
            }
        })
    };
    let bound = "rollout-2026-11-29T00-00-00-codex-worker.jsonl";
    let peer = "rollout-2026-11-29T00-00-00-peer.jsonl";
    let sessions = f.root.join(".codex/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let peer_meta = json!({"type":"session_meta","payload":{"id":"peer"}});
    let peer_usage = receipt("peer", "peer-response", 900000, 800000);
    let first = receipt("codex-worker", "response-1", 98000, 92000);
    let second = receipt("codex-worker", "response-2", 150000, 101000);
    let third = receipt("codex-worker", "response-3", 160000, 120000);
    let paired = json!({"type": "event_msg", "timestamp": timestamp,
        "payload": {"type": "token_count", "info": {
            "last_token_usage": {"input_tokens": 98000, "cached_input_tokens": 92000},
            "total_token_usage": {"input_tokens": 17000000}
        }}
    });
    let meta = json!({"type":"session_meta","payload":{"id":"codex-worker"}});
    script(
        &f.root.join("codex"),
        &format!(
            r#"printf '%s\n' '{{"type":"thread.started","thread_id":"codex-worker"}}'
printf '%s\n' '{meta}' '{first}' '{paired}' '{first}' '{second}' > "$CODEX_HOME/sessions/{bound}"
printf '%s\n' '{peer_meta}' '{peer_usage}' > "$CODEX_HOME/sessions/{peer}"
printf '%s\n' '{{"type":"turn.completed","usage":{{"input_tokens":17711500,"output_tokens":2000}}}}'
/bin/sleep 2
printf '%s\n' '{third}' >> "$CODEX_HOME/sessions/{bound}"
for i in 1 2 3 4; do /bin/sleep 1; done
touch "$HOME/natural-exit""#
        ),
    );
    let run = f.id("astra", &f.repo);
    let state = f.wait(&run);
    assert_eq!(state["state"], "looping, stopped", "{state}");
    assert!(
        state["detail"]
            .as_str()
            .unwrap()
            .contains("step 3 · 160000 input tokens"),
        "{state}"
    );
    assert!(!f.root.join("natural-exit").exists());
}

#[test]
fn ops1_stop_records_the_lead_and_preserves_the_terminal_state() {
    for verified in [true, false] {
        check_stop_attribution(verified);
    }
}

fn check_stop_attribution(verified: bool) {
    let f = Fixture::new();
    if verified {
        f.call(&[
            "join",
            "--provider",
            "agy",
            "--session",
            "test-lead",
            "--pid",
            &std::process::id().to_string(),
        ]);
    }
    fs::write(f.root.join("hold"), "").unwrap();
    let id = f.id("neon", &f.repo);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let run: Value =
            serde_json::from_slice(&fs::read(f.run_dir(&id).join("state.json")).unwrap()).unwrap();
        if run["conversation"] == "agy-worker" {
            break;
        }
        assert!(Instant::now() < deadline, "worker did not bind: {run}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let line = f.call(&["stop", &id]);
    fs::remove_file(f.root.join("hold")).unwrap();
    let state = f.wait(&id);
    assert_eq!(state["state"], "stopped");
    assert_eq!(line.lines().count(), 1);
    let description = if verified {
        assert_eq!(state["stopped_by"]["session"], "test-lead");
        assert_eq!(state["stopped_by"]["provider"], "agy");
        "stopped by agy:test-lead"
    } else {
        assert!(state["stopped_by"].get("session").is_none());
        assert!(state["stopped_by"].get("provider").is_none());
        "stopped by an unattributed shell"
    };
    assert!(line.contains(description) && line.contains(&id), "{line}");
    assert!(state["stopped_by"]["at"].as_f64().unwrap() > 0.);
    let log = fs::read_to_string(f.run_dir(&id).join("log/supervisor.log")).unwrap();
    let receipt: Value = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|row| row["run"] == id && row["state"] == "stopped")
        .expect("stop receipt in supervisor log");
    assert_eq!(receipt["stopped_by"], state["stopped_by"]);
    assert!(receipt["message"].as_str().unwrap().contains(description));
    assert!(f.call(&["watch", &id]).contains(description));
    let reopened: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert_eq!(reopened[0]["state"], "stopped");
    assert_eq!(reopened[0]["stopped_by"], state["stopped_by"]);

    let paths = csr_engine::companion::paths::Paths::new(f.root.clone());
    let now = csr_engine::bridge::store::now_secs();
    let pane =
        csr_engine::companion::bridge_view::load_snapshot(&f.keep, &f.repo, "agy:test-lead", now)
            .with_card(
                &paths,
                &f.repo,
                "agy:test-lead",
                &Value::Null,
                &Value::Null,
                now,
            );
    assert!(
        pane.card.nodes.iter().any(|node| node.state == description),
        "{:?}",
        pane.card.nodes
    );
    eprintln!("E2E_OPS1: stop_survives_cli_restart=1 attributed={verified}");
}

#[test]
fn ops1_agy_bypass_watch_is_deduplicated_and_never_stops_the_worker() {
    let f = Fixture::new();
    script(
        &f.root.join("agy"),
        r#"printf '%s\n' '{"event":"init","conversation_id":"agy-bypass-watch"}'
printf '%s\n' '{"step_update":{"step_index":3,"state":"ACTIVE","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"printf ok","BypassSandbox":true}}}}'
printf '%s\n' '{"step_update":{"step_index":3,"state":"DONE"}}'
printf '%s\n' '{"step_update":{"step_index":4,"state":"DONE","tool_info":{"name":"run_command","parameters":{"CommandLine":"printf ok","BypassSandbox":true}}}}'
printf '%s\n' '{"step_update":{"step_index":5,"state":"DONE","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"printf normal","BypassSandbox":false}}}}'
printf '%s\n' '{"step_update":{"step_index":6,"state":"DONE","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"printf normal","BypassSandbox":"true"}}}}'
sleep 0.5
touch "$HOME/natural-exit""#,
    );
    let id = f.id("neon", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    assert!(f.root.join("natural-exit").is_file());
    f.call(&["resume", &id]);
    let state = f.wait(&id);
    assert_eq!(state["attempt"], 2);
    assert_eq!(state["state"], "done");
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let items: Vec<String> = db
        .prepare("select b.text from bridge_run_items r join bridge_items i on i.id=r.item join bridge_bodies b on b.item_id=i.id where r.run=? and i.kind='context_state' and i.to_session='test-lead'")
        .unwrap()
        .query_map([&id], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(
        items[0].contains(&id) && items[0].contains("step 3") && items[0].contains("printf ok")
    );
    let rows: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert_eq!(rows[0]["sandbox_bypasses"], 1, "{rows}");
    assert!(f.call(&["ps"]).contains("sandbox_bypasses=1"));
}

#[test]
#[ignore = "run separately for the release privacy gate with an isolated synthetic agent"]
fn ops1_supervisor_worker_log_excludes_private_command_canary() {
    let f = Fixture::new();
    let canary = "synthetic-ops1-private-canary-721";
    let event = json!({
        "step_update": {
            "step_index": 3,
            "state": "DONE",
            "tool_name": "run_command",
            "tool_info": {"parameters": {
                "CommandLine": format!("printf receipt <private>{canary}</private>"),
                "BypassSandbox": true
            }}
        }
    });
    script(
        &f.root.join("agy"),
        &format!(
            "printf '%s\\n' '{{\"event\":\"init\",\"conversation_id\":\"agy-privacy-fixture\"}}' '{event}'\nsleep 0.3"
        ),
    );
    let id = f.id("neon", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");

    let db_path = f.keep.join("bridge.db");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    let advisory: String = db
        .query_row(
            "SELECT b.text FROM bridge_run_items r JOIN bridge_bodies b ON b.item_id=r.item
             WHERE r.run=?1 AND r.kind='context_state' AND r.recipient='test-lead'",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(advisory.contains("printf receipt"));
    let leaks = |path: &Path| {
        const CAP: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        fs::File::open(path)
            .unwrap()
            .take(CAP + 1)
            .read_to_end(&mut bytes)
            .unwrap();
        assert!(bytes.len() as u64 <= CAP, "OPS1 fixture exceeded its limit");
        String::from_utf8_lossy(&bytes).matches(canary).count()
    };
    let wal_path = f.keep.join("bridge.db-wal");
    let wal_leaks = if wal_path.is_file() {
        leaks(&wal_path)
    } else {
        0
    };
    let db_leaks = leaks(&db_path) + wal_leaks;
    let advisory_leaks = advisory.matches(canary).count();
    let log = f.run_dir(&id).join("log/agent-1.jsonl");
    let log_leaks = leaks(&log);
    eprintln!(
        "E2E_OPS1_PRIVACY: surface=log/agent-1.jsonl log_leaks={log_leaks} db_wal_leaks={db_leaks} advisory_leaks={advisory_leaks}"
    );
    assert_eq!((log_leaks, db_leaks, advisory_leaks), (0, 0, 0));
}

#[test]
fn supervisor_scrubs_multiline_streams_without_losing_the_worker_result() {
    let f = Fixture::new();
    let private = "synthetic-multiline-937";
    let key_body = "synthetic-key-body-254";
    let chunks = [
        "visible before <pri",
        "vate>hidden start",
        private,
        "</PRIVATE> visible after",
    ];
    let mut agent = String::from(
        "printf '%s\\n' '{\"event\":\"init\",\"conversation_id\":\"agy-privacy-fixture\"}'\n",
    );
    for chunk in chunks {
        let row = json!({"type": "message", "text_delta": chunk});
        agent.push_str(&format!("printf '%s\\n' '{row}'\n"));
    }
    agent.push_str(&format!(
        "printf '%s' 'diagnostic <pri' >&2\n\
         printf '%s\\n' 'vate>' '{private}' '</private> diagnostic end' >&2\n\
         printf '%s\\n' '-----BEGIN TEST PRIVATE KEY-----' '{key_body}' '-----END TEST PRIVATE KEY-----' 'diagnostic after key' >&2\n\
         sleep 0.3\n"
    ));
    script(&f.root.join("agy"), &agent);
    let id = f.id("neon", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    let read = |path| read_privacy_fixture(&f.run_dir(&id).join(path));
    let stdout = read("log/agent-1.jsonl");
    assert!(stdout
        .lines()
        .all(|line| serde_json::from_str::<Value>(line).is_ok()));
    let stderr = read("log/agent.stderr");
    assert!(!stdout.contains(private), "private stdout text persisted");
    assert!(!stderr.contains(private), "private stderr text persisted");
    assert!(!stderr.contains(key_body), "private key body persisted");
    assert!(stdout.contains("visible before") && stdout.contains("visible after"));
    assert!(stderr.contains("diagnostic end") && stderr.contains("diagnostic after key"));
}

#[test]
fn supervisor_classifies_background_stall_from_raw_stderr() {
    let f = Fixture::new();
    script(
        &f.root.join("agy"),
        "printf '%s\\n' '{\"conversation_id\":\"agy-privacy-fixture\"}'\n\
         printf '%s\\n' '<private>' >&2\n\
         printf '%s' 'root agent idle; waiting for 1 background task(s) to finish' >&2\n\
         sleep 0.3",
    );
    let id = f.id("neon", &f.repo);
    assert!(f.wait(&id)["state"] == "stalled-background", "stall lost");
    let stderr = read_privacy_fixture(&f.run_dir(&id).join("log/agent.stderr"));
    assert!(
        !stderr.contains("root agent idle"),
        "raw diagnostic persisted"
    );
}

#[test]
fn supervisor_stops_a_loop_inside_a_private_span_without_publishing_the_line() {
    let f = Fixture::new();
    let marker = "synthetic-private-loop-845";
    let delta = |text: &str| {
        json!({
            "event": "step_update",
            "step_update": {
                "step_type": "agent_response",
                "step_index": 795,
                "text_delta": text,
            }
        })
    };
    let open = delta("<private>\n");
    let repeated = delta(&format!("{marker}\n").repeat(25));
    script(
        &f.root.join("agy"),
        &format!(
            "printf '%s\\n' '{{\"event\":\"init\",\"conversation_id\":\"agy-privacy-fixture\"}}' '{open}' '{repeated}'\nsleep 3"
        ),
    );
    let id = f.id("neon", &f.repo);
    assert!(f.wait(&id)["state"] == "looping, stopped", "loop missed");
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let body: String = db
        .query_row(
            "SELECT b.text FROM bridge_run_items r JOIN bridge_bodies b ON b.item_id=r.item
             WHERE r.run=?1 AND r.kind='blocker' AND r.recipient='test-lead'",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!body.contains(marker), "private loop preview persisted");
}

fn read_privacy_fixture(path: &Path) -> String {
    let mut text = String::new();
    fs::File::open(path)
        .unwrap()
        .take(65_537)
        .read_to_string(&mut text)
        .unwrap();
    assert!(text.len() <= 65_536, "privacy fixture exceeded its limit");
    text
}

#[test]
fn bridge_run_notes_briefs_answers_and_resume_inputs_are_scrubbed() {
    let f = Fixture::new();
    let private = "synthetic-lead-body-712";
    let fixture_token = "Synthetic_Value-015";
    let input = f.root.join("brief");
    fs::write(
        &input,
        format!("public line\n<private>\n{private}\n</private>\nAPI_TOKEN={fixture_token}\n"),
    )
    .unwrap();
    let id = f.id("neon", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    let input = input.to_str().unwrap();
    f.call(&["answer", &id, "1", input]);
    f.call(&["steer", &id, input]);
    for (command, slug) in [("ask", "question"), ("note", "ready-for-review")] {
        let output = f
            .cli()
            .env("CSR_BRIDGE_RUN", &id)
            .args([command, slug, input])
            .output()
            .unwrap();
        assert!(output.status.success(), "worker message failed");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains(private) && !stdout.contains(fixture_token),
            "worker output leaked synthetic markers"
        );
    }
    f.call(&["resume", &id, "--message", input]);
    assert_eq!(f.wait(&id)["state"], "done");
    let dir = f.run_dir(&id);
    for path in [
        dir.join("brief.md"),
        dir.join("inbox/001-answer.md"),
        dir.join("outbox/001-question.md"),
        dir.join("outbox/002-ready-for-review.md"),
        dir.join("outbox/ready-for-review.md"),
        f.root.join("agy.argv"),
    ] {
        let text = read_privacy_fixture(&path);
        assert!(text.contains("public line"));
        assert!(
            !text.contains(private) && !text.contains(fixture_token),
            "run message leaked synthetic markers"
        );
    }
    assert!(read_privacy_fixture(&dir.join("brief.md")).contains("LEAD STEER"));
    let state: Value =
        serde_json::from_str(&read_privacy_fixture(&dir.join("state.json"))).unwrap();
    assert!(state["argv"]
        .as_str()
        .is_some_and(|argv| argv.starts_with("blake3:")));
}

#[test]
fn ops1_status_prints_each_agy_bucket_and_the_read_time() {
    let f = Fixture::new();
    fs::write(
        f.keep.join("agy-usage.json"),
        r#"{"at":1795650000,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":0.75},{"window":"5h","left":0.96}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","left":0.99},{"window":"5h","left":0.88}]}]}"#,
    )
    .unwrap();
    let status = f.call(&["status"]);
    for expected in [
        "agy Gemini Models: weekly 75.0% left, 5h 96.0% left",
        "agy Claude and GPT models: weekly 99.0% left, 5h 88.0% left",
        "read 2026-11-25 15:40:00 PST",
    ] {
        assert!(status.contains(expected), "{status}");
    }
    let status: Value = serde_json::from_str(&f.call(&["status", "--json"])).unwrap();
    assert_eq!(status["agy"]["at"], 1795650000);
    assert_eq!(status["agy"]["groups"].as_array().unwrap().len(), 2);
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

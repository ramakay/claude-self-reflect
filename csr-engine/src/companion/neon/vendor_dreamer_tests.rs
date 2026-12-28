use super::*;
use crate::companion::{bridge_view::BridgeSnapshot, work_name};
use crate::daemon::dream_cadence::env_test_guard;
use clap::Parser;
use std::fs;

const NOW: f64 = 1_797_100_000.;
const AGY: &str = r#"#!/bin/sh
set -eu
[ "$1" != login ] || exit 0
printf '%s\n' "$@" > ../argv
printf '%s %s\n' "$CSR_NO_BRIDGE" "$CSR_NO_NEON" > ../child-env
cat > ../stdin
echo start >> ../calls
while [ -f ../hold ]; do sleep 0.05; done
printf '%s\n' '{"event":"result","result":{"status":"SUCCESS","duration_seconds":2.75,"conversation_id":"fixture-reader","response":"session name: Side branch notes\ndream: What if the notes followed work on side branches?\nexplain:\n**Notes could follow side branches**\nTry the notes on the branch.\nsame_page: {\"asks\":1,\"missed\":0,\"unclear\":0,\"line\":\"You asked for a test.\"}","usage":{"input_tokens":10,"cache_read_tokens":5,"output_tokens":4}}}'
"#;

struct Rig {
    _home: tempfile::TempDir,
    paths: Paths,
    cwd: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().to_owned());
        let cwd = home.path().join("project");
        fs::create_dir(&cwd).unwrap();
        fs::create_dir_all(paths.home.join(".gemini/antigravity-cli/log")).unwrap();
        fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        let rig = Self {
            _home: home,
            paths,
            cwd,
        };
        let binary = rig.paths.home.join(".local/bin/agy");
        crate::exec_script::write_executable(&binary, AGY);
        rig.write("reader", "neon");
        rig.write(
            "bridge.json",
            r#"{"on":true,"vendors":["codex","agy","claude"]}"#,
        );
        rig.quota(NOW, 0.9);
        rig
    }

    fn session(&self, sid: &str) -> Session {
        Session::new(self.paths.clone(), self.cwd.clone(), sid).unwrap()
    }

    fn look(&self, session: &Session, now: f64) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(session.look(now))
            .unwrap();
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.paths.keep.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn quota(&self, at: f64, gemini: f64) {
        let group = |name, left| {
            json!({"name":name,"buckets":[
                {"window":"weekly","left":left,"resets":at + 3600.},
                {"window":"five_hour","left":1.,"resets":at + 3600.}
            ]})
        };
        self.write(super::super::super::agy::FILE,
            &json!({"at":at,"groups":[group("Gemini Models", gemini),group("Claude and GPT models", 0.9)]}).to_string());
    }

    fn transcript(&self, sid: &str, rows: &[(&str, &str)]) {
        let (provider, id) = paths::vendor_session(sid).unwrap();
        let dir = crate::mirror::transcripts_dir(self.paths.db.parent().unwrap())
            .join(format!("agent-{}", provider.as_str()));
        fs::create_dir_all(&dir).unwrap();
        let mut text = String::new();
        for (role, content) in rows {
            text.push_str(&json!({"type":role,"message":{"content":content}}).to_string());
            text.push('\n');
        }
        fs::write(
            dir.join(format!("{id}.jsonl.zst")),
            zstd::stream::encode_all(text.as_bytes(), 1).unwrap(),
        )
        .unwrap();
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.paths.keep.join("neon/calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn wait_for_calls(&self, calls: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.calls() < calls && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.calls(), calls);
    }

    fn rows(&self) -> Vec<Value> {
        fs::read_to_string(self.paths.keep.join("dreams.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn card(&self, sid: &str, now: f64, look: &Value, own: &Value) -> String {
        let data = json!({"look":look,"session_look":own,
            "reader":super::super::pane_reader(&self.paths,&self.cwd,sid,&self.rows())});
        BridgeSnapshot::default()
            .with_card(&self.paths, &self.cwd, sid, &data, &Value::Null, now)
            .card
            .nodes
            .iter()
            .find(|n| n.role.as_deref() == Some("dreamer"))
            .expect("reader node")
            .state
            .clone()
    }

    fn start(&self, sid: &str, now: f64) -> Watch {
        #[derive(Parser)]
        struct Args {
            #[command(flatten)]
            pane: PaneArgs,
        }
        let args = Args::parse_from(["pane", "--watch", "--sid", sid]).pane;
        assert!(Watch::new(&self.paths, &self.cwd, &args, false).is_none());
        let mut watch = Watch::new(&self.paths, &self.cwd, &args, true).unwrap();
        watch.tick(now);
        watch
    }

    fn lead(&self, cwd: &Path, provider: &str, model: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        scope::folder_rooms::add(&self.paths.keep, &self.paths.home, cwd, deadline).unwrap();
        let (room, _) = scope::resolve_room_in(&self.paths.keep, cwd, deadline).unwrap();
        let origin = json!({"provider":provider,"session":format!("lead-{room}"),"worktree":cwd});
        self.write(
            &format!("bridge-leads/{}", blake3::hash(room.as_bytes()).to_hex()),
            &json!({"room":room,"lead":origin,"launchers":{},"since":NOW,"ended":false,
                "closing_note":"","handoff":"","pending":false,
                "info":{"origin":origin,"harness":provider,"role":"lead","label":"fixture","model":model}
            }).to_string(),
        );
    }
}

#[test]
fn vendor_dreaming_defaults_on_without_bridge_or_reader_selection() {
    let _env = env_test_guard();
    let r = Rig::new();
    fs::remove_file(r.paths.keep.join("reader")).unwrap();
    fs::remove_file(r.paths.keep.join("bridge.json")).unwrap();
    assert!(r.session("codex:fixture").enabled());
    assert!(r.session("agy:fixture").enabled());
}

#[test]
fn own_reader_switch_is_persistent_and_does_not_change_other_agent() {
    let _env = env_test_guard();
    let r = Rig::new();
    fs::remove_file(r.paths.keep.join("reader")).unwrap();
    super::super::native::set(&r.paths, Provider::Codex, false).unwrap();
    assert!(!r.session("codex:fixture").enabled());
    assert!(r.session("agy:fixture").enabled());
    super::super::native::set(&r.paths, Provider::Codex, true).unwrap();
    super::super::native::set(&r.paths, Provider::Agy, false).unwrap();
    assert!(r.session("codex:fixture").enabled());
    assert!(!r.session("agy:fixture").enabled());
    assert!(!Session::new(
        r.paths.clone(),
        r.paths.keep.join("neon/work"),
        "codex:reader"
    )
    .unwrap()
    .enabled());
}

#[test]
fn explicit_choice_and_scrubber_both_win_over_the_default() {
    let _env = env_test_guard();
    let r = Rig::new();
    assert!(!super::super::native::chosen(&r.paths, "codex:fixture"));
    assert!(!super::super::native::chosen(&r.paths, "agy:fixture"));
    fs::remove_file(r.paths.keep.join("reader")).unwrap();
    assert_eq!(
        super::super::native::lane("agy:fixture"),
        Some(routing::Lane::Neon)
    );
    assert_eq!(
        super::super::native::lane("codex:fixture"),
        Some(routing::Lane::CodexSol)
    );
    // These settings hold even before a meter or sign-in is considered.
    let _scrub = crate::redact::DisabledForTest::set(true);
    assert!(!r.session("agy:fixture").enabled());
    assert!(!r.session("codex:fixture").enabled());
}

#[test]
fn default_codex_uses_own_model_after_a_reply_and_never_calls_agy() {
    let _env = env_test_guard();
    let r = Rig::new();
    fs::remove_file(r.paths.keep.join("reader")).unwrap();
    fs::remove_file(r.paths.keep.join("bridge.json")).unwrap();
    let sid = "codex:fixture";
    let session = r.session(sid);
    let timestamp = chrono::DateTime::from_timestamp(NOW as i64, 0).unwrap();
    let home = r.paths.home.join(".codex");
    let dir = home
        .join("sessions")
        .join(timestamp.format("%Y/%m/%d").to_string());
    fs::create_dir_all(&dir).unwrap();
    let rollout = dir.join("rollout-fixture-meter.jsonl");
    let row = |used| json!({"type":"event_msg","timestamp":NOW,"payload":{"type":"token_count","rate_limits":{"limit_id":"codex","credits":{"has_credits":false,"unlimited":false},"secondary":{"window_minutes":10080,"used_percent":used,"resets_at":NOW+3600.}}}});
    let meta = json!({"type":"session_meta","payload":{"id":"fixture","model":"fixture-model","cwd":r.cwd}});
    let meter = |used| {
        fs::write(&rollout, format!("{meta}\n{}\n", row(used))).unwrap();
        fs::File::options()
            .write(true)
            .open(&rollout)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs_f64(NOW))
            .unwrap();
    };
    meter(4.);
    let binary = r.paths.home.join(".local/bin/codex");
    crate::exec_script::write_executable(
        &binary,
        r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > ../codex-argv
printf '%s %s %s\n' "$CSR_NO_BRIDGE" "$CSR_NO_DREAMING" "$CSR_DISABLE_RECURSIVE_HOOKS" > ../codex-env
cat > ../codex-stdin
echo start >> ../codex-calls
while [ -f ../hold ]; do sleep 0.05; done
echo '{"type":"item.completed","item":{"type":"agent_message","text":"dream: none"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":11,"cached_input_tokens":3,"output_tokens":5}}'
"#,
    );
    let asked = ("user", "synthetic user request");
    r.transcript(sid, &[asked]);
    r.look(&session, NOW);
    assert!(
        !r.paths.keep.join("neon/codex-argv").exists(),
        "unfinished turn"
    );
    r.transcript(
        sid,
        &[
            asked,
            ("assistant", "synthetic reply"),
            ("assistant", "second step"),
            ("assistant", "third step"),
            ("assistant", "fourth step"),
            ("assistant", "fifth step"),
            ("assistant", "sixth step"),
        ],
    );
    r.look(&session, NOW);
    assert!(!r.paths.keep.join("neon/codex-argv").exists(), "signed out");
    fs::write(
        home.join("auth.json"),
        r#"{"auth_mode":"chatgpt","tokens":{"access_token":"fixture-token"}}"#,
    )
    .unwrap();
    r.transcript(sid, &[asked, ("assistant", "synthetic reply")]);
    r.look(&session, NOW);
    assert!(
        !r.paths.keep.join("neon/codex-argv").exists(),
        "six model steps are due"
    );
    r.transcript(
        sid,
        &[
            asked,
            ("assistant", "synthetic reply"),
            ("assistant", "second step"),
            ("assistant", "third step"),
            ("assistant", "fourth step"),
            ("assistant", "fifth step"),
            ("assistant", "sixth step"),
        ],
    );
    meter(90.);
    r.look(&session, NOW);
    assert!(
        !r.paths.keep.join("neon/codex-argv").exists(),
        "quota floor"
    );
    meter(4.);
    r.write("neon/hold", "");
    let mut first = r.start(sid, NOW + 1.);
    let calls = r.paths.keep.join("neon/codex-calls");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !calls.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(calls.is_file(), "native reader started");
    let mut second = r.start(sid, NOW + 1.);
    second
        .runtime
        .as_ref()
        .unwrap()
        .block_on(second.task.take().unwrap())
        .unwrap();
    assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 1);
    fs::remove_file(r.paths.keep.join("neon/hold")).unwrap();
    first
        .runtime
        .as_ref()
        .unwrap()
        .block_on(first.task.take().unwrap())
        .unwrap();
    let argv = fs::read_to_string(r.paths.keep.join("neon/codex-argv")).unwrap();
    assert!(argv.contains("--model\nfixture-model\n"));
    assert!(argv.contains("--ephemeral\n"));
    assert!(argv.contains("features.hooks=false\n"));
    assert_eq!(
        fs::read_to_string(r.paths.keep.join("neon/codex-env")).unwrap(),
        "1 1 1\n"
    );
    assert_eq!(r.calls(), 0);
    assert_eq!(r.rows().last().unwrap()["reader"], "codex-sol");
    assert_eq!(r.rows().last().unwrap()["tokens"], 16.);
}

#[test]
fn vendor_watch_reads_only_its_session_and_paints_each_state() {
    let _env = env_test_guard();
    let r = Rig::new();
    for (index, sid, other) in [
        (1, "codex:shared", "agy:shared"),
        (2, "agy:shared", "codex:untouched"),
    ] {
        let now = NOW + (index as f64 - 1.) * 10.;
        r.transcript(
            sid,
            &[(
                "user",
                &format!("only {sid} <private>mock-private</private>\nAPI_TOKEN=mock-secret-value"),
            )],
        );
        assert_eq!(
            r.card(sid, now, &Value::Null, &Value::Null),
            "waiting to read"
        );
        r.write("neon/hold", "");
        let mut watch = r.start(sid, now);
        r.wait_for_calls(index);
        let row = r.rows().pop().unwrap();
        let reading_at = row["at"].as_f64().unwrap() + 1.;
        assert_eq!(row["kind"], "looking");
        assert_eq!(row["reader"], "neon");
        assert_eq!(row["session"], sid);
        assert_eq!(
            r.card(sid, reading_at, &json!({"session":other}), &row),
            "reading project"
        );
        assert_eq!(
            r.card(other, reading_at, &row, &Value::Null),
            "waiting to read"
        );
        let input = fs::read_to_string(r.paths.keep.join("neon/stdin")).unwrap();
        assert!(input.contains(&format!("only {sid}")));
        assert!(!input.contains(&format!("only {other}")));
        for private in ["mock-private", "mock-secret-value"] {
            assert!(!input.contains(private));
        }
        let mut second_pane = r.start(sid, now);
        let task = second_pane.task.take().unwrap();
        second_pane
            .runtime
            .as_ref()
            .unwrap()
            .block_on(task)
            .unwrap();
        assert_eq!(r.calls(), index);
        fs::remove_file(r.paths.keep.join("neon/hold")).unwrap();
        let task = watch.task.take().unwrap();
        watch.runtime.as_ref().unwrap().block_on(task).unwrap();
        let rows = r.rows();
        assert_eq!(rows.len(), index * 3);
        assert_eq!(rows[rows.len() - 2]["kind"], "dream");
        let look = rows.last().unwrap();
        assert_eq!(look["kind"], "look");
        assert_eq!(look["session"], sid);
        assert_eq!(look["same_page"]["asks"], 1);
        assert_eq!(look["tokens"], 19.);
        assert_eq!(look["duration_seconds"], 2.75);
        assert_eq!(r.card(sid, now + 2., &row, look), "Read 0m ago");
        assert_eq!(
            work_name::held(&r.paths.keep, sid).unwrap().name,
            "Side branch notes"
        );
    }
    assert!(work_name::held(&r.paths.keep, "shared").is_none());
    assert_eq!(
        fs::read_to_string(r.paths.keep.join("neon/child-env")).unwrap(),
        "1 1\n"
    );
}

#[test]
fn skips_quiet_and_prompt_only_growth_until_due_then_discards_repeat() {
    let _env = env_test_guard();
    let r = Rig::new();
    let sid = "agy:quiet";
    let session = r.session(sid);
    let seed = [("user", "initial question")];
    r.transcript(sid, &seed);
    r.look(&session, NOW);
    let completed = r.rows().last().unwrap()["at"].as_f64().unwrap();
    r.look(&session, completed + 100.);
    assert_eq!(r.calls(), 1);
    r.quota(completed + 250., 0.9);
    r.look(&session, completed + 250.);
    assert_eq!(r.calls(), 1);
    r.transcript(sid, &[seed[0], ("user", "one more question")]);
    r.look(&session, completed + 280.);
    assert_eq!(r.calls(), 1);
    r.quota(completed + 1000., 0.9);
    r.look(&session, completed + 1000.);
    assert_eq!(r.calls(), 2);
    let rows = r.rows();
    assert_eq!(rows.iter().filter(|row| row["kind"] == "dream").count(), 1);
    assert_eq!(rows.last().unwrap()["outcome"], "repeat");
}

#[test]
fn a_copy_of_a_lock_in_a_starting_child_does_not_skip_the_next_look() {
    let _env = env_test_guard();
    let r = Rig::new();
    let sid = "agy:copied";
    let session = r.session(sid);
    let held = session.try_lock().unwrap();
    let route = history::lock(&r.paths, "copied").unwrap();
    let copies = (held.try_clone().unwrap(), route.try_clone().unwrap());
    assert!(session.try_lock().is_err());
    assert!(history::lock(&r.paths, "copied").is_err());
    drop((held, route));
    assert!(history::lock(&r.paths, "copied").is_ok());
    r.transcript(sid, &[("user", "initial question")]);
    r.look(&session, NOW);
    assert_eq!(r.calls(), 1);
    drop(copies);
}

#[test]
fn opt_out_and_watch_cancellation_discard_an_inflight_answer() {
    let _env = env_test_guard();
    for revoke in [true, false] {
        let r = Rig::new();
        let sid = "codex:cancel";
        r.transcript(sid, &[("user", "read this controlled fixture")]);
        r.write("neon/hold", "");
        let mut watch = r.start(sid, NOW);
        r.wait_for_calls(1);
        if revoke {
            r.write("bridge.json", r#"{"on":true,"vendors":["agy"]}"#);
            let task = watch.task.take().unwrap();
            let runtime = watch.runtime.as_ref().unwrap();
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(3), task)
                    .await
                    .unwrap()
                    .unwrap();
            });
        } else {
            watch.cancel();
        }
        assert_eq!(
            r.rows().last().unwrap()["outcome"],
            "reader-denied:cancelled"
        );
        assert!(work_name::held(&r.paths.keep, sid).is_none());
        assert!(r.session(sid).try_lock().is_ok());
        assert!(super::super::Seat::selected(r.paths.clone())
            .unwrap()
            .try_reader()
            .is_ok());
    }
}

#[test]
fn quota_failover_uses_approved_reader_and_records_global_transition() {
    let _env = env_test_guard();
    let r = Rig::new();
    let sid = "codex:route";
    let session = r.session(sid);
    r.transcript(sid, &[("user", "use the subscription reader")]);
    r.quota(NOW, 0.139);
    r.look(&session, NOW);
    assert_eq!(r.calls(), 0);
    r.write("neon/failover-consent.json", r#"["agy-claude"]"#);
    let checked = history::status(&r.paths)["transitions"][0]["at"]
        .as_f64()
        .unwrap();
    r.quota(checked + 10., 0.139);
    r.look(&session, checked + 10.);
    assert_eq!(r.calls(), 1);
    assert_eq!(r.rows().last().unwrap()["reader"], "agy-claude");
    assert_eq!(
        r.card(sid, checked + 30., &Value::Null, &Value::Null),
        "Read 0m ago"
    );
    let argv = fs::read_to_string(r.paths.keep.join("neon/argv")).unwrap();
    assert!(argv.lines().any(|arg| arg == "claude-opus-5-5-high"));
    assert!(argv.contains("\"useG1Credits\":false"));
    assert!(argv.contains("\"command(*)\""));
    let status = history::status(&r.paths);
    assert_eq!(status["transitions"][0]["to"], Value::Null);
    assert_eq!(status["transitions"][1]["to"], "agy-claude");
}

#[test]
fn project_leads_change_routes_independently() {
    let _env = env_test_guard();
    let r = Rig::new();
    let other = r.paths.home.join("other");
    fs::create_dir(&other).unwrap();
    r.write("neon/failover-consent.json", r#"["agy-claude"]"#);
    r.lead(&r.cwd, "codex", "gpt-6-astra");
    r.lead(&other, "agy", "gemini-4-neon-high");
    let left = r.session("codex:project-a");
    let right = Session::new(r.paths.clone(), other.clone(), "agy:project-b").unwrap();
    for session in [&left, &right] {
        r.transcript(&session.sid, &[("user", "review the new work")]);
        r.look(session, NOW);
    }
    let reader = |session: &Session| {
        routing::effective(&r.paths, &session.repo, &session.sid)
            .unwrap()
            .0
    };
    assert_eq!(reader(&left), Some(routing::Lane::Neon));
    assert_eq!(reader(&right), Some(routing::Lane::AgyClaude));

    r.lead(&r.cwd, "agy", "gemini-4-neon-high");
    r.transcript(
        &left.sid,
        &[
            ("user", "review the new work"),
            ("assistant", "Work inspected."),
        ],
    );
    r.look(&left, NOW + 350.);
    assert_eq!(reader(&left), Some(routing::Lane::AgyClaude));
    assert_eq!(reader(&right), Some(routing::Lane::AgyClaude));
    let status = history::status(&r.paths);
    assert_ne!(
        status["transitions"][0]["room"],
        status["transitions"][1]["room"]
    );
    assert_eq!(status["transitions"][1]["reason"], "lead family changed");
    assert_eq!(r.calls(), 3);
}

#[test]
fn names_with_identical_bare_ids_stay_separate_and_native_names_win() {
    use crate::bridge::team::{self, TeamMember, Titles};
    let r = Rig::new();
    assert!(work_name::offer(&r.paths.keep, "agy:shared", "Review release data", NOW).unwrap());
    assert!(work_name::offer(&r.paths.keep, "codex:shared", "Check test coverage", NOW).unwrap());
    for (provider, expected) in [
        (Provider::Agy, "Review release data"),
        (Provider::Codex, "Check test coverage"),
    ] {
        assert_eq!(
            team::name_of(&r.paths.home, provider, "shared", Titles::default()),
            (expected.into(), "dream")
        );
    }
    let mut members = [
        TeamMember {
            provider: "agy".into(),
            session: "shared".into(),
            name: "Owner AGY title".into(),
            name_source: "title".into(),
            ..Default::default()
        },
        TeamMember {
            provider: "codex".into(),
            session: "shared".into(),
            name: "Owner Codex title".into(),
            name_source: "thread_name".into(),
            ..Default::default()
        },
    ];
    work_name::attach(&r.paths.keep, &mut members, NOW);
    assert_eq!(work_name::display_name(&members[0]).0, "Owner AGY title");
    assert_eq!(work_name::display_name(&members[1]).0, "Owner Codex title");
}

#[test]
fn a_dream_sent_by_itself_is_no_news_for_the_next_look() {
    use crate::bridge::{
        duck_verdict::SENDER,
        item::{ItemKind, Origin, Trust},
        store::{self, BridgeStore, PublishRequest},
    };
    let _env = env_test_guard();
    let r = Rig::new();
    let sid = "codex:errand";
    let session = r.session(sid);
    let db = BridgeStore::open(&store::default_path(&r.paths.keep)).unwrap();
    let origin = |session: &str| Origin {
        provider: Provider::Codex,
        session: session.into(),
        worktree: r.cwd.to_string_lossy().into_owned(),
    };
    let room = "r_123456789abc";
    store::explicit_join(&db, room, &origin("errand"), None, NOW).unwrap();
    let request = PublishRequest {
        room: room.into(),
        origin: origin(SENDER),
        kind: ItemKind::Ask,
        summary: "A dream".into(),
        data: json!({"dream_id": "d"}),
        to: Some("errand".into()),
        body: None,
        enforce_body_cap: true,
        trust: Trust::Observed,
        event_key: "d".into(),
        caused_by: None,
        observed_at: NOW,
        ttl_secs: Some(3600.),
    };
    let id = db.publish(request, None).unwrap().item.id;
    let pointer = format!("CSR bridge item {id} is pending. Pull it by ID.");
    let seed = [("user", "initial question"), ("assistant", "an answer")];
    let errand = [
        seed[0],
        seed[1],
        ("user", pointer.as_str()),
        ("assistant", "Already done."),
    ];
    r.transcript(sid, &errand);
    r.look(&session, NOW);
    assert_eq!(r.calls(), 0, "what came of a dream is nothing to dream on");
    // The person's next prompt is.
    let next = [
        errand[0],
        errand[1],
        errand[2],
        errand[3],
        ("user", "go on"),
    ];
    r.transcript(sid, &next);
    r.look(&session, NOW);
    assert_eq!(r.calls(), 1);
}

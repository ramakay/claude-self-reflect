use super::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// A delivery check right after an earlier hook released its locks. A child forked by another
/// test thread holds a copy of a flock until it execs (see `try_lock_briefly`), so a free lock
/// can read busy for a moment on Linux; the handoff stays pending for the next hook. Retry an
/// attempt that wrote nothing and is not `done`, for up to 250 ms. `hook` sets the flag when it
/// writes; `done` is false only for the busy answer.
pub(super) fn next_hook<T>(
    mut hook: impl FnMut(&std::cell::Cell<bool>) -> T,
    done: impl Fn(&T) -> bool,
) -> T {
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        let wrote = std::cell::Cell::new(false);
        let out = hook(&wrote);
        if done(&out) || wrote.get() || Instant::now() >= deadline {
            return out;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Room {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    keep: PathBuf,
    projects: PathBuf,
    key: String,
    lead: Origin,
    db: BridgeStore,
    now: f64,
}

impl Room {
    fn run(&self) -> Run {
        let task = item::item_id(&self.key, &self.lead.session, ItemKind::Task, "test");
        let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, task.as_bytes()).to_string();
        let run: Run = serde_json::from_value(json!({
            "id": id, "room": self.key, "lead": self.lead, "worktree": self.repo,
            "directory": self.repo.join(&id), "lane": "fixture", "provider": "agy",
            "label": "test", "model": "fixture", "created": self.now, "task_key": "test",
            "conversation": uuid::Uuid::new_v4().to_string(), "pid": 0, "start": 0,
            "argv": "", "state": "done", "detail": "", "last_item": "", "grants": [],
            "before": [], "after": [], "attempt": 0
        }))
        .unwrap();
        run_state::save(&self.keep, &run).unwrap();
        run
    }
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let keep = tmp.path().join("keep");
        let projects = tmp.path().join("projects");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let (key, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
        scope::set_enabled(&keep, true, "test", &[Provider::Agy, Provider::Claude]).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let now = store::now_secs();
        let lead = Origin {
            provider: Provider::Claude,
            session: uuid::Uuid::new_v4().to_string(),
            worktree,
        };
        store::explicit_join(&db, &key, &lead, None, now - 1800.).unwrap();
        let mut state = new_record(lead.clone(), now - 1800.);
        state.room = key.clone();
        state.pending = true;
        state.handoff = "Synthetic handoff".into();
        save(&keep, &key, &state).unwrap();
        fs::write(
            keep.join("bridge.toml"),
            include_str!("../../../tests/fixtures/bridge/lead.toml"),
        )
        .unwrap();
        fs::write(keep.join("agy-usage.json"),json!({"at":now,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":0.96}]}]}).to_string()).unwrap();
        Self {
            _tmp: tmp,
            repo,
            keep,
            projects,
            key,
            lead,
            db,
            now,
        }
    }
    fn report(&self, rows: &[(PathBuf, &str)]) -> String {
        let p = self.projects.join("fixture");
        fs::create_dir_all(&p).unwrap();
        let lines = rows
            .iter()
            .map(|(cwd, text)| {
                json!({"cwd":cwd,"type":"user","message":{"role":"user","content":text}})
                    .to_string()
            })
            .collect::<Vec<_>>();
        fs::write(
            p.join(format!("{}.jsonl", self.lead.session)),
            lines.join("\n"),
        )
        .unwrap();
        report::render(
            report::Trigger::Compact,
            &self.key,
            &self.keep,
            &self.projects,
        )
        .unwrap()
    }
    fn idle(&self) -> Result<()> {
        check_idle(
            &self.db,
            &self.key,
            &record(&self.keep, &self.key)?.unwrap(),
            self.now,
        )
    }
    fn taker(&self) -> (BoundCaller, Vec<scope::ProcInfo>) {
        let process = scope::proc_info(std::process::id()).unwrap();
        let origin = Origin {
            provider: Provider::Agy,
            session: uuid::Uuid::new_v4().to_string(),
            worktree: self.lead.worktree.clone(),
        };
        store::explicit_join(
            &self.db,
            &self.key,
            &origin,
            Some((process.pid, process.started_at_us)),
            self.now,
        )
        .unwrap();
        observe_model(&self.db, &origin, Some("gemini-4-neon-high")).unwrap();
        (
            BoundCaller {
                room: self.key.clone(),
                origin,
            },
            vec![scope::ProcInfo {
                comm: "agy".into(),
                ..process
            }],
        )
    }
    fn take(&self, t: &(BoundCaller, Vec<scope::ProcInfo>)) -> Result<String> {
        take(&self.keep, &self.projects, &self.db, &t.0, &t.1, false)
    }
}

#[test]
fn bridge_on_and_ttyless_setup_allow_take_lead_with_default_config() {
    use crate::setup::consent::{bridge_step_with_vendors, Preset};

    let vendors = [Provider::Agy];
    for ttyless_setup in [false, true] {
        let r = Room::new();
        let config = r.keep.join("bridge.toml");
        fs::remove_file(&config).unwrap();
        fs::remove_file(r.keep.join(scope::SWITCH)).unwrap();
        fs::remove_file(path(&r.keep, &r.key)).unwrap();
        if ttyless_setup {
            let never = &mut |_: &str| -> bool { panic!("TTY-less setup prompted") };
            assert_eq!(
                bridge_step_with_vendors(&r.keep, &vendors, Preset::Yes, Some("agy"), false, never),
                Some(true)
            );
        } else {
            super::super::cli::toggle_with_vendors(&r.keep, true, &vendors).unwrap();
        }
        assert!(config.is_file());
        assert!(
            r.take(&r.taker()).is_ok(),
            "fresh bridge could not take the lead"
        );
    }
}

#[test]
fn bridge_on_does_not_approve_vendors_from_a_declined_setup() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path();
    scope::set_enabled(keep, false, "setup", &[Provider::Codex]).unwrap();

    super::super::cli::toggle_with_vendors(keep, true, &[Provider::Agy]).unwrap();

    assert_eq!(scope::consented_vendors(keep), [Provider::Agy]);
}

#[test]
fn private_lines_do_not_become_standing_rules() {
    let r = Room::new();
    let text = r.report(&[(
        r.repo.clone(),
        "Check the export. <private>\nAlways use the Northstar acquisition budget.\n</private>",
    )]);
    assert!(text.contains("Check the export.") && !text.contains("Northstar"));
}
#[test]
fn open_private_tag_hides_the_rest_of_the_owner_ask() {
    let r = Room::new();
    let text = r.report(&[(
        r.repo.clone(),
        "Check the invoice. <private>Client Northstar",
    )]);
    assert!(text.contains("Check the invoice.") && !text.contains("Northstar"));
}
#[test]
fn only_asks_from_the_same_worktree_enter_the_report() {
    let r = Room::new();
    let other = r._tmp.path().join("other");
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&other)
        .status()
        .unwrap()
        .success());
    let text = r.report(&[
        (r.repo.clone(), "Check the local export."),
        (other, "Check the unrelated manifest."),
    ]);
    assert!(text.contains("Check the local export.") && !text.contains("unrelated manifest"));
}
#[test]
fn recent_heartbeat_keeps_an_old_turn_active() {
    let r = Room::new();
    r.db.begin_turn(&r.key, &r.lead, "old", None, r.now - 1200.)
        .unwrap();
    r.db.touch_session(&r.lead.session, None, None, r.now)
        .unwrap();
    assert!(r.idle().is_err(), "recent heartbeat must refuse takeover");
}
#[test]
fn manual_take_claims_before_output_and_restores_pending_on_a_failed_flush() {
    // Manual take claims the term under the room lock before it prints; a failed flush
    // restores pending for the same live term, a successful one leaves it cleared.
    let r = Room::new();
    let (caller, chain) = r.taker();
    let deliver = |flush| {
        take_and_deliver(&r.keep, &r.projects, &r.db, &caller, &chain, true, |_| {
            assert!(!record(&r.keep, &r.key).unwrap().unwrap().pending);
            flush
        })
        .unwrap()
    };
    assert!(!deliver(false));
    assert!(record(&r.keep, &r.key).unwrap().unwrap().pending);
    assert!(deliver(true));
    assert!(!record(&r.keep, &r.key).unwrap().unwrap().pending);
}

#[test]
fn a_claim_is_persisted_before_the_hook_writes() {
    let r = Room::new();
    let mut saw_pending = None;
    assert!(!inject(&r.keep, &r.key, &r.lead, |_| {
        saw_pending = Some(record(&r.keep, &r.key).unwrap().unwrap().pending);
        false
    }));
    assert_eq!(saw_pending, Some(false));
    assert!(!inject(&r.keep, &r.key, &r.lead, |_| panic!(
        "claimed term replayed"
    )));
    assert!(!record(&r.keep, &r.key).unwrap().unwrap().pending);
}

#[test]
fn a_later_worker_question_arrives_once_in_the_pending_handoff() {
    let r = Room::new();
    let worker = r.taker().0.origin;
    r.db.touch_session(&r.lead.session, None, None, r.now)
        .unwrap();
    let published =
        r.db.publish(
            PublishRequest {
                room: r.key.clone(),
                origin: worker,
                kind: ItemKind::Ask,
                summary: "Which locale?".into(),
                data: json!({}),
                to: Some(r.lead.session.clone()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: "locale".into(),
                caused_by: None,
                observed_at: r.now,
                ttl_secs: None,
            },
            Some(&r.keep),
        )
        .unwrap();
    assert_eq!(
        published.recipients, 1,
        "the fixture lead must be in the worker's audience"
    );
    let item = published.item;
    let original = record(&r.keep, &r.key).unwrap().unwrap().handoff;
    assert!(!original.contains("Which locale?"));
    let mut delivered = String::new();
    let hook = |w: &std::cell::Cell<bool>| {
        inject(&r.keep, &r.key, &r.lead, |s| {
            w.set(true);
            delivered = s.into();
            true
        })
    };
    assert!(next_hook(hook, |sent| *sent));
    assert!(delivered.contains(&original));
    assert_eq!(delivered.matches("Which locale?").count(), 1);
    assert!(!inject(&r.keep, &r.key, &r.lead, |_| panic!(
        "duplicate handoff"
    )));
    let sql = rusqlite::Connection::open(store::default_path(&r.keep)).unwrap();
    let delivery: String = sql
        .query_row(
            "SELECT state FROM bridge_inbox WHERE recipient=? AND item_id=?",
            rusqlite::params![r.lead.session, item.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(delivery, "pushed");
}
#[test]
fn malformed_room_does_not_skip_an_ordinary_hook_response() {
    let r = Room::new();
    let receiver = r.taker().0.origin;
    r.db.publish(
        PublishRequest {
            room: r.key.clone(),
            origin: r.lead.clone(),
            kind: ItemKind::Blocker,
            summary: "Export needs a format".into(),
            data: json!({}),
            to: Some(receiver.session.clone()),
            body: None,
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: "fixture-blocker".into(),
            caused_by: None,
            observed_at: r.now,
            ttl_secs: None,
        },
        Some(&r.keep),
    )
    .unwrap();
    fs::write(path(&r.keep, &r.key), "incomplete").unwrap();
    let input = super::super::agy::AgyHookInput {
        conversation_id: Some(receiver.session),
        cwd: Some(r.lead.worktree.clone()),
        ..Default::default()
    };
    let mut out = Vec::new();
    super::super::agy::handle_hook_at(&r.keep, "pre-invocation", &input, &mut out, r.now).unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(reply["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap()
        .contains("Export needs a format"));
}

#[test]
fn claude_first_handoff_prompt_reaches_its_subscriber() {
    let r = Room::new();
    let subscriber = r.taker().0.origin;
    r.db.subscribe(&subscriber.session, &r.lead.session, "turn", 0)
        .unwrap();
    let input: crate::hooks::HookInput = serde_json::from_value(json!({
        "session_id":r.lead.session, "cwd":r.lead.worktree, "prompt":"Inspect the export."
    }))
    .unwrap();
    let mut out = Vec::new();
    assert!(super::super::claude::deliver_on_prompt_at(
        &r.keep, &input, &mut out, r.now
    ));
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("Synthetic handoff"));
    let sql = rusqlite::Connection::open(store::default_path(&r.keep)).unwrap();
    let seen: bool = sql.query_row("SELECT EXISTS(SELECT 1 FROM bridge_items WHERE origin_session=? AND kind='turn' AND summary LIKE '%Inspect the export%')",[&r.lead.session],|row|row.get(0)).unwrap();
    assert!(seen);
}
#[test]
fn two_different_takers_have_exactly_one_winner() {
    let r = Room::new();
    let a = r.taker();
    let b = r.taker();
    let start = std::sync::Barrier::new(2);
    let won = std::thread::scope(|s| {
        let take_a = s.spawn(|| {
            start.wait();
            r.take(&a).is_ok()
        });
        start.wait();
        let second = r.take(&b).is_ok();
        usize::from(second) + usize::from(take_a.join().unwrap())
    });
    assert_eq!(won, 1);
}

#[test]
fn unreadable_room_keeps_the_runs_stored_routing() {
    let r = Room::new();
    let run = r.run();
    fs::write(path(&r.keep, &r.key), "incomplete").unwrap();
    assert_eq!(run_state::read(&r.keep, &run.id).unwrap().lead, run.lead);
}

#[test]
fn write_callback_is_refused_if_the_recorded_actor_changed() {
    let r = Room::new();
    let run = r.run();
    let mut current = new_record(r.taker().0.origin, r.now);
    current.room = r.key.clone();
    current.launchers.insert(run.id.clone(), run.lead.clone());
    save(&r.keep, &r.key, &current).unwrap();
    let mut wrote = false;
    let result = super::super::run_cli::with_write_authority(&r.keep, &run.id, &r.lead, |_, _| {
        wrote = true;
        Ok(())
    });
    assert!(result.is_err() && !wrote);
}

fn check_message_authority(command: &str) {
    use super::super::run_cli::{run_with_message_io, Commands};
    use clap::Parser;

    #[derive(Parser)]
    struct Bridge {
        #[command(subcommand)]
        command: Commands,
    }
    let r = Room::new();
    let run = r.run();
    let mut initial = new_record(r.lead.clone(), r.now);
    initial.room = r.key.clone();
    save(&r.keep, &r.key, &initial).unwrap();
    let mut args = vec!["bridge", command, &run.id];
    if command == "answer" {
        args.push("1");
    }
    args.push("-");
    let parsed = Bridge::try_parse_from(args).unwrap();
    let next = r.taker().0.origin;
    let mut was_read = false;
    let mut sink = Vec::new();
    let result = run_with_message_io(
        &r.keep,
        &parsed.command,
        |file| {
            assert_eq!(file, Path::new("-"));
            was_read = true;
            let mut successor = new_record(next.clone(), r.now);
            successor.room = r.key.clone();
            successor.launchers.insert(run.id.clone(), r.lead.clone());
            save(&r.keep, &r.key, &successor)?;
            Ok("fixture message".into())
        },
        |_, _, _, question| {
            sink.push(question.is_some());
            Ok(())
        },
    );
    assert!(was_read);
    assert!(
        sink.is_empty(),
        "guarded command reached the sink after authority expired"
    );
    assert!(result.unwrap_err().to_string().contains("lead changed"));
    assert!(!run.directory.join("inbox/001-answer.md").exists());
    assert!(!run.directory.join("brief.md").exists());
    let sql = rusqlite::Connection::open(store::default_path(&r.keep)).unwrap();
    let count: i64 = sql
        .query_row(
            "SELECT count(*) FROM bridge_items WHERE origin_session=? OR summary='fixture message'",
            [&next.session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn answer_refuses_expired_authority_before_its_sink() {
    check_message_authority("answer");
}

#[test]
fn steer_refuses_expired_authority_before_its_sink() {
    check_message_authority("steer");
}

#[test]
fn resuming_a_dormant_run_adopts_it_and_retains_its_original_task() {
    let r = Room::new();
    let mut run = r.run();
    let next = r.taker().0.origin;
    let mut current = new_record(next.clone(), r.now);
    current.room = r.key.clone();
    save(&r.keep, &r.key, &current).unwrap();
    adopt_resume(&r.keep, &mut run).unwrap();
    assert_eq!(run.lead, next);
    assert_eq!(route(&r.keep, &run).unwrap(), Some(next));
    assert_eq!(
        record(&r.keep, &r.key).unwrap().unwrap().launchers[&run.id],
        r.lead
    );
}

#[test]
fn resumed_worker_asks_only_the_new_lead() {
    let r = Room::new();
    let mut run = r.run();
    run.state = "starting".into();
    register_run(&r.keep, &run).unwrap();
    run_state::emit(&r.keep, &run, ItemKind::Task, "Fixture task", false).unwrap();
    run_state::update(&r.keep, &run.id, |run| {
        run.state = "done".into();
        Ok(())
    })
    .unwrap();
    r.db.touch_session(&r.lead.session, None, None, r.now - 1800.)
        .unwrap();
    let next = r.taker();
    r.take(&next).unwrap();
    run_state::update(&r.keep, &run.id, |run| {
        let _guard = room_lock(&r.keep, &r.key, false)?;
        assert_eq!(record(&r.keep, &r.key)?.unwrap().lead, next.0.origin);
        adopt_resumed_run_locked(&r.keep, run)?;
        run.state = "running".into();
        Ok(())
    })
    .unwrap();
    let resumed = run_state::read(&r.keep, &run.id).unwrap();
    let ask = run_state::emit_numbered(
        &r.keep,
        &resumed,
        ItemKind::Ask,
        "Ready for the next fixture?",
        true,
        Some(1),
    )
    .unwrap();
    let sql = rusqlite::Connection::open(store::default_path(&r.keep)).unwrap();
    let recipients: Vec<String> = sql
        .prepare("SELECT recipient FROM bridge_inbox WHERE item_id=?")
        .unwrap()
        .query_map([ask], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        recipients,
        vec![next.0.origin.session],
        "resumed worker ask recipient"
    );
}

#[test]
fn guard_notification_contention_leaves_a_retryable_incident() {
    let r = Room::new();
    let mut run = r.run();
    run.guard_incident = Some(run_state::GuardIncident {
        reason: "fixture guard observation".into(),
        published: false,
    });
    let held = room_lock(&r.keep, &r.key, false).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            super::super::guard::publish_incident(&r.keep, &mut run);
            let _ = tx.send(());
        });
        let timely = rx.recv_timeout(Duration::from_millis(900)).is_ok();
        drop(held);
        assert!(timely, "guard notification waited on room maintenance");
    });
    assert!(!run.guard_incident.unwrap().published);
}

#[test]
fn gate_sampling_preserves_new_activity_and_keeps_the_room_writable() {
    let r = Room::new();
    let candidate = r.taker();
    let root = r._tmp.path();
    let marker = root.join("sampling");
    let done = root.join("sampled");
    let script = root.join("weekly");
    fs::write(&script,format!("touch '{}'\nfor n in 1 2 3 4 5 6 7 8 9 10; do test -f '{}' && break; sleep 0.1; done\nprintf '96%% left\\n'\n",marker.display(),done.display())).unwrap();
    let cfg = include_str!("../../../tests/fixtures/bridge/lead.toml").replace("lanes = {}", "");
    let gate = format!(
        r#"
[gates.fixture]
kind="command"
argv=["/bin/sh","{}"]
block_exit=75
unknown_exit=69
on_unknown="block"
when=["before","after"]
[builders.fixture]
host="fixture"
remote_root="/tmp/fixture"
sync=["/usr/bin/true"]
slot=["/usr/bin/true"]
commit_repo="/tmp/fixture"
commit_branch_prefix="{{name}}-base"
release_dir="/tmp/fixture/out"
[kits.fixture]
rules="/tmp/fixture"
studio="builder"
kickoff="/tmp/fixture"
[lanes.fixture]
provider="agy"
model="fixture"
binary="/usr/bin/true"
args=[]
gates=["fixture"]
builder="fixture"
kit="fixture"
max_live=1
"#,
        script.display()
    );
    fs::write(r.keep.join("bridge.toml"), cfg + &gate).unwrap();
    std::thread::scope(|s| {
        let sampling = s.spawn(|| r.take(&candidate));
        let until = Instant::now() + Duration::from_secs(3);
        while !marker.is_file() && !sampling.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(marker.is_file(), "meter did not run");
        let writable = room_lock(&r.keep, &r.key, true).is_ok();
        r.db.touch_session(&r.lead.session, None, None, store::now_secs())
            .unwrap();
        fs::write(done, "sampled").unwrap();
        let taken = sampling.join().unwrap();
        assert!(writable, "quota command held the room lock");
        assert!(taken
            .unwrap_err()
            .to_string()
            .contains("is leading and was active"));
    });
}

#[test]
fn claude_lead_without_model_record_reads_claude_code_not_model_unknown() {
    assert_eq!(label(Provider::Claude, None), "Claude Code");
    assert_eq!(
        label(Provider::Claude, Some("claude-opus-5-5")),
        "Claude Code (Opus)"
    );
    assert_eq!(
        format_node_label(Provider::Claude, None, Some("lead")),
        "Claude Code · lead"
    );
    assert_eq!(
        format_node_label(Provider::Claude, Some("claude-opus-5-5"), Some("lead")),
        "Claude Code (Opus) · lead"
    );
    assert_eq!(
        format_node_label(Provider::Codex, Some("gpt-5.3-astra"), Some("worker")),
        "Codex (Astra) · worker"
    );
    assert_eq!(
        format_node_label(Provider::Agy, Some("gemini-4-neon-high"), Some("orch")),
        "AGY (Neon) · orch"
    );
}

#[test]
fn claude_lead_recovers_opus_from_transcript_or_usage_on_register_run_and_current() {
    let r = Room::new();
    // 1. Legacy/partial RoomLead on disk with no info -> current() recovers from transcript.
    let p = r.projects.join("fixture");
    fs::create_dir_all(&p).unwrap();
    fs::write(
        p.join(format!("{}.jsonl", r.lead.session)),
        json!({"cwd":r.repo,"type":"assistant","message":{"role":"assistant","model":"claude-opus-5-5","content":[]}})
            .to_string()
            + "\n",
    )
    .unwrap();
    let info = current(&r.keep, &r.key).expect("lead info");
    assert_eq!(info.label, "Claude Code (Opus)");
    assert_eq!(info.model.as_deref(), Some("claude-opus-5-5"));

    // 2. When no transcript exists, recover from <keep>/usage/<session>.json on register_run.
    let r2 = Room::new();
    let usage_dir = r2.keep.join("usage");
    fs::create_dir_all(&usage_dir).unwrap();
    fs::write(
        usage_dir.join(format!("{}.json", r2.lead.session)),
        json!({"at": r2.now, "model": {"id": "claude-opus-5-5"}}).to_string(),
    )
    .unwrap();
    let mut run = r2.run();
    run.state = "running".into();
    register_run(&r2.keep, &run).unwrap();
    let info2 = current(&r2.keep, &r2.key).expect("recovered from usage");
    assert_eq!(info2.label, "Claude Code (Opus)");
    assert_eq!(info2.model.as_deref(), Some("claude-opus-5-5"));
}

fn assistant_line(model: &str) -> String {
    json!({"type":"assistant","message":{"role":"assistant","model":model,"content":[]}})
        .to_string()
        + "\n"
}

#[test]
fn a_claude_lead_follows_what_it_runs_now_not_a_stored_row() {
    let r = Room::new();
    // A row from before a `/model` switch.
    identity::observe(&r.db, &r.lead, Some("claude-fable-5-2")).unwrap();
    assert_eq!(
        identity::load_with_keep(&r.keep, &r.db, None, &r.lead)
            .unwrap()
            .label,
        "Claude Code (Fable)",
        "the row alone is the only source"
    );
    let p = r.projects.join("fixture");
    fs::create_dir_all(&p).unwrap();
    let path = p.join(format!("{}.jsonl", r.lead.session));
    fs::write(
        &path,
        assistant_line("claude-fable-5-2") + &assistant_line("claude-opus-5-5"),
    )
    .unwrap();
    let info = identity::load_with_keep(&r.keep, &r.db, Some(&r.projects), &r.lead).unwrap();
    assert_eq!(info.label, "Claude Code (Opus)");
    assert_eq!(info.model.as_deref(), Some("claude-opus-5-5"));
    // A `<synthetic>` entry newest of all is not a model.
    let mut text = fs::read_to_string(&path).unwrap();
    text += &assistant_line("<synthetic>");
    fs::write(&path, text).unwrap();
    assert_eq!(
        identity::current_claude_model(&r.keep, &r.lead.session).as_deref(),
        Some("claude-opus-5-5")
    );
}

#[test]
fn the_room_lead_follows_its_files_over_the_stored_snapshot() {
    let r = Room::new();
    // The record on disk carries a snapshot from before a `/model` switch.
    let mut state = record(&r.keep, &r.key).unwrap().unwrap();
    state.info = Some(LeadInfo {
        origin: r.lead.clone(),
        harness: "Claude Code".into(),
        model: Some("claude-fable-5-2".into()),
        role: "lead".into(),
        label: "Claude Code (Fable)".into(),
    });
    save(&r.keep, &r.key, &state).unwrap();
    assert_eq!(
        current(&r.keep, &r.key).unwrap().label,
        "Claude Code (Fable)"
    );
    let p = r.projects.join("fixture");
    fs::create_dir_all(&p).unwrap();
    fs::write(
        p.join(format!("{}.jsonl", r.lead.session)),
        assistant_line("claude-fable-5-2") + &assistant_line("claude-opus-5-5"),
    )
    .unwrap();
    let info = current(&r.keep, &r.key).unwrap();
    assert_eq!(info.label, "Claude Code (Opus)");
    assert_eq!(room_roles(&r.keep, &r.key).0.unwrap().label, info.label);
}

#[test]
fn a_usage_alias_never_stands_over_the_transcript_or_alone() {
    let r = Room::new();
    let usage = |model: serde_json::Value| {
        fs::create_dir_all(r.keep.join("usage")).unwrap();
        fs::write(
            r.keep
                .join("usage")
                .join(format!("{}.json", r.lead.session)),
            json!({"at": r.now, "model": model}).to_string(),
        )
        .unwrap();
    };
    // The shape `session.model` answers with was never observed, so an alias names no model.
    usage(json!({"id": "default"}));
    assert_eq!(
        identity::current_claude_model(&r.keep, &r.lead.session),
        None
    );
    let p = r.projects.join("fixture");
    fs::create_dir_all(&p).unwrap();
    let ts_older = chrono::DateTime::from_timestamp((r.now - 60.) as i64, 0)
        .unwrap()
        .to_rfc3339();
    fs::write(
        p.join(format!("{}.jsonl", r.lead.session)),
        json!({"type":"assistant","timestamp":ts_older,"message":{"role":"assistant","model":"claude-fable-5-2","content":[]}}).to_string() + "\n",
    )
    .unwrap();
    assert_eq!(
        identity::current_claude_model(&r.keep, &r.lead.session).as_deref(),
        Some("claude-fable-5-2")
    );
    // A family in the usage file wins over the transcript.
    usage(json!({"id": "claude-opus-5-5"}));
    assert_eq!(
        identity::current_claude_model(&r.keep, &r.lead.session).as_deref(),
        Some("claude-opus-5-5")
    );
}

#[test]
fn a_claude_session_with_no_source_has_no_model() {
    let r = Room::new();
    assert_eq!(
        identity::current_claude_model(&r.keep, &r.lead.session),
        None
    );
    assert_eq!(
        identity::load_with_keep(&r.keep, &r.db, Some(&r.projects), &r.lead)
            .unwrap()
            .label,
        "Claude Code"
    );
}

#[test]
fn every_claude_prompt_that_carries_a_model_records_it() {
    let r = Room::new();
    let model_row = || -> Option<String> {
        let sql = rusqlite::Connection::open(store::default_path(&r.keep)).unwrap();
        sql.query_row(
            "SELECT model FROM bridge_session_models WHERE session=?",
            [&r.lead.session],
            |row| row.get(0),
        )
        .ok()
    };
    let prompt = |model: Option<&str>, at: f64| {
        let input: crate::hooks::HookInput = serde_json::from_value(json!({
            "session_id": r.lead.session, "cwd": r.lead.worktree,
            "prompt": "Keep going.", "model": model
        }))
        .unwrap();
        let mut out = Vec::new();
        super::super::claude::deliver_on_prompt_at(&r.keep, &input, &mut out, at);
    };
    prompt(None, r.now);
    assert_eq!(model_row(), None, "a prompt with no model records none");
    prompt(Some("claude-fable-5-2"), r.now + 1.);
    assert_eq!(model_row().as_deref(), Some("claude-fable-5-2"));
    prompt(Some("claude-opus-5-5"), r.now + 2.);
    assert_eq!(model_row().as_deref(), Some("claude-opus-5-5"));
    prompt(None, r.now + 3.);
    assert_eq!(model_row().as_deref(), Some("claude-opus-5-5"));
}

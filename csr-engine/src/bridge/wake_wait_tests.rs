use super::*;
use crate::bridge::{
    item::{ItemKind, Origin, Trust},
    native_wake::TestHerdr,
    pane_seat::{self, Herdr},
    store::explicit_join,
};
use serde_json::json;

struct Rig {
    _dir: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    db: BridgeStore,
    room: String,
    sender: Origin,
    target: Origin,
    agent: (u32, i64),
}

impl Rig {
    fn new() -> Self {
        Self::for_provider(Provider::Claude)
    }

    fn for_provider(provider: Provider) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let keep = dir.path().join("keep");
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let sender = Origin {
            provider: Provider::Codex,
            session: "sender".into(),
            worktree: worktree.clone(),
        };
        let target = Origin {
            provider,
            session: "target".into(),
            worktree,
        };
        let proc = scope::proc_info(std::process::id()).unwrap();
        let agent = (proc.pid, proc.started_at_us);
        explicit_join(&db, &room, &sender, None, store::now_secs()).unwrap();
        explicit_join(&db, &room, &target, Some(agent), store::now_secs()).unwrap();
        Self {
            _dir: dir,
            keep,
            repo,
            db,
            room,
            sender,
            target,
            agent,
        }
    }

    fn input(&self) -> HookInput {
        HookInput {
            session_id: Some(self.target.session.clone()),
            cwd: Some(self.repo.to_string_lossy().into_owned()),
            stop_hook_active: Some(true),
            ..Default::default()
        }
    }

    fn request(&self, kind: ItemKind, key: &str, at: f64) -> PublishRequest {
        PublishRequest {
            room: self.room.clone(),
            origin: self.sender.clone(),
            kind,
            summary: "Please inspect the task".into(),
            data: json!({}),
            to: Some(self.target.session.clone()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: key.into(),
            caused_by: None,
            observed_at: at,
            ttl_secs: None,
        }
    }

    fn send(&self, kind: ItemKind, key: &str, at: f64, wake: bool) -> PublishOutcome {
        self.db
            .publish_for_wait(self.request(kind, key, at), &self.keep, wake)
            .unwrap()
    }

    fn start(&self, stopped: f64) -> (Waiter, Option<String>) {
        start(&self.keep, &self.input(), stopped, self.agent).expect("enrolled waiter")
    }

    fn claims(&self) -> (i64, i64) {
        self.db
            .with_conn(|c| {
                Ok((
                    c.query_row("SELECT COUNT(*) FROM bridge_herdr_wakes", [], |r| r.get(0))?,
                    c.query_row("SELECT COUNT(*) FROM bridge_auto_wake_times", [], |r| {
                        r.get(0)
                    })?,
                ))
            })
            .unwrap()
    }
}

#[test]
fn only_verified_interactive_terminal_sessions_wait() {
    assert!(interactive(
        Some("cli"),
        false,
        Some(Mode::Interactive),
        Some(true)
    ));
    for (entry, managed, mode, tty) in [
        (Some("sdk-cli"), false, Some(Mode::Interactive), Some(true)),
        (None, false, Some(Mode::Interactive), Some(true)),
        (Some("cli"), true, Some(Mode::Interactive), Some(true)),
        (Some("cli"), false, Some(Mode::Headless), Some(true)),
        (Some("cli"), false, None, Some(true)),
        (Some("cli"), false, Some(Mode::Interactive), None),
        (Some("cli"), false, Some(Mode::Interactive), Some(false)),
    ] {
        assert!(!interactive(entry, managed, mode, tty));
    }
}

#[test]
fn disabled_or_unknown_sessions_do_not_take_a_generation() {
    let r = Rig::new();
    let now = store::now_secs();
    assert!(start(&r.keep, &HookInput::default(), now, r.agent).is_none());
    let mut unknown = r.input();
    unknown.session_id = Some("unknown".into());
    assert!(start(&r.keep, &unknown, now, r.agent).is_none());
    assert!(start(&r.keep, &r.input(), now, (r.agent.0, r.agent.1 + 1)).is_none());
    wake_setting::write(&r.keep, false).unwrap();
    assert!(start(&r.keep, &r.input(), now, r.agent).is_none());
    wake_setting::write(&r.keep, true).unwrap();
    {
        let _kill = scope::KillSwitchForTest::set(true);
        assert!(start(&r.keep, &r.input(), now, r.agent).is_none());
    }
    scope::set_enabled(&r.keep, false, "test", &[]).unwrap();
    assert!(start(&r.keep, &r.input(), now, r.agent).is_none());
    assert!(!Files::new(&r.keep, &r.target.session).generation().exists());
}

#[test]
fn reentered_stop_replaces_older_waiter_and_prompt_ends_current_one() {
    let r = Rig::new();
    let (first, pointer) = r.start(store::now_secs());
    assert!(pointer.is_none());
    assert!(first.heartbeat());
    assert!(first.files.live());
    let (second, pointer) = r.start(store::now_secs());
    assert!(pointer.is_none());
    assert!(!first.heartbeat());
    drop(first);
    assert!(second.heartbeat());
    assert!(second.files.live());
    let stopped = store::now_secs();
    claude::prompt_names(&r.keep, &r.input());
    assert!(!second.heartbeat());
    assert!(!second.files.live());
    assert!(start(&r.keep, &r.input(), stopped, r.agent).is_none());
}

#[test]
fn gap_claims_eligible_pending_asks_or_tasks_oldest_first_once() {
    let r = Rig::new();
    let stopped = store::now_secs() - 1.;
    let older = r.send(ItemKind::Ask, "older", stopped - 1., true);
    r.send(ItemKind::Ask, "opted-out", stopped, false);
    r.send(ItemKind::Decision, "decision", stopped, true);
    let claimed = r.send(ItemKind::Ask, "claimed", stopped, true);
    herdr_wake::register(
        &r.keep,
        &r.db,
        &claimed,
        &r.target.session,
        Provider::Claude,
        stopped,
        herdr_wake::Claim::ManualQueue,
    )
    .unwrap();
    let pushed = r.send(ItemKind::Ask, "pushed", stopped, true);
    r.db.mark_pushed(&r.target.session, &[pushed.item.id], stopped)
        .unwrap();
    let acked = r.send(ItemKind::Ask, "acked", stopped, true);
    r.db.ack(&r.target.session, &[acked.item.id], stopped)
        .unwrap();
    let sent = r.send(ItemKind::Task, "gap", stopped, true);
    let (waiter, pointer) = r.start(stopped);
    assert_eq!(pointer, Some(herdr_wake::pointer(&older)));
    assert!(!waiter.files.live());
    assert_eq!(r.claims(), (2, 1));
    drop(waiter);
    let (waiter, pointer) = r.start(store::now_secs());
    assert_eq!(pointer, Some(herdr_wake::pointer(&sent)));
    assert_eq!(r.claims(), (3, 2));
    drop(waiter);
    let (_, pointer) = r.start(store::now_secs());
    assert!(pointer.is_none());
    assert_eq!(r.claims(), (3, 2));
}

#[test]
fn two_asks_during_one_turn_are_claimed_on_successive_stops() {
    let r = Rig::new();
    let now = store::now_secs() - 10.;
    r.db.begin_turn(&r.room, &r.target, "busy", Some("work"), now)
        .unwrap();
    let first = r.send(ItemKind::Ask, "first", now + 1., true);
    let second = r.send(ItemKind::Ask, "second", now + 2., true);
    assert!(r
        .db
        .prepare_stop_urgent(&r.target.session, "busy", false, now + 3.)
        .unwrap()
        .is_none());
    r.db.finish_turn(&r.room, &r.target, "busy", None, now + 3.)
        .unwrap();
    let (waiter, pointer) = r.start(now + 3.);
    assert_eq!(pointer, Some(herdr_wake::pointer(&first)));
    assert_eq!(r.claims(), (1, 1));
    drop(waiter);
    let (waiter, pointer) = r.start(now + 4.);
    assert_eq!(pointer, Some(herdr_wake::pointer(&second)));
    assert_eq!(r.claims(), (2, 2));
    drop(waiter);
    let (_, pointer) = r.start(now + 5.);
    assert!(pointer.is_none());
    assert_eq!(r.claims(), (2, 2));
}

#[test]
fn busy_claude_without_waiter_or_herdr_reports_target_not_idle() {
    let r = Rig::new();
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "busy", now, true);
    let wake = || pane_seat::wake_addressed_with_mode(&r.keep, &r.db, &sent, &TestHerdr, now, true);
    assert_eq!(wake(), "no_verified_target");
    r.db.begin_turn(&r.room, &r.target, "running", Some("work"), now)
        .unwrap();
    assert_eq!(wake(), "target_not_idle");
    r.db.finish_turn(&r.room, &r.target, "running", None, now + 1.)
        .unwrap();
    assert_eq!(wake(), "no_verified_target");
    assert_eq!(r.claims(), (0, 0));
}

#[test]
fn mcp_publish_records_gap_eligibility_in_the_item_transaction() {
    let r = Rig::new();
    let stopped = store::now_secs();
    let publish = |params| {
        let caller = scope::BoundCaller {
            room: r.room.clone(),
            origin: r.sender.clone(),
        };
        let reply = crate::mcp::bridge::publish(
            &r.keep,
            &r.db,
            caller,
            serde_json::from_value(params).unwrap(),
        )
        .unwrap();
        serde_json::from_str::<serde_json::Value>(&reply).unwrap()
    };
    let skipped = publish(json!({"kind":"ask", "summary":"skip", "to":"target", "wake":false}));
    assert!(skipped.get("wake").is_none());
    let asked = publish(json!({"kind":"ask", "summary":"ask", "to":"target"}));
    let (_, pointer) = r.start(stopped);
    assert_eq!(
        pointer.as_deref().and_then(herdr_wake::wake_id),
        asked["id"].as_str()
    );
    assert_eq!(r.claims(), (1, 1));
    assert!(asked["seq"].as_i64().unwrap() > skipped["seq"].as_i64().unwrap());
}

struct NoHerdr;
impl Herdr for NoHerdr {
    fn env(&self, _: &str) -> Option<String> {
        panic!("native waiter must not inspect herdr")
    }
    fn sockets(&self) -> Vec<PathBuf> {
        panic!("native waiter must not inspect herdr")
    }
    fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
        panic!("native waiter must not type into a pane")
    }
}

#[test]
fn native_route_confirms_only_after_taking_id_and_does_not_claim_twice() {
    let r = Rig::new();
    let (waiter, _) = r.start(store::now_secs());
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "native", now, true);
    std::thread::scope(|task| {
        let send = task.spawn(|| {
            pane_seat::wake_addressed_with_mode(&r.keep, &r.db, &sent, &NoHerdr, now, true)
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        while !waiter.files.wake().is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            fs::read_to_string(waiter.files.wake()).unwrap(),
            sent.item.id
        );
        assert!(!send.is_finished());
        assert_eq!(
            pane_seat::wake_addressed_with_mode(&r.keep, &r.db, &sent, &NoHerdr, now, true),
            "target_not_idle"
        );
        assert_eq!(
            waiter.take(&r.target.session, store::now_secs()),
            Some(herdr_wake::pointer(&sent))
        );
        assert_eq!(send.join().unwrap(), "submitted");
    });
    assert_eq!(r.claims(), (1, 1));
    assert!(!waiter.files.wake().exists());
    assert!(!waiter.files.live());
}

#[test]
fn unconfirmed_submission_removes_the_file_and_never_uses_herdr() {
    let r = Rig::new();
    let (waiter, _) = r.start(store::now_secs());
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "timeout", now, true);
    assert_eq!(
        pane_seat::wake_addressed_with_mode(&r.keep, &r.db, &sent, &NoHerdr, now, true),
        "submission_unconfirmed"
    );
    assert!(!waiter.files.wake().exists());
    assert!(waiter.take(&r.target.session, store::now_secs()).is_none());
    assert_eq!(r.claims(), (1, 1));
    drop(waiter);
    assert_eq!(
        submit(&r.keep, &r.db, &sent, &r.target.session, now, true),
        None
    );
    assert_ne!(
        pane_seat::wake_addressed_with_mode(&r.keep, &r.db, &sent, &TestHerdr, now, true),
        "submitted"
    );
}

#[test]
fn prompt_cancellation_delivers_the_pending_note_without_acknowledging_a_wake() {
    let r = Rig::new();
    let (waiter, _) = r.start(store::now_secs());
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "human-wins", now, true);
    std::thread::scope(|task| {
        let send = task.spawn(|| submit(&r.keep, &r.db, &sent, &r.target.session, now, true));
        let deadline = Instant::now() + Duration::from_secs(1);
        while !waiter.files.wake().is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(waiter.files.wake().exists());
        end(&r.keep, &r.target.session);
        let (_, ids) = r.db.prepare_push(&r.target.session, now).unwrap().unwrap();
        assert!(ids.contains(&sent.item.id));
        r.db.mark_pushed(&r.target.session, &ids, now).unwrap();
        assert!(waiter.take(&r.target.session, now).is_none());
        assert_eq!(send.join().unwrap(), Some("submission_unconfirmed"));
    });
}

#[test]
fn released_generation_lock_is_immediately_dead_even_with_wait_text() {
    let r = Rig::new();
    let files = Files::new(&r.keep, &r.target.session);
    let lock = files.lock().unwrap();
    files.replace(store::now_secs(), "wait").unwrap();
    let generation = File::open(files.generation()).unwrap();
    FileExt::lock_exclusive(&generation).unwrap();
    drop(lock);
    assert!(files.live());
    // Closing the locked descriptor without Waiter::drop models a killed process.
    drop(generation);
    assert!(fs::read_to_string(files.generation())
        .unwrap()
        .ends_with(" wait"));
    assert!(!files.live());
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "dead", now, true);
    assert_eq!(
        submit(&r.keep, &r.db, &sent, &r.target.session, now, true),
        None
    );
    assert_eq!(r.claims(), (0, 0));
}

#[test]
fn heartbeat_never_updates_generation_mtime_and_nonpending_claim_is_not_taken() {
    let r = Rig::new();
    let (waiter, _) = r.start(store::now_secs());
    let modified = waiter.generation.metadata().unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(waiter.heartbeat());
    assert_eq!(
        waiter.generation.metadata().unwrap().modified().unwrap(),
        modified
    );
    assert!(waiter.files.live());
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "nonpending", now, true);
    herdr_wake::register(
        &r.keep,
        &r.db,
        &sent,
        &r.target.session,
        Provider::Claude,
        now,
        herdr_wake::Claim::Automatic,
    )
    .unwrap();
    private::write_atomic(&waiter.files.wake(), &sent.item.id, &r.keep).unwrap();
    r.db.mark_pushed(&r.target.session, &[sent.item.id], now)
        .unwrap();
    assert!(waiter.take(&r.target.session, now).is_none());
    assert_eq!(r.claims(), (1, 1));
}

#[test]
fn a_hard_killed_parent_ends_the_waiter_within_five_seconds() {
    let r = Rig::new();
    let (waiter, _) = r.start(store::now_secs());
    let mut parent = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let proc = scope::proc_info(parent.id()).unwrap();
    std::thread::scope(|tasks| {
        let waiting = tasks
            .spawn(|| wait_for_pointer(&waiter, &r.target.session, (proc.pid, proc.started_at_us)));
        std::thread::sleep(Duration::from_millis(100));
        parent.kill().unwrap();
        parent.wait().unwrap();
        let killed = Instant::now();
        assert!(waiting.join().unwrap().is_none());
        assert!(killed.elapsed() < Duration::from_secs(5));
    });
    drop(waiter);
    assert!(!Files::new(&r.keep, &r.target.session).live());
}

#[test]
fn gap_and_sender_share_the_hourly_limit_and_pending_claim() {
    let r = Rig::new();
    let now = store::now_secs() - 1.;
    for n in 0..6 {
        let sent = r.send(ItemKind::Ask, &format!("prior-{n}"), now - 1., true);
        herdr_wake::register(
            &r.keep,
            &r.db,
            &sent,
            &r.target.session,
            Provider::Claude,
            now - 1.,
            herdr_wake::Claim::Automatic,
        )
        .unwrap();
    }
    let sent = r.send(ItemKind::Task, "seventh", now, true);
    let (waiter, pointer) = r.start(now);
    assert!(pointer.is_none());
    assert!(waiter.files.live());
    assert_eq!(
        submit(
            &r.keep,
            &r.db,
            &sent,
            &r.target.session,
            store::now_secs(),
            true
        ),
        Some("hourly_wake_limit")
    );
    assert_eq!(r.claims(), (6, 6));
}

fn codex_stop(r: &Rig, turn: &str, active: bool, now: f64) -> Option<String> {
    let mut out = Vec::new();
    let wrote = super::super::codex::handle_hook_with_chain_and_herdr(
        &r.keep,
        "stop",
        &super::super::codex::CodexHookInput {
            session_id: Some(r.target.session.clone()),
            turn_id: Some(turn.into()),
            stop_hook_active: Some(active),
            ..Default::default()
        },
        &[],
        Some(&TestHerdr),
        &mut out,
        now,
    )
    .unwrap();
    if !wrote {
        assert!(out.is_empty());
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(value["decision"], "block");
    Some(value["reason"].as_str().unwrap().to_owned())
}

#[test]
fn codex_stop_delivers_urgent_first_then_one_candidate_per_turn() {
    let r = Rig::for_provider(Provider::Codex);
    let now = store::now_secs();
    let first = r.send(ItemKind::Ask, "first", now, true);
    let second = r.send(ItemKind::Task, "second", now, true);
    let mut urgent = r.request(ItemKind::Decision, "urgent", now);
    urgent.data = json!({"urgent": true});
    let urgent = r.db.publish(urgent, Some(&r.keep)).unwrap();
    assert!(codex_stop(&r, "one", true, now).is_none());
    let block = codex_stop(&r, "one", false, now).unwrap();
    assert!(block.contains(&urgent.item.id));
    assert!(!block.contains(&first.item.id));
    assert!(codex_stop(&r, "one", false, now).is_none());
    assert!(codex_stop(&r, "two", true, now).is_none());
    for (turn, sent) in [("two", &first), ("three", &second)] {
        let block = codex_stop(&r, turn, false, now).unwrap();
        assert!(block.contains(&sent.item.id));
        assert!(block.contains("Pull it by ID and answer the sender."));
        assert!(block.ends_with(crate::extraction::provenance::BRIDGE_SENTINEL));
        assert!(block.len() <= super::super::PUSH_MAX_BYTES);
        assert_eq!(
            r.db.addressed_receipt(&r.target.session, &sent.item.id)
                .unwrap(),
            ("pushed".into(), true)
        );
        assert!(codex_stop(&r, turn, false, now).is_none());
        assert_eq!(
            herdr_wake::register(
                &r.keep,
                &r.db,
                sent,
                &r.target.session,
                Provider::Codex,
                now,
                herdr_wake::Claim::ManualQueue
            ),
            Err("already_woken")
        );
    }
    assert!(codex_stop(&r, "four", false, now).is_none());
    assert_eq!(r.claims(), (2, 2));
}

#[test]
fn codex_stop_flush_failure_leaves_the_candidate_pending_and_unclaimed() {
    struct FailFlush;
    impl Write for FailFlush {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("closed"))
        }
    }
    let r = Rig::for_provider(Provider::Codex);
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "candidate", now, true);
    assert!(!super::super::codex::handle_hook_with_chain_and_herdr(
        &r.keep,
        "stop",
        &super::super::codex::CodexHookInput {
            session_id: Some(r.target.session.clone()),
            turn_id: Some("retry".into()),
            ..Default::default()
        },
        &[],
        Some(&TestHerdr),
        &mut FailFlush,
        now,
    )
    .unwrap());
    assert_eq!(
        r.db.addressed_receipt(&r.target.session, &sent.item.id)
            .unwrap(),
        ("pending".into(), false)
    );
    assert_eq!(r.claims(), (0, 0));
    assert!(codex_stop(&r, "retry", false, now)
        .unwrap()
        .contains(&sent.item.id));
    assert_eq!(r.claims(), (1, 1));
}

#[test]
fn codex_stop_candidates_respect_switches_mute_expiry_and_pending_state() {
    let r = Rig::for_provider(Provider::Codex);
    let now = store::now_secs();
    r.send(ItemKind::Ask, "opted-out", now, false);
    r.send(ItemKind::Decision, "decision", now, true);
    let pushed = r.send(ItemKind::Ask, "pushed", now, true);
    r.db.mark_pushed(&r.target.session, &[pushed.item.id], now)
        .unwrap();
    let acked = r.send(ItemKind::Ask, "acked", now, true);
    r.db.ack(&r.target.session, &[acked.item.id], now).unwrap();
    let mut expired = r.request(ItemKind::Task, "expired", now - 10.);
    expired.ttl_secs = Some(1.);
    r.db.publish_for_wait(expired, &r.keep, true).unwrap();
    r.send(ItemKind::Ask, "future", now + 100., true);
    let mut own = r.request(ItemKind::Ask, "own", now);
    own.origin = r.target.clone();
    assert_eq!(
        r.db.publish_for_wait(own, &r.keep, true)
            .unwrap()
            .recipients,
        0
    );
    let claimed = r.send(ItemKind::Ask, "claimed", now, true);
    herdr_wake::register(
        &r.keep,
        &r.db,
        &claimed,
        &r.target.session,
        Provider::Codex,
        now,
        herdr_wake::Claim::ManualQueue,
    )
    .unwrap();
    assert!(codex_stop(&r, "excluded", false, now).is_none());

    let eligible = r.send(ItemKind::Task, "eligible", now, true);
    wake_setting::write(&r.keep, false).unwrap();
    assert!(codex_stop(&r, "wake-off", false, now).is_none());
    wake_setting::write(&r.keep, true).unwrap();
    scope::set_enabled(&r.keep, false, "test", &[]).unwrap();
    assert!(codex_stop(&r, "bridge-off", false, now).is_none());
    scope::set_enabled(&r.keep, true, "test", &[Provider::Codex]).unwrap();
    r.db.with_conn(|c| {
        c.execute(
            "UPDATE bridge_sessions SET muted_until = ?1 WHERE session = ?2",
            params![now + 100., r.target.session],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(codex_stop(&r, "muted", false, now).is_none());
    r.db.unmute_session(&r.target.session).unwrap();
    let block = codex_stop(&r, "eligible", false, now).unwrap();
    assert!(block.contains(&eligible.item.id));
    assert_eq!(r.claims(), (2, 1));
}

#[test]
fn codex_stop_shares_hourly_limit_and_urgent_candidates_are_exempt() {
    let r = Rig::for_provider(Provider::Codex);
    let now = store::now_secs();
    for n in 0..5 {
        let sent = r.send(ItemKind::Ask, &format!("prior-{n}"), now - 1., true);
        herdr_wake::register(
            &r.keep,
            &r.db,
            &sent,
            &r.target.session,
            Provider::Codex,
            now - 1.,
            herdr_wake::Claim::Automatic,
        )
        .unwrap();
    }
    let sixth = r.send(ItemKind::Ask, "sixth", now, true);
    let seventh = r.send(ItemKind::Task, "seventh", now, true);
    assert!(codex_stop(&r, "sixth", false, now)
        .unwrap()
        .contains(&sixth.item.id));
    assert_eq!(r.claims(), (6, 6));
    assert!(codex_stop(&r, "at-limit", false, now).is_none());
    assert_eq!(
        r.db.addressed_receipt(&r.target.session, &seventh.item.id)
            .unwrap(),
        ("pending".into(), false)
    );
    assert_eq!(r.claims(), (6, 6));

    let mut urgent = r.request(ItemKind::Decision, "urgent", now);
    urgent.data = json!({"urgent": true});
    let urgent = r.db.publish(urgent, Some(&r.keep)).unwrap();
    let mut urgent_candidate = r.request(ItemKind::Task, "urgent-candidate", now);
    urgent_candidate.data = json!({"urgent": true});
    let urgent_candidate =
        r.db.publish_for_wait(urgent_candidate, &r.keep, true)
            .unwrap();
    assert!(codex_stop(&r, "urgent", false, now)
        .unwrap()
        .contains(&urgent.item.id));
    assert_eq!(r.claims(), (6, 6));
    let block = codex_stop(&r, "urgent-candidate", false, now).unwrap();
    assert!(block.contains(&urgent_candidate.item.id));
    assert!(block.contains("answer the sender"));
    assert_eq!(r.claims(), (7, 6));
    // Wait candidates can outlive the ordinary urgent push window.
    let mut older_urgent = r.request(
        ItemKind::Ask,
        "older-urgent",
        now - super::super::PUSH_WINDOW_SECS - 1.,
    );
    older_urgent.data = json!({"urgent": true});
    let older_urgent = r.db.publish_for_wait(older_urgent, &r.keep, true).unwrap();
    assert!(codex_stop(&r, "older-urgent", false, now)
        .unwrap()
        .contains(&older_urgent.item.id));
    assert_eq!(r.claims(), (8, 6));
    assert!(codex_stop(&r, "still-limited", false, now).is_none());
    assert_eq!(
        r.db.addressed_receipt(&r.target.session, &seventh.item.id)
            .unwrap(),
        ("pending".into(), false)
    );

    assert!(codex_stop(&r, "after-hour", false, now + 3601.)
        .unwrap()
        .contains(&seventh.item.id));
    assert_eq!(r.claims(), (9, 1));
}

#[test]
fn codex_stop_rechecks_the_last_slot_before_flushing() {
    let r = Rig::for_provider(Provider::Codex);
    let now = store::now_secs();
    for n in 0..5 {
        let sent = r.send(ItemKind::Ask, &format!("prior-{n}"), now, true);
        herdr_wake::register(
            &r.keep,
            &r.db,
            &sent,
            &r.target.session,
            Provider::Codex,
            now,
            herdr_wake::Claim::Automatic,
        )
        .unwrap();
    }
    let candidate = r.send(ItemKind::Ask, "candidate", now, true);
    let (_, id, automatic) =
        r.db.prepare_stop_with_wait_candidates(&r.target.session, "race", false, now, true)
            .unwrap()
            .unwrap();
    assert_eq!(id, candidate.item.id);
    assert!(automatic);
    let other = r.send(ItemKind::Task, "other-wake", now, true);
    herdr_wake::register(
        &r.keep,
        &r.db,
        &other,
        &r.target.session,
        Provider::Codex,
        now,
        herdr_wake::Claim::Automatic,
    )
    .unwrap();
    assert_eq!(
        r.db.mark_stop_blocked_with_wake(
            &r.target.session,
            "race",
            &id,
            Some(&r.keep),
            now,
            Some(|| panic!("quota was already spent"))
        )
        .unwrap(),
        0
    );
    assert_eq!(
        r.db.addressed_receipt(&r.target.session, &id).unwrap(),
        ("pending".into(), false)
    );
    assert_eq!(r.claims(), (6, 6));
}

#[test]
fn running_waiter_leaves_when_bridge_claude_or_auto_wake_is_disabled() {
    for setting in ["bridge", "claude", "auto-wake"] {
        let r = Rig::new();
        let (waiter, _) = r.start(store::now_secs());
        let modified = waiter.generation.metadata().unwrap().modified().unwrap();
        std::thread::scope(|tasks| {
            let waiting = tasks.spawn(|| wait_for_pointer(&waiter, &r.target.session, r.agent));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waiting.is_finished());
            match setting {
                "bridge" => scope::set_enabled(&r.keep, false, "test", &[]).unwrap(),
                "claude" => scope::set_enabled(&r.keep, true, "test", &[Provider::Codex]).unwrap(),
                _ => wake_setting::write(&r.keep, false).unwrap(),
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while !waiting.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let ended = waiting.is_finished();
            if !ended {
                end(&r.keep, &r.target.session);
            }
            assert!(waiting.join().unwrap().is_none());
            assert!(ended, "waiter did not end for {setting}");
        });
        assert!(scope::is_agent_process_alive(r.agent.0, Some(r.agent.1)));
        assert_eq!(
            waiter.generation.metadata().unwrap().modified().unwrap(),
            modified
        );
        drop(waiter);
        assert!(!Files::new(&r.keep, &r.target.session).live());
    }
}

#[test]
fn exact_rewake_wrappers_preserve_machine_attribution_for_both_pointers() {
    for kind in [ItemKind::Ask, ItemKind::Decision] {
        let r = Rig::new();
        let now = store::now_secs();
        r.db.note_presence(&r.sender.session, Mode::Interactive, true, now)
            .unwrap();
        let sent = r.send(kind, "wrapper", now, true);
        let pointer = herdr_wake::register(
            &r.keep,
            &r.db,
            &sent,
            &r.target.session,
            Provider::Claude,
            now,
            herdr_wake::Claim::ManualQueue,
        )
        .unwrap();
        let wrapped = format!("{WRAPPER_START}{pointer}{WRAPPER_END}");
        assert_eq!(unwrap_prompt(&wrapped), pointer);
        for invalid in [
            format!("{wrapped} "),
            format!(" {wrapped}"),
            format!("{WRAPPER_START}{pointer} extra{WRAPPER_END}"),
            format!("{WRAPPER_START}hello{WRAPPER_END}"),
        ] {
            assert_eq!(unwrap_prompt(&invalid), invalid);
        }
        let mut input = r.input();
        input.prompt = Some(wrapped);
        input.prompt_id = Some("rewake".into());
        let mut output = Vec::new();
        claude::deliver_on_prompt_at(&r.keep, &input, &mut output, now + 1.);
        assert_eq!(
            r.db.human_window(&r.room).unwrap(),
            Some((r.sender.session.clone(), now))
        );
        let (prompt, saw): (Option<String>, bool) = r.db.with_conn(|c| Ok((c.query_row("SELECT prompt FROM bridge_turns WHERE session = 'target' AND key = 'rewake'", [], |r| r.get(0))?, c.query_row("SELECT saw_hook FROM bridge_herdr_wakes WHERE item_id = ?1", [&sent.item.id], |r| r.get(0))?))).unwrap();
        assert_eq!(prompt, None);
        assert!(saw);
    }
}

fn agy_rig() -> Rig {
    let r = Rig::for_provider(Provider::Agy);
    scope::set_enabled(&r.keep, true, "test", &[Provider::Agy, Provider::Codex]).unwrap();
    r
}

#[test]
fn agy_no_herdr_native_wait_returns_only_one_id_never_acks() {
    let r = agy_rig();
    let sid = &r.target.session;
    let (waiter, immediate) = agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).unwrap();
    assert!(immediate.is_none());
    assert!(agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).is_err());
    let now = store::now_secs();
    let sent = r.send(ItemKind::Ask, "agy-plain-terminal", now, true);
    std::thread::scope(|tasks| {
        let receiver = tasks.spawn(|| {
            let db = BridgeStore::open_for_hook(&store::default_path(&r.keep)).unwrap();
            agy::wait(
                &waiter,
                &db,
                sid,
                &r.room,
                r.agent,
                Instant::now() + Duration::from_secs(4),
            )
        });
        let status =
            super::super::native_wake::publish_wake(&r.keep, &r.db, &sent, None, &TestHerdr, now);
        assert_eq!(status, Some("agy_wait_taken"));
        assert_eq!(
            receiver.join().unwrap().as_deref(),
            Some(herdr_wake::pointer(&sent).as_str())
        );
    });
    assert!(r.db.has_pending_addressed(sid, store::now_secs()).unwrap());
    assert_ne!(
        super::super::native_wake::publish_wake(
            &r.keep,
            &r.db,
            &sent,
            None,
            &TestHerdr,
            store::now_secs()
        ),
        Some("agy_wait_taken")
    );
    let (fresh, gap) = agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).unwrap();
    assert!(gap.is_none());
    assert!(agy::wait(&fresh, &r.db, sid, &r.room, r.agent, Instant::now()).is_none());
}

#[test]
fn agy_wait_rejects_ambiguous_or_reused_host_and_respects_no_wake() {
    let r = agy_rig();
    let sid = &r.target.session;
    assert!(agy::begin(&r.keep, &r.db, sid, "other", r.agent).is_err());
    assert!(agy::begin(&r.keep, &r.db, sid, &r.room, (r.agent.0, r.agent.1 + 1)).is_err());
    r.send(ItemKind::Ask, "quiet", store::now_secs(), false);
    let ask = r.send(ItemKind::Task, "raced", store::now_secs(), true);
    let (waiter, pointer) = agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).unwrap();
    assert_eq!(pointer, Some(herdr_wake::pointer(&ask)));
    drop(waiter);
    let (next, pointer) = agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).unwrap();
    assert!(pointer.is_none());
    let mut other = r.target.clone();
    other.session = "other-agy".into();
    explicit_join(&r.db, &r.room, &other, Some(r.agent), store::now_secs()).unwrap();
    assert!(agy::wait(
        &next,
        &r.db,
        sid,
        &r.room,
        r.agent,
        Instant::now() + Duration::from_secs(2)
    )
    .is_none());
    drop(next);
    assert!(agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).is_err());
}

#[test]
fn agy_wait_stops_when_disabled_and_does_not_capture_claude() {
    let r = agy_rig();
    let sid = &r.target.session;
    let (waiter, _) = agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).unwrap();
    let sent = r.send(ItemKind::Ask, "wrong-provider", store::now_secs(), true);
    assert_eq!(
        submit(&r.keep, &r.db, &sent, sid, store::now_secs(), true),
        None
    );
    wake_setting::write(&r.keep, false).unwrap();
    assert!(agy::wait(
        &waiter,
        &r.db,
        sid,
        &r.room,
        r.agent,
        Instant::now() + Duration::from_secs(3)
    )
    .is_none());
    drop(waiter);
    assert!(agy::begin(&r.keep, &r.db, sid, &r.room, r.agent).is_err());
    assert!(r.db.has_pending_addressed(sid, store::now_secs()).unwrap());
}

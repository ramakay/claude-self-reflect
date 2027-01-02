use super::*;
use crate::bridge::{
    item::{Origin, Trust},
    pane_seat::{AGY_EMPTY_PROMPT, EMPTY_PROMPT},
    scope,
    store::{explicit_join, PublishRequest, SessionRecord},
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Mutex};

const ROOM: &str = "r_5a11d1a9c0de";
const NOW: f64 = 1000.;

#[cfg(unix)]
#[test]
fn only_an_explicitly_missing_queue_command_allows_fallback() {
    use std::{
        os::unix::process::ExitStatusExt,
        process::{ExitStatus, Output},
    };
    let output = |code, stdout: &str, stderr: &str| Output {
        status: ExitStatus::from_raw(code << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    };
    assert_eq!(
        classify_queue_help(Some(&output(0, "Usage: codex queue [OPTIONS]", ""))),
        Queue::Supported
    );
    assert_eq!(
        classify_queue_help(Some(&output(
            0,
            "Usage: codex [OPTIONS] [PROMPT]\nCommands:\n  exec  Run non-interactively\n",
            ""
        ))),
        Queue::Absent
    );
    assert_eq!(
        classify_queue_help(Some(&output(
            0,
            "Usage: codex [OPTIONS] [PROMPT]\nCommands:\n  queue  Queue a message\n",
            ""
        ))),
        Queue::Supported
    );
    assert_eq!(
        classify_queue_help(Some(&output(0, "", ""))),
        Queue::Unknown
    );
    assert_eq!(
        classify_queue_help(Some(&output(
            2,
            "",
            "error: unrecognized subcommand 'queue'\n"
        ))),
        Queue::Absent
    );
    assert_eq!(
        classify_queue_help(Some(&output(2, "", "error: server refused connection"))),
        Queue::Unknown
    );
    assert_eq!(classify_queue_help(None), Queue::Unknown);
}

#[test]
fn missing_binary_and_unreachable_socket_are_distinct_from_unknown_status() {
    assert_eq!(
        classify_queue_probe(Err(io::ErrorKind::NotFound.into())),
        Queue::Unreachable
    );
    assert_eq!(
        classify_queue_probe(Err(io::ErrorKind::TimedOut.into())),
        Queue::Unknown
    );
    for kind in [io::ErrorKind::NotFound, io::ErrorKind::ConnectionRefused] {
        assert_eq!(
            classify_server_open_error(&io::Error::from(kind).into()),
            ThreadState::Unreachable
        );
    }
    assert_eq!(
        classify_server_open_error(&anyhow::anyhow!("server serves another CODEX_HOME")),
        ThreadState::Unknown
    );
}

struct Rig {
    temp: tempfile::TempDir,
    db: BridgeStore,
    sender: Origin,
    target: Origin,
}

impl Rig {
    fn new(provider: Provider) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let keep = temp.path();
        scope::set_enabled(
            keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let sender = Origin {
            provider: Provider::Claude,
            session: "sender".into(),
            worktree: keep.to_string_lossy().into_owned(),
        };
        let target = Origin {
            provider,
            session: "target".into(),
            worktree: sender.worktree.clone(),
        };
        explicit_join(&db, ROOM, &sender, None, NOW).unwrap();
        explicit_join(&db, ROOM, &target, None, NOW).unwrap();
        Self {
            temp,
            db,
            sender,
            target,
        }
    }

    fn keep(&self) -> &Path {
        self.temp.path()
    }

    fn enroll_process(&self) {
        let proc = scope::proc_info(std::process::id()).unwrap();
        self.db
            .touch_session("target", Some(proc.pid), Some(proc.started_at_us), NOW)
            .unwrap();
    }

    fn bind_reported_pane(&self) {
        crate::bridge::pane_binding::bind(
            &self.db,
            &crate::bridge::pane_binding::CodexPaneBinding {
                session: self.target.session.clone(),
                socket: "/fake/herdr.sock".into(),
                pane_id: "wrong:p1".into(),
                terminal_id: "term".into(),
                terminal_title: "wrong window".into(),
                cwd: self.target.worktree.clone(),
                bound_at: NOW,
            },
        )
        .unwrap();
    }

    fn request(&self, kind: ItemKind, key: &str, now: f64) -> PublishRequest {
        PublishRequest {
            room: ROOM.into(),
            origin: self.sender.clone(),
            kind,
            summary: "private summary".into(),
            data: json!({}),
            to: Some(self.target.session.clone()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: key.into(),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        }
    }

    fn send(&self, key: &str, now: f64) -> PublishOutcome {
        self.db
            .publish(self.request(ItemKind::Ask, key, now), None)
            .unwrap()
    }

    fn wake(
        &self,
        item: &PublishOutcome,
        mode: Option<bool>,
        fake: &Runner,
        now: f64,
    ) -> Option<&'static str> {
        publish_wake(self.keep(), &self.db, item, mode, fake, now)
    }
}

struct Runner {
    support: Queue,
    thread: ThreadState,
    interrupted: bool,
    writer_open: bool,
    writer_checked: Mutex<Vec<SessionRecord>>,
    submits: bool,
    pane: Option<Value>,
    screen: Option<&'static str>,
    queued: Mutex<Vec<(String, String)>>,
    herdr: Mutex<Vec<String>>,
}

impl Runner {
    fn native() -> Self {
        Self {
            support: Queue::Supported,
            thread: ThreadState::Idle,
            interrupted: false,
            writer_open: false,
            writer_checked: Mutex::new(Vec::new()),
            submits: true,
            pane: None,
            screen: Some(EMPTY_PROMPT),
            queued: Mutex::new(Vec::new()),
            herdr: Mutex::new(Vec::new()),
        }
    }

    fn with_pane(mut self, provider: Provider) -> Self {
        let source = if provider == Provider::Agy {
            "herdr:antigravity_cli".into()
        } else {
            format!("herdr:{}", provider.as_str())
        };
        self.pane = Some(json!({
            "agent": provider.as_str(), "agent_status": "idle", "focused": false,
            "pane_id": "wrong:p1", "terminal_id": "term",
            "agent_session": {"source":source, "agent":provider.as_str(), "kind":"id", "value":"target"}
        }));
        if provider == Provider::Agy {
            self.screen = Some(AGY_EMPTY_PROMPT);
        }
        self
    }

    fn typed(&self) -> usize {
        self.herdr
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("agent prompt"))
            .count()
    }
}

impl Codex for Runner {
    fn capability(&self) -> Queue {
        self.support
    }
    fn idle_thread(&self, _: &str) -> (ThreadState, bool) {
        (self.thread, self.interrupted)
    }
    fn queue(&self, session: &str, pointer: &str) -> bool {
        self.queued
            .lock()
            .unwrap()
            .push((session.into(), pointer.into()));
        self.submits
    }
}

impl Herdr for Runner {
    fn codex(&self) -> &dyn Codex {
        self
    }
    fn codex_writer_is_open(&self, target: &SessionRecord, _: Instant) -> bool {
        self.writer_checked.lock().unwrap().push(target.clone());
        self.writer_open
    }
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn sockets(&self) -> Vec<PathBuf> {
        self.pane
            .as_ref()
            .map(|_| vec!["/fake/herdr.sock".into()])
            .unwrap_or_default()
    }
    fn run(&self, _: &Path, args: &[&str]) -> Option<String> {
        self.herdr.lock().unwrap().push(args.join(" "));
        let pane = self.pane.as_ref()?;
        match args {
            ["agent", "list"] => Some(json!({"result":{"agents":[pane]}}).to_string()),
            ["agent", "get", _] => Some(json!({"result":{"agent":pane}}).to_string()),
            ["agent", "read", ..] => self.screen.map(str::to_owned),
            ["agent", "prompt", _, _] => {
                Some(json!({"result":{"agent":pane,"type":"agent_prompted"}}).to_string())
            }
            _ => None,
        }
    }
}

#[test]
fn default_ask_and_task_queue_the_session_id_and_pointer_only() {
    let rig = Rig::new(Provider::Codex);
    let mut fake = Runner::native().with_pane(Provider::Codex);
    rig.bind_reported_pane();
    fake.screen = Some("────────────────────\n❯ half typed\n────────────────────\n");
    for kind in [ItemKind::Ask, ItemKind::Task] {
        let sent = rig
            .db
            .publish(rig.request(kind, kind.as_str(), NOW), None)
            .unwrap();
        assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("submitted"));
        assert_eq!(
            fake.queued.lock().unwrap().last().unwrap(),
            &(
                "target".into(),
                format!(
                    "CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                    sent.item.id
                )
            )
        );
        assert!(rig.db.has_pending_addressed("target", NOW).unwrap());
    }
    assert!(fake.herdr.lock().unwrap().is_empty());
    assert!(fake.writer_checked.lock().unwrap().is_empty());
}

#[test]
fn only_direct_peer_asks_and_tasks_are_automatic() {
    let rig = Rig::new(Provider::Codex);
    let fake = Runner::native();
    let sent = rig.send("candidate", NOW);
    for kind in ItemKind::ALL {
        let mut item = sent.clone();
        item.item.kind = kind;
        assert_eq!(
            automatic_candidate(&item),
            matches!(kind, ItemKind::Ask | ItemKind::Task)
        );
    }
    for to in [None, Some("sender".into())] {
        let mut item = sent.clone();
        item.item.to = to;
        assert_eq!(rig.wake(&item, None, &fake, NOW), None);
    }
    let mut item = sent.clone();
    item.item.data["to_agent"] = json!("child");
    assert_eq!(rig.wake(&item, None, &fake, NOW), None);
    for sender in ["csr-duck-review", "csr-dream-pane", "csr-derived-goals"] {
        let mut item = sent.clone();
        item.item.origin.session = sender.into();
        assert_eq!(rig.wake(&item, None, &fake, NOW), None);
    }
    assert!(fake.queued.lock().unwrap().is_empty());
}

#[test]
fn explicit_wake_overrides_automatic_setting_and_false_never_wakes() {
    let rig = Rig::new(Provider::Codex);
    let fake = Runner::native();
    let sent = rig.send("off", NOW);
    assert_eq!(rig.wake(&sent, Some(false), &fake, NOW), None);
    wake_setting::write(rig.keep(), false).unwrap();
    assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("auto_wake_off"));
    assert!(fake.queued.lock().unwrap().is_empty());
    for kind in [
        ItemKind::Answer,
        ItemKind::Blocker,
        ItemKind::Decision,
        ItemKind::FileChanged,
        ItemKind::WaitingOn,
        ItemKind::ContextState,
    ] {
        let sent = rig
            .db
            .publish(rig.request(kind, kind.as_str(), NOW), None)
            .unwrap();
        assert_eq!(rig.wake(&sent, Some(true), &fake, NOW), Some("submitted"));
        assert_eq!(
            fake.queued.lock().unwrap().last().unwrap().1,
            format!(
                "CSR bridge item {} is pending. Pull it by ID.",
                sent.item.id
            )
        );
    }
}

#[test]
fn busy_closed_muted_and_no_longer_pending_peers_are_not_woken() {
    let rig = Rig::new(Provider::Codex);
    let mut fake = Runner::native();
    fake.thread = ThreadState::NotIdle;
    let sent = rig.send("busy", NOW + 1.);
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW + 1.),
        Some("no_verified_live_thread")
    );
    fake.thread = ThreadState::Idle;
    let pane_rig = Rig::new(Provider::Claude);
    let mut pane = Runner::native().with_pane(Provider::Claude);
    pane.pane.as_mut().unwrap()["agent_status"] = json!("working");
    assert_eq!(
        pane_rig.wake(&pane_rig.send("busy", NOW + 1.), None, &pane, NOW + 1.),
        Some("target_not_idle")
    );
    assert_eq!(pane.typed(), 0);
    rig.db
        .mark_pushed("target", std::slice::from_ref(&sent.item.id), NOW + 2.)
        .unwrap();
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW + 2.),
        Some("no_active_pending_delivery")
    );
    let sent = rig.send("muted", NOW + 3.);
    rig.db
        .mute_session("target", Some(NOW + 500.), NOW + 3.)
        .unwrap();
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW + 3.),
        Some("no_active_pending_delivery")
    );
    rig.db.unmute_session("target").unwrap();
    let sent = rig.send("closed", NOW + 4.);
    rig.db.mark_session_left("target", NOW + 5.).unwrap();
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW + 5.),
        Some("no_active_pending_delivery")
    );
    assert!(fake.queued.lock().unwrap().is_empty());
}

#[test]
fn an_open_turn_record_does_not_block_an_idle_pane_or_loaded_idle_codex_thread() {
    for provider in [Provider::Claude, Provider::Codex] {
        let rig = Rig::new(provider);
        let fake = Runner::native().with_pane(provider);
        rig.db
            .begin_turn(ROOM, &rig.target, "interrupted", Some("working"), NOW)
            .unwrap();
        let sent = rig.send("after-escape", NOW + 1.);
        assert_eq!(
            rig.db.open_turn_key(ROOM, "target").unwrap().as_deref(),
            Some("interrupted")
        );
        assert_eq!(rig.wake(&sent, None, &fake, NOW + 1.), Some("submitted"));
        if provider == Provider::Codex {
            assert_eq!(fake.queued.lock().unwrap().len(), 1);
            assert_eq!(fake.typed(), 0);
        } else {
            assert_eq!(fake.typed(), 1);
            assert!(fake.queued.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn out_of_room_expired_and_opted_out_recipients_cannot_be_woken() {
    let rig = Rig::new(Provider::Codex);
    let fake = Runner::native();
    let mut request = rig.request(ItemKind::Ask, "other-room", NOW);
    request.room = "r_001122334455".into();
    let sent = rig.db.publish(request, None).unwrap();
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW),
        Some("no_active_pending_delivery")
    );

    let mut request = rig.request(ItemKind::Ask, "expired", NOW);
    request.ttl_secs = Some(1.);
    let sent = rig.db.publish(request, None).unwrap();
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW + 2.),
        Some("no_active_pending_delivery")
    );

    let sent = rig.send("bridge-off", NOW + 2.);
    scope::set_enabled(rig.keep(), false, "test", &[]).unwrap();
    assert_eq!(
        rig.wake(&sent, Some(true), &fake, NOW + 2.),
        Some("wake_unavailable")
    );
    assert!(fake.queued.lock().unwrap().is_empty());
}

#[test]
fn supported_queue_never_falls_back_to_herdr_on_closed_thread_or_failure() {
    let rig = Rig::new(Provider::Codex);
    let mut fake = Runner::native().with_pane(Provider::Codex);
    fake.thread = ThreadState::NotIdle;
    let unloaded = rig.send("unloaded", NOW);
    fake.writer_open = true;
    for mode in [None, Some(true)] {
        assert_eq!(
            rig.wake(&unloaded, mode, &fake, NOW),
            Some("no_verified_live_thread")
        );
    }
    assert!(
        fake.writer_checked.lock().unwrap().is_empty(),
        "a loaded busy thread's status wins"
    );
    fake.writer_open = false;
    fake.thread = ThreadState::Unknown;
    assert_eq!(
        rig.wake(&unloaded, Some(true), &fake, NOW),
        Some("no_verified_live_thread")
    );
    fake.thread = ThreadState::Idle;
    fake.submits = false;
    assert_eq!(
        rig.wake(&rig.send("failed", NOW), None, &fake, NOW),
        Some("submission_unconfirmed")
    );
    assert_eq!(
        rig.wake(&rig.send("failed-manual", NOW), Some(true), &fake, NOW),
        Some("submission_unconfirmed")
    );
    assert_eq!(fake.queued.lock().unwrap().len(), 2);
    fake.support = Queue::Unknown;
    assert_eq!(
        rig.wake(&rig.send("unknown", NOW), None, &fake, NOW),
        Some("wake_unavailable")
    );
    assert!(fake.herdr.lock().unwrap().is_empty());
}

#[test]
fn unreachable_codex_server_allows_only_requested_wakes_and_checks_the_draft() {
    for missing_binary in [false, true] {
        let rig = Rig::new(Provider::Codex);
        let mut fake = Runner::native().with_pane(Provider::Codex);
        if missing_binary {
            fake.support = Queue::Unreachable;
        } else {
            fake.thread = ThreadState::Unreachable;
        }
        let item = rig.send("unreachable", NOW);
        assert_eq!(
            rig.wake(&item, None, &fake, NOW),
            Some(if missing_binary {
                "codex_server_unreachable"
            } else {
                "no_verified_live_thread"
            })
        );
        assert!(fake.herdr.lock().unwrap().is_empty());
        fake.screen = Some("────────────────────\n› half typed\n────────────────────\n");
        assert_eq!(
            rig.wake(&item, Some(true), &fake, NOW),
            Some("target_has_draft")
        );
        assert_eq!(fake.typed(), 0);
        fake.screen = Some(EMPTY_PROMPT);
        assert_eq!(rig.wake(&item, Some(true), &fake, NOW), Some("submitted"));
        assert_eq!(fake.typed(), 1);
        assert!(fake.queued.lock().unwrap().is_empty());
    }
}

#[test]
fn unloaded_or_unreachable_server_with_live_writer_queues_the_own_process() {
    for state in [ThreadState::Unloaded, ThreadState::Unreachable] {
        let rig = Rig::new(Provider::Codex);
        rig.enroll_process();
        let mut fake = Runner::native();
        fake.thread = state;
        fake.writer_open = true;
        let sent = rig.send("own-idle", NOW);
        assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("submitted"));
        let enrolled = rig.db.session_by_id("target").unwrap().unwrap();
        assert_eq!(*fake.writer_checked.lock().unwrap(), vec![enrolled]);
        assert_eq!(fake.queued.lock().unwrap().len(), 1);
        assert!(fake.herdr.lock().unwrap().is_empty());
    }
}

#[test]
fn own_process_busy_turn_refuses_automatic_wake_but_queues_requested_wake() {
    let rig = Rig::new(Provider::Codex);
    rig.enroll_process();
    let mut fake = Runner::native();
    fake.thread = ThreadState::Unloaded;
    fake.writer_open = true;
    rig.db
        .begin_turn(ROOM, &rig.target, "busy", Some("working"), NOW)
        .unwrap();
    let sent = rig.send("own-busy", NOW + 1.);
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW + 1.),
        Some("target_not_idle")
    );
    assert!(fake.queued.lock().unwrap().is_empty());
    assert_eq!(
        rig.wake(&sent, Some(true), &fake, NOW + 1.),
        Some("submitted")
    );
    assert_eq!(fake.queued.lock().unwrap().len(), 1);
    assert!(fake.herdr.lock().unwrap().is_empty());
}

#[test]
fn stopped_loaded_and_own_process_threads_leave_the_note_unclaimed_until_a_later_turn() {
    for state in [ThreadState::Idle, ThreadState::Unloaded] {
        for mode in [None, Some(true)] {
            let rig = Rig::new(Provider::Codex);
            if state == ThreadState::Unloaded {
                rig.enroll_process();
            }
            let mut fake = Runner::native().with_pane(Provider::Codex);
            fake.thread = state;
            fake.writer_open = true;
            fake.interrupted = true;
            let sent = rig.send("stopped", NOW);
            assert_eq!(rig.wake(&sent, mode, &fake, NOW), Some("stopped_by_person"));
            assert!(fake.queued.lock().unwrap().is_empty());
            assert!(fake.herdr.lock().unwrap().is_empty());
            assert!(rig.db.has_pending_addressed("target", NOW).unwrap());
            let (claims, hourly): (i64, i64) = rig
                .db
                .with_conn(|conn| {
                    Ok((
                        conn.query_row("SELECT COUNT(*) FROM bridge_herdr_wakes", [], |row| {
                            row.get(0)
                        })?,
                        conn.query_row("SELECT COUNT(*) FROM bridge_auto_wake_times", [], |row| {
                            row.get(0)
                        })?,
                    ))
                })
                .unwrap();
            assert_eq!((claims, hourly), (0, 0));
            rig.db
                .begin_turn(ROOM, &rig.target, "later", None, NOW + 1.)
                .unwrap();
            rig.db
                .finish_turn(ROOM, &rig.target, "later", None, NOW + 2.)
                .unwrap();
            fake.interrupted = false;
            assert_eq!(rig.wake(&sent, mode, &fake, NOW + 2.), Some("submitted"));
            assert_eq!(fake.queued.lock().unwrap().len(), 1);
        }
    }
}

#[test]
fn a_running_turn_takes_precedence_over_an_interrupted_turn_status() {
    let rig = Rig::new(Provider::Codex);
    rig.enroll_process();
    let mut fake = Runner::native().with_pane(Provider::Codex);
    fake.thread = ThreadState::NotIdle;
    fake.interrupted = true;
    let sent = rig.send("busy-after-stop", NOW);
    assert_eq!(
        rig.wake(&sent, None, &fake, NOW),
        Some("no_verified_live_thread")
    );
    assert_eq!(
        rig.wake(&sent, Some(true), &fake, NOW),
        Some("no_verified_live_thread")
    );
    fake.thread = ThreadState::Unloaded;
    fake.writer_open = true;
    rig.db
        .begin_turn(ROOM, &rig.target, "running", None, NOW)
        .unwrap();
    assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("target_not_idle"));
    assert!(fake.queued.lock().unwrap().is_empty());
    assert!(fake.herdr.lock().unwrap().is_empty());
}

#[test]
fn an_unloaded_thread_without_a_live_writer_never_queues_or_falls_back() {
    let rig = Rig::new(Provider::Codex);
    rig.enroll_process();
    let mut fake = Runner::native().with_pane(Provider::Codex);
    fake.thread = ThreadState::Unloaded;
    let sent = rig.send("not-alive", NOW);
    for mode in [None, Some(true)] {
        assert_eq!(
            rig.wake(&sent, mode, &fake, NOW),
            Some("no_verified_live_thread")
        );
    }
    assert_eq!(fake.writer_checked.lock().unwrap().len(), 2);
    assert!(fake.queued.lock().unwrap().is_empty());
    assert!(fake.herdr.lock().unwrap().is_empty());
}

#[test]
fn exactly_two_pointer_texts_are_recognised() {
    use crate::bridge::herdr_wake::wake_id;
    let id = "b1_0123456789abcdef";
    for text in [
        format!("CSR bridge item {id} is pending. Pull it by ID."),
        format!("CSR bridge item {id} is pending. Pull it by ID and answer the sender."),
    ] {
        assert_eq!(wake_id(&text), Some(id));
        assert_eq!(wake_id(&format!("{text} ")), None);
    }
    assert_eq!(
        wake_id(&format!(
            "CSR bridge item {id} is pending. Pull it by ID and do something else."
        )),
        None
    );
}

#[test]
fn dream_and_goal_pointers_keep_the_original_text() {
    let rig = Rig::new(Provider::Codex);
    let fake = Runner::native();
    for (sender, kind) in [
        ("csr-duck-review", ItemKind::Ask),
        ("csr-dream-pane", ItemKind::Ask),
        ("csr-derived-goals", ItemKind::ContextState),
    ] {
        let mut request = rig.request(kind, sender, NOW);
        request.origin.session = sender.into();
        let sent = rig.db.publish(request, None).unwrap();
        assert_eq!(rig.wake(&sent, Some(true), &fake, NOW), Some("submitted"));
        assert_eq!(
            fake.queued.lock().unwrap().last().unwrap().1,
            format!(
                "CSR bridge item {} is pending. Pull it by ID.",
                sent.item.id
            )
        );
    }
}

#[test]
fn reaped_codex_session_can_resume_through_verified_herdr_but_cannot_queue() {
    let rig = Rig::new(Provider::Codex);
    crate::bridge::codex::host::end_session(&rig.db, rig.keep(), "target", NOW + 1.).unwrap();
    let sent = rig.send("reaped", NOW + 2.);
    assert_eq!(sent.recipients, 0);
    let mut fake = Runner::native().with_pane(Provider::Codex);
    assert_eq!(
        rig.wake(&sent, Some(true), &fake, NOW + 2.),
        Some("no_pending_idle_delivery")
    );
    assert!(fake.queued.lock().unwrap().is_empty());
    assert!(fake.herdr.lock().unwrap().is_empty());
    fake.thread = ThreadState::Unreachable;
    assert_eq!(
        rig.wake(&sent, Some(true), &fake, NOW + 2.),
        Some("submitted")
    );
    assert_eq!(fake.typed(), 1);
}

#[test]
fn all_herdr_routes_refuse_drafts_and_unread_prompts_even_when_explicit() {
    for provider in [Provider::Claude, Provider::Agy, Provider::Codex] {
        let rig = Rig::new(provider);
        if provider == Provider::Codex {
            rig.bind_reported_pane();
        }
        let mut fake = Runner::native().with_pane(provider);
        fake.support = Queue::Absent;
        let empty = fake.screen;
        let sent = rig.send("draft", NOW);
        fake.screen = Some(if provider == Provider::Agy {
            "────────────────────\n> my draft\n────────────────────\n? for shortcuts   auto · Orchestrator"
        } else {
            "────────────────────\n❯ my draft\n────────────────────\n"
        });
        for mode in [None, Some(true)] {
            assert_eq!(rig.wake(&sent, mode, &fake, NOW), Some("target_has_draft"));
        }
        fake.screen = None;
        assert_eq!(
            rig.wake(&sent, Some(true), &fake, NOW),
            Some("target_prompt_unread")
        );
        assert_eq!(fake.typed(), 0);
        fake.screen = empty;
        assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("submitted"));
        assert_eq!(fake.typed(), 1);
        assert!(fake.queued.lock().unwrap().is_empty());
    }
}

#[test]
fn shared_wake_path_protects_dreams_and_derived_goal_pushes() {
    let rig = Rig::new(Provider::Claude);
    let mut fake = Runner::native().with_pane(Provider::Claude);
    fake.screen = Some("────────────────────\n❯ my draft\n────────────────────\n");
    for (sender, kind) in [
        ("csr-duck-review", ItemKind::Ask),
        ("csr-derived-goals", ItemKind::ContextState),
    ] {
        let mut request = rig.request(kind, sender, NOW);
        request.origin.session = sender.into();
        let sent = rig.db.publish(request, None).unwrap();
        assert_eq!(
            pane_seat::wake_addressed(rig.keep(), &rig.db, &sent, &fake, NOW),
            "target_has_draft"
        );
    }
    assert_eq!(fake.typed(), 0);
}

#[test]
fn one_wake_per_item_even_with_concurrent_publishers() {
    let rig = Rig::new(Provider::Codex);
    let fake = Runner::native();
    let sent = rig.send("same", NOW);
    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            let db = BridgeStore::open(&rig.keep().join("bridge.db")).unwrap();
            publish_wake(rig.keep(), &db, &sent, None, &fake, NOW)
        });
        let b = scope.spawn(|| {
            let db = BridgeStore::open(&rig.keep().join("bridge.db")).unwrap();
            publish_wake(rig.keep(), &db, &sent, None, &fake, NOW)
        });
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert!(results.contains(&Some("submitted")));
        assert!(results.contains(&Some("already_woken")));
    });
    assert_eq!(fake.queued.lock().unwrap().len(), 1);
    assert_eq!(
        rig.wake(&rig.send("same", NOW), None, &fake, NOW),
        Some("already_published")
    );

    let req = rig.request(ItemKind::Task, "concurrent-publish", NOW);
    std::thread::scope(|scope| {
        let publish = || {
            let db = BridgeStore::open(&rig.keep().join("bridge.db")).unwrap();
            let sent = db.publish(req.clone(), None).unwrap();
            publish_wake(rig.keep(), &db, &sent, None, &fake, NOW)
        };
        let a = scope.spawn(publish);
        let b = scope.spawn(publish);
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert!(results.contains(&Some("submitted")));
        assert!(results.contains(&Some("already_published")));
    });
    assert_eq!(fake.queued.lock().unwrap().len(), 2);
}

#[test]
fn hourly_limit_counts_only_automatic_wakes_and_survives_item_retention() {
    let rig = Rig::new(Provider::Codex);
    let fake = Runner::native();
    assert_eq!(
        rig.wake(&rig.send("explicit-first", NOW), Some(true), &fake, NOW),
        Some("submitted")
    );
    for idx in 0..6 {
        let sent = rig.send(&format!("auto-{idx}"), NOW);
        assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("submitted"));
    }
    let sent = rig.send("seventh", NOW);
    assert_eq!(rig.wake(&sent, None, &fake, NOW), Some("hourly_wake_limit"));
    assert_eq!(rig.wake(&sent, Some(true), &fake, NOW), Some("submitted"));
    let other = Origin {
        session: "other".into(),
        ..rig.target.clone()
    };
    explicit_join(&rig.db, ROOM, &other, None, NOW).unwrap();
    let mut request = rig.request(ItemKind::Ask, "other-recipient", NOW);
    request.to = Some(other.session);
    let other_item = rig.db.publish(request, None).unwrap();
    assert_eq!(rig.wake(&other_item, None, &fake, NOW), Some("submitted"));
    rig.db
        .with_conn(|conn| {
            conn.execute("DELETE FROM bridge_items WHERE id != ?1", [&sent.item.id])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        rig.wake(&rig.send("after-retention", NOW), None, &fake, NOW),
        Some("hourly_wake_limit")
    );
    let later = NOW + 3600.;
    rig.db.touch_session("target", None, None, later).unwrap();
    assert_eq!(
        rig.wake(&rig.send("after-hour", later), None, &fake, later),
        Some("submitted")
    );
    assert_eq!(fake.queued.lock().unwrap().len(), 10);
}

#[test]
fn mcp_publish_returns_the_wake_result() {
    let rig = Rig::new(Provider::Codex);
    let now = crate::bridge::store::now_secs();
    rig.db.touch_session("sender", None, None, now).unwrap();
    rig.db.touch_session("target", None, None, now).unwrap();
    let caller = scope::BoundCaller {
        room: ROOM.into(),
        origin: rig.sender.clone(),
    };
    let params = serde_json::from_value(json!({
        "kind":"ask", "summary":"ask", "to":"target"
    }))
    .unwrap();
    let reply = crate::mcp::bridge::publish(rig.keep(), &rig.db, caller, params).unwrap();
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["wake"], "no_verified_target");
}

#[test]
fn mcp_publish_with_explicit_false_omits_the_wake_field() {
    let rig = Rig::new(Provider::Codex);
    let now = crate::bridge::store::now_secs();
    rig.db.touch_session("sender", None, None, now).unwrap();
    rig.db.touch_session("target", None, None, now).unwrap();
    let caller = scope::BoundCaller {
        room: ROOM.into(),
        origin: rig.sender.clone(),
    };
    let params = serde_json::from_value(json!({
        "kind":"ask", "summary":"ask", "to":"target", "wake":false
    }))
    .unwrap();
    let reply = crate::mcp::bridge::publish(rig.keep(), &rig.db, caller, params).unwrap();
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert!(reply.get("wake").is_none());
}

#[test]
fn native_delivery_is_terminal_independent_and_unavailable_routes_stay_pending() {
    let now = NOW;
    let codex = Rig::new(Provider::Codex);
    let runner = Runner::native();
    assert!(runner.sockets().is_empty());
    let note = codex.send("plain-terminal", now);
    assert_eq!(
        codex.wake(&note, Some(true), &runner, now),
        Some("submitted")
    );
    assert!(runner.herdr.lock().unwrap().is_empty());
    assert_eq!(runner.queued.lock().unwrap().len(), 1);
    // Transport acceptance is not an acknowledgement, nor a reason to queue twice.
    assert!(codex.db.has_pending_addressed("target", now + 1.).unwrap());
    assert_ne!(
        codex.wake(&note, Some(true), &runner, now + 1.),
        Some("submitted")
    );
    assert_eq!(runner.queued.lock().unwrap().len(), 1);
    let agy = Rig::new(Provider::Agy);
    let other = Runner::native();
    let held = agy.send("no-host", now);
    assert_eq!(
        agy.wake(&held, Some(true), &other, now),
        Some("no_verified_target")
    );
    assert!(other.queued.lock().unwrap().is_empty());
    assert!(agy.db.has_pending_addressed("target", now + 1.).unwrap());
}

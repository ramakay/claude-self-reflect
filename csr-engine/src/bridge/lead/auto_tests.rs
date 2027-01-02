use super::*;
use serde_json::json;

struct Room {
    _home: tempfile::TempDir,
    keep: PathBuf,
    key: String,
    db: BridgeStore,
    now: f64,
    lead: Origin,
}

impl Room {
    fn new() -> Self {
        Self::new_at(store::now_secs())
    }

    fn new_at(now: f64) -> Self {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let (key, worktree) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        )
        .unwrap();
        let keep = home.path().join(".claude-self-reflect/csr-companion");
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let lead = Origin {
            provider: Provider::Claude,
            session: uuid::Uuid::new_v4().to_string(),
            worktree,
        };
        store::explicit_join(&db, &key, &lead, None, now).unwrap();
        db.note_verified_human(&lead.session, store::Mode::Interactive, true, now)
            .unwrap();
        fs::create_dir_all(keep.join("usage")).unwrap();
        fs::write(
            keep.join("usage").join(format!("{}.json", lead.session)),
            json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
        )
        .unwrap();
        observe_model(&db, &lead, Some("claude-opus-5-5")).unwrap();
        let mut state = new_record(lead.clone(), now);
        state.room.clone_from(&key);
        save(&keep, &key, &state).unwrap();
        let room = Self {
            _home: home,
            keep,
            key,
            db,
            now,
            lead,
        };
        room.config("auto_handoff = true\n");
        room.budgets(18., 61., 49.);
        room
    }

    fn config(&self, defaults: &str) {
        let cfg = include_str!("../../../tests/fixtures/bridge/lead.toml");
        fs::write(
            self.keep.join("bridge.toml"),
            cfg.replace("[defaults]\n", &format!("[defaults]\n{defaults}")),
        )
        .unwrap();
    }

    fn peer(&self, provider: Provider, live: bool) -> Origin {
        let process = scope::proc_info(std::process::id()).unwrap();
        let peer = Origin {
            provider,
            session: uuid::Uuid::new_v4().to_string(),
            worktree: self.lead.worktree.clone(),
        };
        store::explicit_join(
            &self.db,
            &self.key,
            &peer,
            live.then_some((process.pid, process.started_at_us)),
            self.now,
        )
        .unwrap();
        self.db
            .note_verified_human(&peer.session, store::Mode::Interactive, true, self.now)
            .unwrap();
        let model = match provider {
            Provider::Pi => {
                unreachable!("Pi is independent and has no routed lane or provider hook")
            }
            Provider::Claude => "claude-opus-5-5",
            Provider::Codex => "gpt-6.2-astra",
            Provider::Agy => "gemini-4-neon-high",
        };
        if provider == Provider::Claude {
            fs::create_dir_all(self.keep.join("usage")).unwrap();
            fs::write(
                self.keep
                    .join("usage")
                    .join(format!("{}.json", peer.session)),
                json!({"at": self.now, "model": {"id": model}}).to_string(),
            )
            .unwrap();
        }
        observe_model(&self.db, &peer, Some(model)).unwrap();
        peer
    }

    fn budgets(&self, claude: f64, codex: f64, agy: f64) {
        self.budgets_at(claude, codex, agy, self.now);
    }

    fn budgets_at(&self, claude: f64, codex: f64, agy: f64, at: f64) {
        let resets = at + 86400.;
        fs::write(
            self.keep.join("usage-history.jsonl"),
            json!({"kind":"seven_day","at":at,"used":100.-claude,"resets":resets}).to_string(),
        )
        .unwrap();
        fs::write(
            self.keep.join("agy-usage.json"),
            json!({"at":at,"groups":[
                {"name":"Gemini Models","buckets":[{"window":"weekly","left":agy/100.,"resets":resets}]},
                {"name":"Codex","buckets":[{"window":"weekly","left":codex/100.,"resets":resets}]}
            ]})
            .to_string(),
        )
        .unwrap();
    }

    fn tick(&self, elapsed: f64) {
        poll(
            &self.keep,
            &self._home.path().join("projects"),
            self.now + elapsed,
        );
    }

    fn items(&self, kind: ItemKind) -> Vec<String> {
        self.db
            .room_snapshot(&self.key, None, 20, self.now + 300.)
            .unwrap()
            .items
            .into_iter()
            .filter(|r| r.item.kind == kind)
            .map(|r| r.item.summary)
            .collect()
    }

    fn state(&self) -> RoomLead {
        record(&self.keep, &self.key).unwrap().unwrap()
    }

    fn worker(&self, origin: &Origin) -> Run {
        let id = uuid::Uuid::new_v4().to_string();
        let run: Run = serde_json::from_value(json!({
            "id": id, "room": self.key, "lead": self.lead, "worktree": self.lead.worktree,
            "directory": self._home.path().join(&id), "lane": "fixture", "provider": "agy",
            "label": "fixture", "model": "neon", "created": self.now, "task_key": "test",
            "conversation": origin.session, "pid": 0, "start": 0,
            "argv": "", "state": "waiting on lead", "detail": "", "last_item": "", "grants": [],
            "before": [], "after": [], "attempt": 0
        }))
        .unwrap();
        register_run(&self.keep, &run).unwrap();
        run
    }
}

const FACTORY_CHALLENGE_AT: f64 = 45. * 60.;

struct FactoryWorker(std::process::Child);

impl FactoryWorker {
    fn start(room: &Room) -> (Self, Run) {
        let child = Self(
            std::process::Command::new("/bin/sleep")
                .arg("60")
                .spawn()
                .unwrap(),
        );
        let process = scope::proc_info(child.0.id()).unwrap();
        let worker = room.peer(Provider::Agy, false);
        let mut run = room.worker(&worker);
        run.pid = process.pid;
        run.start = process.started_at_us;
        run.state = "running".into();
        run_state::save(&room.keep, &run).unwrap();
        assert!(run_state::alive(&run));
        (child, run)
    }
}

impl Drop for FactoryWorker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn join_factory_incumbent(room: &Room, lead: &Origin) {
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
}

fn typing_peer(room: &Room, provider: Provider, at: f64) -> Origin {
    let peer = room.peer(provider, true);
    room.db
        .touch_session(&peer.session, None, None, at)
        .unwrap();
    crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &peer,
        store::Mode::Interactive,
        at,
        |_| true,
    );
    room.db
        .note_verified_human(&peer.session, store::Mode::Interactive, true, at)
        .unwrap();
    assert!(
        room.db.human_window(&room.key).unwrap() == Some((peer.session.clone(), at)),
        "room leadership"
    );
    peer
}

fn challenge_unattended_factory(room: &Room, lead: &Origin) -> Origin {
    join_factory_incumbent(room, lead);
    room.budgets(85., 61., 49.);
    let at = room.now + FACTORY_CHALLENGE_AT;
    // A recent heartbeat isolates the unattended filter from the idle filter.
    room.db
        .touch_session(&lead.session, None, None, at - 60.)
        .unwrap();
    let peer = typing_peer(room, Provider::Claude, at);
    room.tick(FACTORY_CHALLENGE_AT);
    peer
}

fn set_factory_cache_class(room: &Room, field: &str, expected: lease::CacheClass) {
    let project = room._home.path().join(".claude/projects/fixture");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join(format!("{}.jsonl", room.lead.session)),
        json!({
            "type": "assistant",
            "message": {"usage": {"cache_creation": {(field): 100}}}
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        lease::claude_cache_class(&room.keep, &room.lead.session),
        expected
    );
}

const COLD_FACTORY_SECS: f64 = 3_660.;

fn cold_factory_codex_challenge(room: &Room, claude_quota: f64) -> Origin {
    join_factory_incumbent(room, &room.lead);
    set_factory_cache_class(
        room,
        "ephemeral_1h_input_tokens",
        lease::CacheClass::OneHour,
    );
    let at = room.now + COLD_FACTORY_SECS;
    room.budgets_at(claude_quota, 95., 49., at);
    let peer = typing_peer(room, Provider::Codex, at);
    room.tick(COLD_FACTORY_SECS);
    peer
}

#[test]
fn an_unattended_live_lead_keeps_the_seat_without_a_live_run() {
    let room = Room::new();
    let term = room.state().term;
    let _peer = challenge_unattended_factory(&room, &room.lead);
    assert!(room.state().lead == room.lead, "room leadership");
    assert_eq!(room.state().term, term);
}

#[test]
fn an_exited_or_reused_run_pid_does_not_cost_a_live_lead_the_seat() {
    for reused in [false, true] {
        let room = Room::new();
        let (child, mut run) = FactoryWorker::start(&room);
        let _live_process = if reused {
            run.start += 1;
            Some(child)
        } else {
            drop(child);
            None
        };
        // Waiting runs can count as in progress without a matching process.
        run.state = "waiting on lead".into();
        run_state::save(&room.keep, &run).unwrap();
        assert!(!run_state::alive(&run));
        let _peer = challenge_unattended_factory(&room, &room.lead);
        assert!(room.state().lead == room.lead, "room leadership");
    }
}

#[test]
fn factory_hold_kill_switch_does_not_move_a_live_lead() {
    const SWITCH: &str = "CSR_NO_FACTORY_LEAD_HOLD";
    if std::env::var(SWITCH).as_deref() == Ok("1") {
        let room = Room::new();
        let (_child, _run) = FactoryWorker::start(&room);
        let _peer = challenge_unattended_factory(&room, &room.lead);
        assert!(room.state().lead == room.lead, "room leadership");

        let room = Room::new();
        let (_child, _run) = FactoryWorker::start(&room);
        let _peer = cold_factory_codex_challenge(&room, 40.);
        assert!(room.state().lead == room.lead, "room leadership");
        return;
    }

    // Exercise the real environment switch in isolation from parallel elections.
    let test = concat!(
        module_path!(),
        "::factory_hold_kill_switch_does_not_move_a_live_lead"
    );
    let test = test.split_once("::").unwrap().1;
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(SWITCH, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "isolated election test did not pass"
    );
}

#[test]
fn a_live_lead_keeps_the_seat_beside_a_run_from_the_previous_lead() {
    let room = Room::new();
    let (_child, run) = FactoryWorker::start(&room);
    let incumbent = room.peer(Provider::Claude, true);
    let mut state = room.state();
    state.launchers.insert(run.id.clone(), state.lead.clone());
    state.previous.push(state.lead.session.clone());
    state.lead = incumbent.clone();
    save(&room.keep, &room.key, &state).unwrap();
    let routed_run = run_state::read(&room.keep, &run.id).unwrap();
    assert!(routed_run.lead == incumbent, "room leadership");
    assert!(
        launcher(&room.keep, &routed_run) == room.lead,
        "room leadership"
    );

    let _peer = challenge_unattended_factory(&room, &incumbent);
    assert!(room.state().lead == incumbent, "room leadership");
}

#[test]
fn a_live_lead_keeps_the_seat_while_its_handoff_is_unread_and_work_waits() {
    let room = Room::new();
    join_factory_incumbent(&room, &room.lead);
    room.budgets(85., 85., 49.);
    let _codex = room.peer(Provider::Codex, true);
    // Mark current lead's handoff as pending (unpicked) and add a live worker (waiting work).
    let mut state = room.state();
    state.pending = true;
    save(&room.keep, &room.key, &state).unwrap();
    let agy_worker = room.peer(Provider::Agy, true);
    let _run = room.worker(&agy_worker);

    for elapsed in [300., 601., 3_600.] {
        room.tick(elapsed);
        assert_eq!(room.state().lead, room.lead);
        assert!(
            room.state().pending,
            "the hand-off waits for the next prompt"
        );
    }
    assert!(crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .is_none());
}

/// Hand-off vehicle: the live lead switched to a model that cannot lead, so the monitor moves
/// the seat while both windows stay open.
fn retire_lead_model(room: &Room, at: f64) {
    observe_model(&room.db, &room.lead, Some("claude-sonnet-5-5")).unwrap();
    fs::write(
        room.keep
            .join("usage")
            .join(format!("{}.json", room.lead.session)),
        json!({"at": at, "model": {"id": "claude-sonnet-5-5"}}).to_string(),
    )
    .unwrap();
}

#[path = "sticky_seat_tests.rs"]
mod sticky_seat_tests;

#[path = "term_71_tests.rs"]
mod term_71_tests;

#[path = "t4_active_tests.rs"]
mod t4_active_tests;

#[test]
fn two_claude_sessions_auto_handoff_names_both_by_pane_name_and_short_id() {
    let room = Room::new();
    let sessions_dir = room._home.path().join(".claude/sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    let challenger = room.peer(Provider::Claude, true);
    fs::write(
        sessions_dir.join("1001.json"),
        json!({"sessionId": room.lead.session, "name": "csr-engine-3b"}).to_string(),
    )
    .unwrap();
    fs::write(
        sessions_dir.join("1002.json"),
        json!({"sessionId": challenger.session, "name": "csr-engine-7c"}).to_string(),
    )
    .unwrap();

    let later = room.now + 510. * 60.;
    room.db
        .note_verified_human(&challenger.session, store::Mode::Interactive, true, later)
        .unwrap();
    room.db
        .touch_session(&challenger.session, None, None, later)
        .unwrap();
    let resets = later + 86400.;
    fs::write(
        room.keep.join("usage-history.jsonl"),
        json!({"kind": "seven_day", "at": later, "used": 54.0, "resets": resets}).to_string(),
    )
    .unwrap();
    fs::write(
        room.keep.join("agy-usage.json"),
        json!({"at": later, "groups": [
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.10, "resets": resets}]},
            {"name": "Codex", "buckets": [{"window": "weekly", "left": 0.10, "resets": resets}]}
        ]})
        .to_string(),
    )
    .unwrap();

    retire_lead_model(&room, later);
    room.tick(510. * 60.);
    assert_eq!(room.state().lead, challenger);
    let decisions: Vec<String> = room
        .db
        .room_snapshot(&room.key, None, 20, later + 60.)
        .unwrap()
        .items
        .into_iter()
        .filter(|r| r.item.kind == ItemKind::Decision)
        .map(|r| r.item.summary)
        .collect();
    assert_eq!(decisions.len(), 1);
    let msg = &decisions[0];
    let old_sid8 = crate::bridge::item::short_sid(&room.lead.session);
    let new_sid8 = crate::bridge::item::short_sid(&challenger.session);
    assert!(
        msg.contains(&format!("csr-engine-3b (Claude, {old_sid8}, 46% left)")),
        "missing old session name/id/quota: {msg}"
    );
    assert!(
        msg.contains(&format!("csr-engine-7c (Claude, {new_sid8}, 46% left)")),
        "missing new session name/id/quota: {msg}"
    );
    assert!(
        msg.contains("csr-engine-3b now observes"),
        "missing observer pane name: {msg}"
    );
    assert!(
        !msg.contains("from Claude (") && !msg.contains("to Claude ("),
        "still uses bare provider name: {msg}"
    );
    assert!(
        msg.contains("csr-engine-3b is not eligible to lead"),
        "missing plain-English reason naming sessions: {msg}"
    );
    assert!(msg.len() <= crate::bridge::MAX_SUMMARY_BYTES, "{msg}");
}

#[test]
fn prompt_submit_handoff_tells_winner_and_loser_in_you_words() {
    let room = Room::new();
    let sessions_dir = room._home.path().join(".claude/sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    let challenger = room.peer(Provider::Claude, true);
    fs::write(
        sessions_dir.join("1001.json"),
        json!({"sessionId": room.lead.session, "name": "csr-engine-3b"}).to_string(),
    )
    .unwrap();
    fs::write(
        sessions_dir.join("1002.json"),
        json!({"sessionId": challenger.session, "name": "csr-engine-7c"}).to_string(),
    )
    .unwrap();

    // Both sessions have already received their initial room brief.
    room.db.mark_briefed(&room.lead.session, room.now).unwrap();
    room.db.mark_briefed(&challenger.session, room.now).unwrap();

    let later = room.now + 510. * 60.;
    room.db
        .note_verified_human(&challenger.session, store::Mode::Interactive, true, later)
        .unwrap();
    room.db
        .touch_session(&challenger.session, None, None, later)
        .unwrap();
    let resets = later + 86400.;
    fs::write(
        room.keep.join("usage-history.jsonl"),
        json!({"kind": "seven_day", "at": later, "used": 54.0, "resets": resets}).to_string(),
    )
    .unwrap();
    fs::write(
        room.keep.join("agy-usage.json"),
        json!({"at": later, "groups": [
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.10, "resets": resets}]},
            {"name": "Codex", "buckets": [{"window": "weekly", "left": 0.10, "resets": resets}]}
        ]})
        .to_string(),
    )
    .unwrap();

    retire_lead_model(&room, later);
    room.tick(510. * 60.);
    assert_eq!(room.state().lead, challenger);

    let mut winner_out = Vec::new();
    assert!(crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &challenger,
        store::Mode::Interactive,
        later + 10.,
        |block| {
            winner_out.push(block.to_owned());
            true
        }
    ));
    assert_eq!(winner_out.len(), 1);
    let win_first = winner_out[0].lines().next().unwrap_or("");
    assert!(
        win_first.starts_with("You are now the lead of this room (term 1, since ")
            && win_first.contains("): csr-engine-3b is not eligible to lead"),
        "winner handoff must address the winner in 'you' words: {winner_out:?}"
    );
    assert!(winner_out[0].trim_end().ends_with("[[CSR:BRIDGE]]"));
    // Second prompt does not repeat the hand-off.
    assert!(!crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &challenger,
        store::Mode::Interactive,
        later + 20.,
        |_| true
    ));

    let mut loser_out = Vec::new();
    let delivered_loser = crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &room.lead,
        store::Mode::Interactive,
        later + 15.,
        |block| {
            loser_out.push(block.to_owned());
            true
        },
    );
    assert!(
        delivered_loser && loser_out.len() == 1,
        "loser must receive a UserPromptSubmit notice: {loser_out:?}"
    );
    let new_sid8 = crate::bridge::item::short_sid(&challenger.session);
    assert!(
        loser_out[0].contains(&format!(
            "You no longer lead this room: csr-engine-7c ({new_sid8}) leads since "
        )),
        "loser notice must say 'You no longer lead this room': {loser_out:?}"
    );
    assert!(loser_out[0].trim_end().ends_with("[[CSR:BRIDGE]]"));
    // Second prompt does not repeat the demotion notice.
    assert!(!crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &room.lead,
        store::Mode::Interactive,
        later + 25.,
        |_| true
    ));

    // Broadcast item stays room-neutral.
    let decisions: Vec<String> = room
        .db
        .room_snapshot(&room.key, None, 20, later + 60.)
        .unwrap()
        .items
        .into_iter()
        .filter(|r| r.item.kind == ItemKind::Decision)
        .map(|r| r.item.summary)
        .collect();
    assert_eq!(decisions.len(), 1);
    assert!(
        decisions[0].starts_with("lead moved from "),
        "{}",
        decisions[0]
    );
}

#[test]
fn failed_flush_consumes_winner_claim_and_retries_loser_notice_on_next_prompt() {
    let room = Room::new();
    let sessions_dir = room._home.path().join(".claude/sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    let challenger = room.peer(Provider::Claude, true);
    fs::write(
        sessions_dir.join("1001.json"),
        json!({"sessionId": room.lead.session, "name": "csr-engine-3b"}).to_string(),
    )
    .unwrap();
    fs::write(
        sessions_dir.join("1002.json"),
        json!({"sessionId": challenger.session, "name": "csr-engine-7c"}).to_string(),
    )
    .unwrap();

    let later = room.now + 510. * 60.;
    room.db
        .note_verified_human(&challenger.session, store::Mode::Interactive, true, later)
        .unwrap();
    room.db
        .touch_session(&challenger.session, None, None, later)
        .unwrap();
    let resets = later + 86400.;
    fs::write(
        room.keep.join("usage-history.jsonl"),
        json!({"kind": "seven_day", "at": later, "used": 54.0, "resets": resets}).to_string(),
    )
    .unwrap();
    fs::write(
        room.keep.join("agy-usage.json"),
        json!({"at": later, "groups": [
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.10, "resets": resets}]},
            {"name": "Codex", "buckets": [{"window": "weekly", "left": 0.10, "resets": resets}]}
        ]})
        .to_string(),
    )
    .unwrap();

    retire_lead_model(&room, later);
    room.tick(510. * 60.);
    assert_eq!(room.state().lead, challenger);
    assert!(room.state().pending);

    // The winner's term is claimed before output. A failed flush does not mark it briefed.
    let mut attempted = Vec::new();
    let winner_ok = crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &challenger,
        store::Mode::Interactive,
        later + 10.,
        |block| {
            attempted.push(block.to_owned());
            false
        },
    );
    assert!(!winner_ok);
    assert_eq!(attempted.len(), 1);
    assert!(attempted[0].starts_with("You are now the lead of this room (term 1, since "));
    assert!(!room.state().pending);
    assert!(
        !room.db.briefed(&challenger.session).unwrap(),
        "failed winner flush must leave briefed=false"
    );

    assert!(!inject(&room.keep, &room.key, &challenger, |_| panic!(
        "claimed winner handoff replayed"
    )));

    // A demotion must acquire the same recipient lock and room claim as a winner handoff.
    let recipient = recipient_delivery_lock(&room.keep, &room.lead.session)
        .unwrap()
        .unwrap();
    let try_locked = || {
        assert!(!inject(&room.keep, &room.key, &room.lead, |_| panic!(
            "demotion written without its claim"
        )));
        assert_eq!(room.state().demoted_notices.len(), 1);
    };
    try_locked();
    recipient.unlock().unwrap();
    let guard = room_lock(&room.keep, &room.key, false).unwrap();
    try_locked();
    guard.unlock().unwrap();

    // Loser failed flush must not consume its demotion notice or mark briefed.
    let loser_ok = crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &room.lead,
        store::Mode::Interactive,
        later + 30.,
        |_| false,
    );
    assert!(!loser_ok);
    assert!(
        !room.state().demoted_notices.is_empty(),
        "failed loser flush must preserve demoted notice"
    );
    assert!(!room.db.briefed(&room.lead.session).unwrap());

    // Next prompt with flush=true delivers loser notice and clears it. A prompt that reads the
    // claim busy (a lock copy in a forked child, see `next_hook`) prints the room brief alone and
    // leaves the notice for the next prompt; a second busy prompt then writes nothing.
    let notice = "You no longer lead this room: csr-engine-7c ";
    let mut loser_out: Vec<String> = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    while !loser_out.iter().any(|b| b.contains(notice)) && std::time::Instant::now() < deadline {
        crate::bridge::brief::deliver_once(
            &room.keep,
            &room.db,
            &room.key,
            &room.lead,
            store::Mode::Interactive,
            later + 40.,
            |block| {
                loser_out.push(block.to_owned());
                true
            },
        );
        if !loser_out.iter().any(|b| b.contains(notice)) {
            assert!(!room.state().demoted_notices.is_empty(), "notice lost");
        }
    }
    let shown: usize = loser_out.iter().map(|b| b.matches(notice).count()).sum();
    assert_eq!(shown, 1, "loser notice must show exactly once");
    assert!(loser_out.last().unwrap().contains(notice));
    assert!(room.state().demoted_notices.is_empty());
    assert!(room.db.briefed(&room.lead.session).unwrap());
    // The prompt after delivery does not replay the notice.
    assert!(!crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &room.lead,
        store::Mode::Interactive,
        later + 50.,
        |_| panic!("loser notice replayed"),
    ));

    // Clearing is keyed by (term, provider, session): a concurrent term change is preserved.
    let mut state = room.state();
    state.term = 5;
    state.pending = true;
    state.handoff = "Term 5 handoff\n[[CSR:BRIDGE]]".into();
    save(&room.keep, &room.key, &state).unwrap();
    let hook = |w: &std::cell::Cell<bool>| {
        inject(&room.keep, &room.key, &challenger, |_| {
            w.set(true);
            let mut newer = room.state();
            newer.term = 6;
            newer.pending = true;
            save(&room.keep, &room.key, &newer).unwrap();
            true
        })
    };
    assert!(super::review_tests::next_hook(hook, |sent| *sent));
    let after = room.state();
    assert_eq!(after.term, 6);
    assert!(
        after.pending,
        "clearing term 5 must not clear term 6's pending flag"
    );
}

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

#[test]
fn a_gone_lead_gets_one_successor_and_public_history_stays_available() {
    let room = Room::new();
    room.budgets(80., 61., 49.);
    let successor = room.peer(Provider::Codex, true);
    room.peer(Provider::Agy, false);
    let task = room
        .db
        .publish(
            PublishRequest {
                room: room.key.clone(),
                origin: room.lead.clone(),
                kind: ItemKind::Task,
                summary: "Resume the open verification".into(),
                data: json!({"task":"verify-candidate","status":"awaiting-owner"}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "open-candidate-check".into(),
                caused_by: None,
                observed_at: room.now,
                ttl_secs: None,
            },
            Some(&room.keep),
        )
        .unwrap();
    room.db
        .mark_session_left(&room.lead.session, room.now + 1.)
        .unwrap();
    room.tick(61.);
    assert_eq!(room.state().lead, successor);
    assert_eq!(room.items(ItemKind::Decision).len(), 1);
    room.db
        .publish(
            PublishRequest {
                room: room.key.clone(),
                origin: successor.clone(),
                kind: ItemKind::Ask,
                summary: "Pick up the addressed release check".into(),
                data: json!({}),
                to: Some(room.lead.session.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "addressed-waiting-release".into(),
                caused_by: None,
                observed_at: room.now + 75.,
                ttl_secs: None,
            },
            Some(&room.keep),
        )
        .unwrap();
    room.tick(122.);
    assert_eq!(room.state().lead, successor);
    let term = room.state().term;
    let pulled = room
        .db
        .pull_item(
            &successor.session,
            &room.key,
            &task.item.id,
            0,
            room.now + 123.,
        )
        .unwrap();
    assert_eq!(pulled.unwrap().0.id, task.item.id);
    store::explicit_join(&room.db, &room.key, &room.lead, None, room.now + 124.).unwrap();
    assert!(!resume_interactive(&room.keep, &room.db, &room.key, &room.lead).unwrap());
    room.tick(183.);
    assert_eq!(room.state().lead, successor);
    assert_eq!(room.state().term, term);
    assert_eq!(room.items(ItemKind::Decision).len(), 1);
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
fn factory_t4_does_not_challenge_an_idle_lead_when_a_claude_peer_types() {
    let held = [
        (
            "ephemeral_5m_input_tokens",
            lease::CacheClass::FiveMin,
            1_200.,
        ),
        (
            "ephemeral_1h_input_tokens",
            lease::CacheClass::OneHour,
            COLD_FACTORY_SECS,
        ),
    ]
    .map(|(field, class, quiet_secs)| {
        let room = Room::new();
        let (_child, _run) = FactoryWorker::start(&room);
        join_factory_incumbent(&room, &room.lead);
        set_factory_cache_class(&room, field, class);
        let at = room.now + quiet_secs;
        room.budgets_at(85., 61., 49., at);
        let peer = typing_peer(&room, Provider::Claude, at);
        // A higher capability rung makes the peer win the old election on either cache class.
        fs::write(
            room.keep
                .join("usage")
                .join(format!("{}.json", peer.session)),
            json!({"at": at, "model": {"id": "claude-fable-5-2"}}).to_string(),
        )
        .unwrap();
        room.tick(quiet_secs);
        room.state().lead == room.lead
    });
    assert!(held == [true, true], "room leadership");
}

#[test]
fn factory_t4_does_not_challenge_an_idle_lead_when_a_higher_quota_codex_peer_types() {
    let room = Room::new();
    let (_child, _run) = FactoryWorker::start(&room);
    cold_factory_codex_challenge(&room, 40.);
    assert!(room.state().lead == room.lead, "room leadership");
}

#[test]
fn factory_t4_hold_still_yields_when_lead_quota_is_under_the_margin() {
    let room = Room::new();
    let (_child, _run) = FactoryWorker::start(&room);
    let peer = cold_factory_codex_challenge(&room, 18.);
    assert!(room.state().lead == peer, "room leadership");
    let transfer = crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .unwrap();
    assert!(transfer.how == "quota", "room leadership");
}

#[test]
fn factory_hold_keeps_live_launcher_when_owner_prompts_elsewhere() {
    let room = Room::new();
    let (_child, _run) = FactoryWorker::start(&room);
    let term = room.state().term;
    let peer = challenge_unattended_factory(&room, &room.lead);
    let state = room.state();
    assert!(state.lead != peer, "room leadership");
    assert!(state.lead == room.lead, "room leadership");
    assert_eq!(state.term, term);
}

#[test]
fn factory_hold_yields_without_a_live_run() {
    let room = Room::new();
    let peer = challenge_unattended_factory(&room, &room.lead);
    assert!(room.state().lead == peer, "room leadership");
    let transfer = crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .unwrap();
    assert!(transfer.reason.contains("unattended 45 min"));
}

#[test]
fn factory_hold_ignores_exited_and_reused_run_pids() {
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
        let peer = challenge_unattended_factory(&room, &room.lead);
        assert!(room.state().lead == peer, "room leadership");
    }
}

#[test]
fn factory_hold_keeps_a_twenty_minute_idle_launcher_eligible() {
    let room = Room::new();
    let (_child, _run) = FactoryWorker::start(&room);
    join_factory_incumbent(&room, &room.lead);
    room.db
        .begin_turn(&room.key, &room.lead, "last-turn", None, room.now - 5.)
        .unwrap();
    room.db
        .finish_turn(&room.key, &room.lead, "last-turn", None, room.now)
        .unwrap();
    let candidates = candidates::gather(
        &room.keep,
        &room.db,
        &room.key,
        None,
        &policy::Policy::default(),
        &candidates::GatherOpts {
            now: room.now + 20. * 60.,
            automatic: true,
            include_incumbent: true,
            ..Default::default()
        },
    )
    .unwrap();
    let lead = candidates
        .iter()
        .find(|c| c.origin.as_ref() == Some(&room.lead))
        .unwrap();
    assert!(lead.filters == election::Filters::ok(), "room leadership");
}

#[test]
fn factory_hold_kill_switch_restores_the_transfer() {
    const SWITCH: &str = "CSR_NO_FACTORY_LEAD_HOLD";
    if std::env::var(SWITCH).as_deref() == Ok("1") {
        let room = Room::new();
        let (_child, _run) = FactoryWorker::start(&room);
        let peer = challenge_unattended_factory(&room, &room.lead);
        assert!(room.state().lead == peer, "room leadership");

        let room = Room::new();
        let (_child, _run) = FactoryWorker::start(&room);
        let peer = cold_factory_codex_challenge(&room, 40.);
        assert!(room.state().lead == peer, "room leadership");
        let transfer = crate::bridge::store_lead::latest(&room.db, &room.key)
            .unwrap()
            .unwrap();
        assert!(transfer.how == "election", "room leadership");
        assert!(transfer.reason.contains("idle 61 min"));
        return;
    }

    // Exercise the real environment switch in isolation from parallel elections.
    let test = concat!(
        module_path!(),
        "::factory_hold_kill_switch_restores_the_transfer"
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
fn factory_hold_ignores_a_live_run_from_the_previous_lead() {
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

    let peer = challenge_unattended_factory(&room, &incumbent);
    assert!(room.state().lead == peer, "room leadership");
}

#[test]
fn monitor_recovers_only_a_fresh_exact_interactive_turn() {
    let room = Room::new();
    let mut state = room.state();
    state.lead = room.peer(Provider::Codex, true);
    state.mode = Some(store::Mode::Interactive);
    state.ended = true;
    state.term = 28;
    state.ended_at = Some(room.now + 2.);
    save(&room.keep, &room.key, &state).unwrap();
    let recover =
        |at| super::reopen_interactive(&room.keep, &room.db, &room.key, &state, Some(at)).unwrap();
    let turn = |sid: &str, key: &str, at: f64, end: Option<f64>| {
        room.db
            .with_conn(|c| {
                c.execute(
                    "INSERT INTO bridge_turns
                 (room, session, provider, key, started_at, updated_at, ended_at)
                 VALUES (?1, ?2, 'codex', ?3, ?4, ?4, ?5)",
                    rusqlite::params![room.key, sid, key, at, end],
                )?;
                Ok(())
            })
            .unwrap();
    };
    let sid = &state.lead.session;
    turn(
        &room.peer(Provider::Codex, true).session,
        "other",
        room.now,
        None,
    );
    assert!(!recover(room.now));
    turn(sid, "old", room.now, None);
    assert!(!recover(room.now + 3.));
    assert!(!recover(room.now + 180.));
    turn(sid, "done", room.now + 1., Some(room.now + 1.));
    assert!(!recover(room.now + 2.));
    turn(sid, "current", room.now + 3., Some(room.now + 3.));
    assert!(!recover(room.now + 180.));
    let mut changed = room.state();
    changed.term += 1;
    save(&room.keep, &room.key, &changed).unwrap();
    assert!(!recover(room.now + 4.));
    changed.mode = Some(store::Mode::Headless);
    changed.term = state.term;
    save(&room.keep, &room.key, &changed).unwrap();
    assert!(!recover(room.now + 4.));
    save(&room.keep, &room.key, &state).unwrap();
    room.tick(5.);
    assert!(!room.state().ended);
    assert_eq!(room.state().term, 28);
    assert!(room.state().ended_at.is_none());
    assert!(!recover(room.now + 6.));
    let mut legacy = room.state();
    legacy.mode = None;
    legacy.ended = true;
    save(&room.keep, &room.key, &legacy).unwrap();
    assert!(!recover(room.now + 7.));
    turn(sid, "fresh", room.now + 8., None);
    assert!(recover(room.now + 9.));
}

#[test]
fn resumed_interactive_lead_reopens_its_current_term() {
    let room = Room::new();
    let mut state = room.state();
    state.mode = Some(store::Mode::Interactive);
    state.ended = true;
    state.term = 9;
    save(&room.keep, &room.key, &state).unwrap();
    assert!(resume_interactive(&room.keep, &room.db, &room.key, &room.lead).unwrap());
    assert_eq!(room.state().term, 9);
    assert!(!room.state().ended);
    assert!(room.state().mode == Some(store::Mode::Interactive));
}

#[test]
fn a_missing_handoff_setting_moves_the_lead_below_the_floor() {
    let room = Room::new();
    room.config("");
    room.budgets(12., 61., 49.);
    let codex = room.peer(Provider::Codex, true);
    room.tick(0.);
    assert_eq!(room.state().lead, codex);
    assert_eq!(room.items(ItemKind::Decision).len(), 1);
    assert!(room.items(ItemKind::Blocker).is_empty());
}

#[test]
fn an_invalid_handoff_setting_keeps_the_lead_below_the_floor() {
    let room = Room::new();
    room.config("auto_handoff = \"yes\"\n");
    room.budgets(12., 61., 49.);
    room.peer(Provider::Codex, true);
    room.tick(0.);
    assert_eq!(room.state().lead, room.lead);
    assert!(room.items(ItemKind::Decision).is_empty());
}

#[test]
fn room_moves_to_the_best_live_provider_and_only_announces_once() {
    let room = Room::new();
    room.peer(Provider::Agy, true);
    let codex = room.peer(Provider::Codex, true);
    room.tick(0.);
    room.tick(61.);
    assert_eq!(record(&room.keep, &room.key).unwrap().unwrap().lead, codex);
    let decisions = room.items(ItemKind::Decision);
    assert_eq!(decisions.len(), 1);
    let old_name =
        super::super::published_pane_name(&room.keep, room.lead.provider, &room.lead.session);
    let new_name = super::super::published_pane_name(&room.keep, codex.provider, &codex.session);
    let old_sid8 = crate::bridge::item::short_sid(&room.lead.session);
    let new_sid8 = crate::bridge::item::short_sid(&codex.session);
    assert!(
        decisions[0].contains(&format!(
            "lead moved from {old_name} (Claude, {old_sid8}, 18% left) to {new_name} (Codex, {new_sid8}, 61% left)"
        )),
        "{}",
        decisions[0]
    );
    assert!(decisions[0].contains("term 1"));
    assert!(
        decisions[0].contains(&format!("{old_name} now observes")),
        "{}",
        decisions[0]
    );
    let (lead, observers) = room_roles(&room.keep, &room.key);
    let lead = lead.unwrap();
    let observer = &observers[&room.lead.session];
    let node = |info: &LeadInfo| {
        format_node_label(
            info.origin.provider,
            info.model.as_deref(),
            Some(&info.role),
        )
    };
    assert_eq!(node(&lead), "Codex (Astra) · lead");
    assert_eq!(node(observer), "Claude Code (Opus) · observer");
}

#[test]
fn no_live_candidate_posts_one_blocker_without_changing_the_lead() {
    let room = Room::new();
    room.peer(Provider::Codex, false);
    room.peer(Provider::Agy, false);
    room.tick(0.);
    room.tick(61.);
    assert_eq!(
        record(&room.keep, &room.key).unwrap().unwrap().lead,
        room.lead
    );
    let blockers = room.items(ItemKind::Blocker);
    assert_eq!(blockers.len(), 1);
    for provider in ["Claude (18% left", "Codex (61% left", "Neon (49% left"] {
        assert!(blockers[0].contains(provider), "missing blocked provider");
    }
    assert_eq!(blockers[0].matches("resets").count(), 3);
}

#[test]
fn gone_lead_blocker_does_not_instruct_the_independent_relay_to_take() {
    let room = Room::new();
    let relay = room.peer(Provider::Claude, true);
    room.db
        .with_conn(|conn| store::set_independent_conn(conn, &relay.session, true))
        .unwrap();
    room.worker(&room.peer(Provider::Agy, false));
    let mut state = room.state();
    state.ended = true;
    save(&room.keep, &room.key, &state).unwrap();
    room.tick(61.);
    let now = room.now + 61.;
    let (push, ids) = room.db.prepare_push(&relay.session, now).unwrap().unwrap();
    assert!(push.contains("1 waiting items"));
    assert!(!push.contains("lead take"));
    let pulled = room
        .db
        .pull_list(
            &relay.session,
            &room.key,
            None,
            Some(&[ItemKind::Blocker]),
            2,
            now,
        )
        .unwrap();
    assert_eq!(pulled.len(), 1);
    assert!(!pulled[0].item.summary.contains("lead take"));
    let (item, _) = room
        .db
        .pull_item(&relay.session, &room.key, &ids[0], 0, now)
        .unwrap()
        .unwrap();
    assert!(!item.summary.contains("lead take"));
}

#[test]
fn promotion_keeps_running_work_and_excludes_worker_sessions() {
    let room = Room::new();
    let codex = room.peer(Provider::Codex, true);
    let agy_worker = room.peer(Provider::Agy, true);
    let run = room.worker(&agy_worker);
    room.budgets(13., 61., 96.);
    room.tick(0.);
    assert_eq!(room.state().lead, codex);
    let handed = run_state::read(&room.keep, &run.id).unwrap();
    assert_eq!(handed.lead, codex);
    assert_eq!(handed.state, run.state);
    assert_eq!(handed.conversation, run.conversation);
    assert_eq!(room.state().launchers[&run.id], room.lead);
    assert_eq!(room.items(ItemKind::Decision).len(), 1);
    let rows = crate::bridge::run_cli::ps_rows(&room.keep).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn auto_handoff_can_be_disabled_or_use_a_custom_margin() {
    let room = Room::new();
    let codex = room.peer(Provider::Codex, true);
    room.config("auto_handoff = false\n");
    room.tick(0.);
    assert_eq!(room.state().lead, room.lead);
    assert!(room.items(ItemKind::Decision).is_empty());
    assert!(room.items(ItemKind::Blocker).is_empty());
    room.config("auto_handoff = true\nauto_handoff_margin_pct = 2\n");
    room.tick(61.);
    assert_eq!(room.state().lead, room.lead);
    room.config("auto_handoff = true\nauto_handoff_margin_pct = 4\n");
    room.tick(122.);
    assert_eq!(room.state().lead, codex);
}

#[test]
fn recovery_notifies_the_new_lead_once_and_does_not_hand_back() {
    let room = Room::new();
    let codex = room.peer(Provider::Codex, true);
    room.tick(0.);
    room.tick(61.);
    assert!(room.items(ItemKind::ContextState).is_empty());
    room.budgets(85., 61., 49.);
    room.tick(122.);
    room.tick(183.);
    assert_eq!(room.state().lead, codex);
    let items = room
        .db
        .room_snapshot(&room.key, None, 20, room.now + 240.)
        .unwrap();
    let recovery: Vec<_> = items
        .items
        .iter()
        .filter(|row| row.item.kind == ItemKind::ContextState)
        .collect();
    assert_eq!(recovery.len(), 1);
    assert_eq!(recovery[0].item.to.as_deref(), Some(codex.session.as_str()));
    assert_eq!(
        recovery[0].item.summary,
        "Claude Code (Opus) lane available again (85.0% left)"
    );
}

#[test]
fn force_take_holds_through_stale_and_missing_readings_then_rearms() {
    let room = Room::new();
    let codex = room.peer(Provider::Codex, true);
    room.tick(0.);
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    take(
        &room.keep,
        &room._home.path().join("projects"),
        &room.db,
        &BoundCaller {
            room: room.key.clone(),
            origin: room.lead.clone(),
        },
        &[scope::ProcInfo {
            comm: "claude".into(),
            ..process
        }],
        true,
    )
    .unwrap();
    assert_eq!(room.state().lead, room.lead);
    room.tick(61.);
    assert!(room.state().force_hold);
    let history = room.keep.join("usage-history.jsonl");
    fs::remove_file(&history).unwrap();
    room.tick(122.);
    assert!(room.state().force_hold);
    fs::write(
        &history,
        json!({"kind":"seven_day","at":room.now-7200.,"used":5.,"resets":room.now+86400.})
            .to_string(),
    )
    .unwrap();
    room.tick(183.);
    assert!(room.state().force_hold);
    room.budgets(40., 61., 49.);
    room.tick(244.);
    assert!(!room.state().force_hold);
    assert_eq!(room.state().lead, room.lead);
    room.budgets(14., 61., 49.);
    room.tick(305.);
    assert_eq!(room.state().lead, codex);
}

#[test]
fn t3_ineligible_lead_moves_to_eligible_peer_or_posts_blocker() {
    let room = Room::new();
    room.budgets(85., 61., 49.);
    let codex = room.peer(Provider::Codex, true);
    // Lead switches to worker-class Sonnet: T3 triggers immediately despite 85% quota.
    fs::write(
        room.keep
            .join("usage")
            .join(format!("{}.json", room.lead.session)),
        json!({"at": room.now, "model": {"id": "claude-sonnet-5-5"}}).to_string(),
    )
    .unwrap();
    room.tick(0.);
    assert_eq!(room.state().lead, codex);
    let row = crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .unwrap();
    assert_eq!(row.how, "election");

    // With no eligible candidate, T3 posts one blocker and keeps the lead.
    let room2 = Room::new();
    room2.budgets(85., 61., 49.);
    fs::write(
        room2
            .keep
            .join("usage")
            .join(format!("{}.json", room2.lead.session)),
        json!({"at": room2.now, "model": {"id": "claude-sonnet-5-5"}}).to_string(),
    )
    .unwrap();
    room2.tick(0.);
    assert_eq!(room2.state().lead, room2.lead);
    assert_eq!(room2.items(ItemKind::Blocker).len(), 1);
    // Later polls in the same blocked episode post nothing new (healthy quota used to re-arm it).
    room2.tick(70.);
    room2.tick(140.);
    assert_eq!(room2.items(ItemKind::Blocker).len(), 1);
}

#[test]
fn seat_off_ignores_a_persisted_seat_in_election_and_monitor() {
    let room = Room::new();
    let peer = room.peer(Provider::Agy, true);
    room.db
        .note_verified_human(&peer.session, store::Mode::Headless, false, room.now)
        .unwrap();
    let seat = seat::Seat {
        run: "missing-old-run".into(),
        lane: "neon-lead".into(),
        conversation: Some(peer.session.clone()),
        term: 1,
        last_wake: room.now,
        wakes: vec![],
        failures: 0,
        paused: false,
        pause_reason: None,
        wake_attempt: 0,
        pending_asks: vec![],
        reported_runs: Default::default(),
        denied_notified_attempt: 0,
        needs_election: false,
        pending_election: None,
    };
    seat::write(&room.keep, &room.key, &seat).unwrap();

    let tick_at = room.now + 60.;
    observe_model(&room.db, &room.lead, Some("claude-sonnet-5-5")).unwrap();
    fs::write(
        room.keep
            .join("usage")
            .join(format!("{}.json", room.lead.session)),
        json!({"at": tick_at, "model": {"id": "claude-sonnet-5-5"}}).to_string(),
    )
    .unwrap();
    room.tick(60.);
    let state = room.state();
    let blockers = room.items(ItemKind::Blocker);

    let gathered = candidates::gather(
        &room.keep,
        &room.db,
        &room.key,
        None,
        &policy::Policy::default(),
        &candidates::GatherOpts {
            now: tick_at,
            automatic: true,
            include_incumbent: false,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .unwrap();
    let candidate = gathered
        .iter()
        .find(|c| c.origin.as_ref() == Some(&peer))
        .unwrap();
    assert_eq!(candidate.seat_lane, None);
    assert!(candidate.filters.can_turn.is_err());
    assert_eq!(state.lead, room.lead);
    // A refused seat launch used to save checked_at without recording a blocker. The record is
    // JSON, and serde_json's default float parse can differ from the written f64 by an ulp or two.
    assert!(
        (state.checked_at - tick_at).abs() < 1e-3,
        "{}",
        state.checked_at
    );
    assert!(state
        .blocked_since
        .is_some_and(|at| (at - tick_at).abs() < 1e-3));
    assert_eq!(blockers.len(), 1);
    // The seat is JSON too: compare its float within the same tolerance, the rest exactly.
    let mut kept = seat::read(&room.keep, &room.key)
        .unwrap()
        .expect("seat kept");
    assert!((kept.last_wake - seat.last_wake).abs() < 1e-3);
    kept.last_wake = seat.last_wake;
    assert_eq!(kept, seat);
}

#[test]
fn pickup_rule_re_elects_after_ten_minutes_when_pending_and_work_waits() {
    let room = Room::new();
    room.budgets(85., 85., 49.);
    let codex = room.peer(Provider::Codex, true);
    // Mark current lead's handoff as pending (unpicked) and add a live worker (waiting work).
    let mut state = room.state();
    state.pending = true;
    save(&room.keep, &room.key, &state).unwrap();
    let agy_worker = room.peer(Provider::Agy, true);
    let _run = room.worker(&agy_worker);

    // At +300s (5 min < 10 min pickup_secs): does not re-elect.
    room.tick(300.);
    assert_eq!(room.state().lead, room.lead);

    // At +601s (10 min+): re-elects excluding the lead that failed to pick up.
    room.tick(601.);
    assert_eq!(room.state().lead, codex);
    let row = crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .unwrap();
    assert!(row
        .reason
        .contains("did not pick up the hand-off in 10 min"));
}

#[test]
fn t4_challenge_respects_min_term_and_moves_when_challenger_outranks_after_900s() {
    let room = Room::new();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    // Claude is healthy (40% > 15 + 5), Codex has much higher quota (95%).
    room.budgets(40., 95., 49.);
    let codex = room.peer(Provider::Codex, true);
    // Inside min_term (600s < 900s): incumbent keeps the lead.
    room.tick(600.);
    assert_eq!(room.state().lead, room.lead);
    // Past min_term (901s >= 900s) with an active challenger: challenge succeeds.
    room.db
        .touch_session(&codex.session, None, None, room.now + 600.)
        .unwrap();
    room.db
        .note_verified_human(
            &codex.session,
            store::Mode::Interactive,
            true,
            room.now + 600.,
        )
        .unwrap();
    room.tick(901.);
    assert_eq!(room.state().lead, codex);
}

#[path = "term_71_tests.rs"]
mod term_71_tests;

#[path = "t4_active_tests.rs"]
mod t4_active_tests;

#[test]
fn auto_handoff_off_posts_one_notice_and_moves_nothing() {
    let room = Room::new();
    room.config("auto_handoff = false\n");
    room.budgets(12., 90., 49.);
    let codex = room.peer(Provider::Codex, true);
    room.tick(0.);
    room.tick(61.);
    assert_eq!(room.state().lead, room.lead);
    assert!(room.items(ItemKind::Decision).is_empty());
    assert!(crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .is_none());
    let notices = room.items(ItemKind::ContextState);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("Take the lead"));
    let snap = room
        .db
        .room_snapshot(&room.key, None, 20, room.now + 300.)
        .unwrap();
    let notice = snap
        .items
        .iter()
        .find(|r| r.item.kind == ItemKind::ContextState)
        .unwrap();
    assert_eq!(notice.item.to.as_deref(), Some(codex.session.as_str()));
}

#[test]
fn agy_claude_model_reads_claude_and_gpt_quota_group() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    fs::create_dir_all(&keep).unwrap();
    let now = store::now_secs();
    fs::write(
        keep.join("agy-usage.json"),
        json!({
            "at": now,
            "groups": [
                {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.12}]},
                {"name": "Claude and GPT models", "buckets": [{"window": "weekly", "left": 0.88}, {"window": "5h", "left": 0.75}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        report::quota_group(Provider::Agy, Some("claude-opus-5-5-high")),
        "Claude and GPT models"
    );
    let reading = report::reading_for_model(
        None,
        &keep,
        Provider::Agy,
        Some("claude-opus-5-5-high"),
        now,
    );
    assert_eq!(reading.weekly_left_pct, Some(88.0));
    assert_eq!(reading.five_hour_left_pct, Some(75.0));

    assert_eq!(
        report::quota_group(Provider::Agy, Some("gemini-4-neon-high")),
        "Gemini Models"
    );
    let gemini =
        report::reading_for_model(None, &keep, Provider::Agy, Some("gemini-4-neon-high"), now);
    assert_eq!(gemini.weekly_left_pct, Some(12.0));
}

#[test]
fn a_reading_one_ulp_ahead_of_now_still_counts() {
    // serde_json can parse a written `now` back one ulp high (CI 46829640207).
    let now = 1_796_197_721.858_038_7_f64;
    let at = f64::from_bits(now.to_bits() + 1);
    let r = crate::bridge::gates::checked_reading(now, 3_600, at, 88.0, None).unwrap();
    assert_eq!(r.age, 0.0);
    assert!(crate::bridge::gates::checked_reading(now, 3_600, now + 120., 88.0, None).is_none());
}

#[test]
fn per_lane_loop_guard_override_keeps_agy_at_600k_and_codex_claude_at_150k() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    let keep = tmp.path().join("keep");
    fs::create_dir_all(&keep).unwrap();
    let cfg_text = r#"schema = 1
[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 4
[safety.loop_guard]
output_tokens = 32000
input_tokens = 150000
repeated_lines = 20
[kits.plain]
rules = "/tmp/rules"
studio = "none"
kickoff = "/tmp/kickoff"
[lanes.neon]
provider = "agy"
binary = "/usr/bin/true"
model = "gemini-4-neon-high"
gates = []
kit = "plain"
max_live = 2
[lanes.neon.loop_guard]
output_tokens = 32000
input_tokens = 600000
repeated_lines = 20
[lanes.astra]
provider = "codex"
binary = "/usr/bin/true"
model = "gpt-6.2-astra"
gates = []
kit = "plain"
max_live = 1
[lanes.claude]
provider = "claude"
binary = "/usr/bin/true"
model = "claude-opus-5-5"
gates = []
kit = "plain"
max_live = 1
"#;
    fs::write(keep.join("bridge.toml"), cfg_text).unwrap();
    let cfg = crate::bridge::config::load(&keep, &repo).unwrap().config;
    assert_eq!(
        crate::bridge::launch::effective_loop_limits(&keep, &cfg, &cfg.lanes["neon"], false)
            .input_tokens,
        600_000
    );
    assert_eq!(
        crate::bridge::launch::effective_loop_limits(&keep, &cfg, &cfg.lanes["astra"], false)
            .input_tokens,
        150_000
    );
    assert_eq!(
        crate::bridge::launch::effective_loop_limits(&keep, &cfg, &cfg.lanes["claude"], false)
            .input_tokens,
        150_000
    );
}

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
        msg.contains("csr-engine-7c") && msg.contains("510 min"),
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
            && win_first.contains("): ")
            && win_first.contains("csr-engine-7c"),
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
fn private_session_title_is_withheld_from_published_lead_move_and_kept_in_brief() {
    let room = Room::new();
    room.peer(Provider::Agy, true);
    let codex = room.peer(Provider::Codex, true);
    let private_title = r#"fix /Users/alice/secret-client/app token = "abc""#;
    let codex_dir = room._home.path().join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(
        codex_dir.join("session_index.jsonl"),
        format!(
            "{}\n",
            json!({"id": codex.session, "thread_name": private_title})
        ),
    )
    .unwrap();

    room.tick(0.);
    room.tick(61.);
    assert_eq!(room.state().lead, codex);

    let codex_sid8 = crate::bridge::item::short_sid(&codex.session);
    let expected_fallback = format!("Codex {codex_sid8}");

    let decisions: Vec<_> = room
        .db
        .room_snapshot(&room.key, None, 20, room.now + 300.)
        .unwrap()
        .items
        .into_iter()
        .filter(|r| r.item.kind == ItemKind::Decision)
        .collect();
    assert_eq!(decisions.len(), 1);
    let summary = &decisions[0].item.summary;
    assert!(
        !summary.contains("/Users/alice")
            && !summary.contains("token")
            && !summary.contains("secret-client")
            && !summary.contains('='),
        "published summary must not disclose private title: {summary}"
    );
    assert!(
        summary.contains(&expected_fallback),
        "published summary must fall back to '{expected_fallback}': {summary}"
    );
    assert_eq!(
        decisions[0].item.data["lead_move"]["to_name"].as_str(),
        Some(expected_fallback.as_str()),
        "lead_move.to_name must fall back to '{expected_fallback}': {:?}",
        decisions[0].item.data
    );

    // Local brief shown only to the session itself still keeps the session's full name.
    let brief_data = crate::bridge::brief::view(
        &room.keep,
        &room.db,
        &room.key,
        &codex,
        store::Mode::Interactive,
        room.now + 62.,
    )
    .unwrap()
    .expect("codex brief");
    let brief_text = crate::bridge::brief::render(&brief_data);
    assert!(
        brief_text.contains(private_title),
        "local session brief may keep the full name: {brief_text}"
    );

    // Unit checks for allow-list + secret-run rejection rules.
    let long_41 = "a".repeat(41);
    for unsafe_name in [
        "/Users/alice/repo",
        r"C:\keys\foo",
        "env=prod",
        "alice@example.com",
        "~alice",
        "foo\u{FF0F}bar",
        "mailto:alice",
        "deadbeef01234567deadbeef01234567deadbeef",
        "0123456789abcdef",
        "1234567890123456789012345678901234567890",
        "acct-123456789012",
        "-leading-dash",
        ".leading-dot",
        long_41.as_str(),
        "<private>hidden</private>",
        "[[CSR:BRIDGE]]",
    ] {
        assert_eq!(
            super::super::sanitize_published_name(unsafe_name, Provider::Codex, &codex.session),
            expected_fallback,
            "expected unsafe title {unsafe_name:?} to fall back"
        );
    }
    for safe_name in [
        "Monkey",
        "csr-engine-3b",
        "claude-0c82",
        "csr-engine-7c",
        "release-10.1.4",
        "a.example.com",
    ] {
        assert_eq!(
            super::super::sanitize_published_name(safe_name, Provider::Codex, &codex.session),
            safe_name,
            "expected safe title {safe_name:?} to pass through"
        );
    }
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

#[test]
fn delayed_loser_is_told_current_lead_after_chain_transfer_and_scoped_by_provider() {
    let room = Room::new();
    let b_codex = room.peer(Provider::Codex, true);
    let c_agy = room.peer(Provider::Agy, true);
    room.db.mark_briefed(&room.lead.session, room.now).unwrap();

    // Term 1: A (Claude) -> B (Codex).
    room.tick(0.);
    assert_eq!(room.state().lead, b_codex);

    // Term 2: B (Codex) -> C (Agy) before A ever gets a prompt.
    let mut agy_state = room.state();
    agy_state.checked_at = room.now;
    save(&room.keep, &room.key, &agy_state).unwrap();
    room.db
        .note_verified_human(
            &c_agy.session,
            store::Mode::Interactive,
            true,
            room.now + 120.,
        )
        .unwrap();
    let resets = room.now + 86_400.;
    fs::write(
        room.keep.join("agy-usage.json"),
        json!({
            "at": room.now + 120.,
            "groups": [
                {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.85, "resets": resets}]},
                {"name": "Codex", "buckets": [{"window": "weekly", "left": 0.12, "resets": resets}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    room.tick(120.);
    assert_eq!(room.state().lead, c_agy);

    // Another provider reusing A's session id must not consume or receive Claude's demotion notice.
    let wrong_provider = Origin {
        provider: Provider::Codex,
        session: room.lead.session.clone(),
        worktree: room.lead.worktree.clone(),
    };
    assert!(!inject(&room.keep, &room.key, &wrong_provider, |_| true));

    // When A finally runs a prompt, A must be told the CURRENT lead C (not B).
    let mut a_out = Vec::new();
    assert!(crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &room.lead,
        store::Mode::Interactive,
        room.now + 130.,
        |block| {
            a_out.push(block.to_owned());
            true
        },
    ));
    assert_eq!(a_out.len(), 1);
    let c_name = published_pane_name(&room.keep, c_agy.provider, &c_agy.session);
    let c_sid8 = item::short_sid(&c_agy.session);
    let b_sid8 = item::short_sid(&b_codex.session);
    assert!(
        a_out[0].contains(&format!(
            "You no longer lead this room: {c_name} ({c_sid8}) leads since "
        )),
        "delayed loser must be told current lead {c_name} ({c_sid8}), got: {:?}",
        a_out[0]
    );
    assert!(
        !a_out[0].contains(&b_sid8),
        "delayed loser must not name superseded lead {b_sid8}: {:?}",
        a_out[0]
    );
}

#[test]
fn manual_take_marks_picked_up_and_does_not_re_deliver_at_next_prompt() {
    let room = Room::new();
    room.budgets(60., 61., 80.);
    let taker = room.peer(Provider::Codex, true);
    let process = scope::proc_info(std::process::id()).unwrap();
    let chain = vec![scope::ProcInfo {
        comm: "codex".into(),
        ..process
    }];
    let projects = room._home.path().join("projects");
    let handoff = take(
        &room.keep,
        &projects,
        &room.db,
        &BoundCaller {
            room: room.key.clone(),
            origin: taker.clone(),
        },
        &chain,
        true,
    )
    .unwrap();
    assert!(handoff.starts_with("You are now the lead of this room (term 1, since "));
    assert!(
        !room.state().pending,
        "manual take must be picked up at take time (pending=false)"
    );

    let mut next_out = Vec::new();
    assert!(!crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &taker,
        store::Mode::Interactive,
        room.now + 10.,
        |block| {
            next_out.push(block.to_owned());
            true
        },
    ));
    assert!(
        next_out.is_empty(),
        "manual take must not re-deliver handoff or brief on next prompt: {next_out:?}"
    );

    // Displaced previous lead still receives its demotion notice on its next prompt.
    let mut loser_out = Vec::new();
    assert!(crate::bridge::brief::deliver_once(
        &room.keep,
        &room.db,
        &room.key,
        &room.lead,
        store::Mode::Interactive,
        room.now + 10.,
        |block| {
            loser_out.push(block.to_owned());
            true
        },
    ));
    assert!(loser_out[0].contains("You no longer lead this room: "));
}

#[cfg(feature = "rune-native")]
#[test]
fn rune_room_quota_transfer_preserves_the_assignment_and_fences_previous_term() {
    let room = Room::new();
    let winner = room.peer(Provider::Codex, true);
    let worker = room.peer(Provider::Agy, true);
    let run = room.worker(&worker);
    let mut first = room.state();
    first.term = 7;
    save(&room.keep, &room.key, &first).unwrap();
    room.budgets(64., 61., 96.);
    for origin in [&room.lead, &winner] {
        room.db.mark_briefed(&origin.session, room.now).unwrap();
    }
    let home = room._home.path();
    let interactive =
        std::env::var_os("CSR_RUNE_TEST_RENDEZVOUS").as_deref() == Some(std::ffi::OsStr::new("1"));
    if interactive {
        let p = crate::companion::paths::Paths::new(home.into());
        let db = rusqlite::Connection::open(&p.db).unwrap();
        db.execute_batch(include_str!("../../../tests/fixtures/companion/home.sql"))
            .unwrap();
        fs::write(home.join(".csr-rune-review"), b"test-only").unwrap();
        println!(
            "ROOM {}",
            json!({"home":home,"repo":room.lead.worktree,"observer":winner.session})
        );
    }
    let checkpoint = |stage: &str, term: u64, expected: &Origin| {
        assert!(scope::is_enabled(&room.keep));
        let state = room.state();
        assert_eq!(&state.lead, expected);
        assert_eq!(state.term, term);
        println!(
            "CHECKPOINT {stage} term={term} lead={:?}",
            expected.provider
        );
        if interactive {
            let start = std::time::Instant::now();
            while !home.join(stage).is_file() {
                assert!(start.elapsed().as_secs() < 180, "studio observer timed out");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert_eq!(
                room.state().term,
                term,
                "opening the observer changed leadership"
            );
            assert_eq!(&room.state().lead, expected);
        }
    };
    checkpoint("before", 7, &room.lead);
    room.budgets(13., 61., 96.);
    let cfg = config::load(
        &room.keep,
        &config::repo_root(Path::new(&room.lead.worktree)).unwrap(),
    )
    .unwrap()
    .config;
    let reading =
        report::reading_for_model(Some(&cfg), &room.keep, Provider::Claude, None, room.now);
    let left = reading.weekly_left_pct.unwrap();
    let threshold = reading.weekly_floor_pct + cfg.defaults.auto_handoff_margin_pct;
    assert!(left < threshold);
    println!("ELECTION run={} Claude={left}% floor={}% margin={} threshold={threshold}% Codex=61% worker=agy96%",run.id,reading.weekly_floor_pct,cfg.defaults.auto_handoff_margin_pct);
    room.tick(0.);
    checkpoint("after", 8, &winner);
    let handed = run_state::read(&room.keep, &run.id).unwrap();
    assert_eq!(handed.lead, winner);
    assert_eq!(handed.conversation, run.conversation);
    assert_eq!(handed.state, run.state);
    assert_eq!(room.state().launchers[&run.id], room.lead);
    assert_eq!(
        crate::bridge::run_cli::ps_rows(&room.keep).unwrap().len(),
        1
    );
    let stale = LEAD_TERM_ENV.with(|v| v.replace(Some("7".into())));
    let denied = check_term_fence(Some(&room.db), &room.key, Some(&first));
    LEAD_TERM_ENV.with(|v| v.replace(stale));
    assert!(denied.is_err(), "stale lead term accepted");
    println!("FENCE run={} rejected={}", run.id, denied.unwrap_err());
    let mut announcements = 0;
    for elapsed in [5., 10.] {
        crate::bridge::brief::deliver_once(
            &room.keep,
            &room.db,
            &room.key,
            &winner,
            store::Mode::Interactive,
            room.now + elapsed,
            |s| {
                announcements += s.matches("You are now the lead of this room").count();
                true
            },
        );
    }
    assert_eq!(announcements, 1);
    room.tick(61.);
    assert_eq!(room.state().term, 8);
    assert_eq!(room.state().lead, winner);
    assert_eq!(room.items(ItemKind::Decision).len(), 1);
    println!("RECEIPT run={} attempts=2 delivered={announcements} decisions={} term={} assigned={} conversation_preserved=true",run.id,room.items(ItemKind::Decision).len(),room.state().term,handed.lead.provider.as_str());
    assert!(scope::is_enabled(&room.keep));
}

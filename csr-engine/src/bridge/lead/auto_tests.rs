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
        let now = store::now_secs();
        store::explicit_join(&db, &key, &lead, None, now).unwrap();
        db.note_presence(&lead.session, store::Mode::Interactive, true, now)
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
            .note_presence(&peer.session, store::Mode::Interactive, true, self.now)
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
        let resets = self.now + 86400.;
        fs::write(
            self.keep.join("usage-history.jsonl"),
            json!({"kind":"seven_day","at":self.now,"used":100.-claude,"resets":resets})
                .to_string(),
        )
        .unwrap();
        fs::write(
            self.keep.join("agy-usage.json"),
            json!({"at":self.now,"groups":[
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
fn a_missing_opt_in_keeps_the_lead_even_below_the_floor() {
    let room = Room::new();
    room.config("");
    room.budgets(12., 61., 49.);
    room.peer(Provider::Codex, true);
    room.tick(0.);
    assert_eq!(room.state().lead, room.lead);
    assert!(room.items(ItemKind::Decision).is_empty());
    assert!(room.items(ItemKind::Blocker).is_empty());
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
    assert!(decisions[0].contains("lead moved from Claude (18% left) to Codex (61% left)"));
    assert!(decisions[0].contains("term 1"));
    assert!(decisions[0].contains("Claude now observes"));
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
        .note_presence(&peer.session, store::Mode::Headless, false, room.now)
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
    // A refused seat launch used to save checked_at without recording a blocker.
    assert_eq!(state.checked_at, tick_at);
    assert_eq!(state.blocked_since, Some(tick_at));
    assert_eq!(blockers.len(), 1);
    assert_eq!(seat::read(&room.keep, &room.key).unwrap(), Some(seat));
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
    // Past min_term (901s >= 900s): challenge succeeds.
    room.tick(901.);
    assert_eq!(room.state().lead, codex);
}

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

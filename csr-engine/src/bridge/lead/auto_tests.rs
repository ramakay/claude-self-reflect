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
        observe_model(&db, &lead, Some("claude-opus-4")).unwrap();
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
        let model = match provider {
            Provider::Claude => "claude-opus-4",
            Provider::Codex => "gpt-6-sol",
            Provider::Agy => "gemini-4-neon-high",
        };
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
    assert_eq!(
        room.items(ItemKind::Decision),
        ["lead moved from Claude (18% left) to Codex (61% left); Claude now observes"]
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
    assert_eq!(node(&lead), "Codex (gpt-6-sol) · lead");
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

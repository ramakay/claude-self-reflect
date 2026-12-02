use super::*;
use serde_json::json;

struct Harness {
    _tmp: tempfile::TempDir,
    #[allow(dead_code)]
    repo: PathBuf,
    keep: PathBuf,
    projects: PathBuf,
    room: String,
    worktree: String,
    db: BridgeStore,
    now: f64,
}

impl Harness {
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
        let (room, worktree) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        )
        .unwrap();
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let cfg = include_str!("../../../tests/fixtures/bridge/lead.toml").replace(
            "[defaults]\n",
            "[defaults]\nauto_handoff = true\nauto_handoff_margin_pct = 5\n",
        );
        fs::write(keep.join("bridge.toml"), cfg).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let now = store::now_secs();
        let h = Self {
            _tmp: tmp,
            repo,
            keep,
            projects,
            room,
            worktree,
            db,
            now,
        };
        h.quotas(85., 85., 90.);
        h
    }

    fn quotas(&self, claude: f64, codex: f64, agy: f64) {
        let resets = self.now + 86_400.;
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

    fn origin(&self, provider: Provider, session: &str) -> Origin {
        Origin {
            provider,
            session: session.to_owned(),
            worktree: self.worktree.clone(),
        }
    }

    fn join_live(&self, origin: &Origin, mode: store::Mode, at: f64) -> Vec<scope::ProcInfo> {
        let proc_info = scope::proc_info(std::process::id()).unwrap();
        store::explicit_join(
            &self.db,
            &self.room,
            origin,
            Some((proc_info.pid, proc_info.started_at_us)),
            at,
        )
        .unwrap();
        self.db
            .note_presence(&origin.session, mode, mode == store::Mode::Interactive, at)
            .unwrap();
        let model = match origin.provider {
            Provider::Claude => "claude-opus-5-5",
            Provider::Codex => "gpt-6.2-astra",
            Provider::Agy => "gemini-4-neon-high",
        };
        if origin.provider == Provider::Claude {
            fs::create_dir_all(self.keep.join("usage")).unwrap();
            fs::write(
                self.keep
                    .join("usage")
                    .join(format!("{}.json", origin.session)),
                json!({"at": self.now, "model": {"id": model}}).to_string(),
            )
            .unwrap();
        }
        observe_model(&self.db, origin, Some(model)).unwrap();
        let comm = match origin.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Agy => "agy",
        };
        vec![scope::ProcInfo {
            comm: comm.into(),
            ..proc_info
        }]
    }

    fn join_dead(&self, origin: &Origin, mode: store::Mode, at: f64) {
        let proc_info = scope::proc_info(std::process::id()).unwrap();
        store::explicit_join(
            &self.db,
            &self.room,
            origin,
            Some((proc_info.pid, proc_info.started_at_us + 1)),
            at,
        )
        .unwrap();
        self.db
            .note_presence(&origin.session, mode, mode == store::Mode::Interactive, at)
            .unwrap();
        let model = match origin.provider {
            Provider::Claude => "claude-opus-5-5",
            Provider::Codex => "gpt-6.2-astra",
            Provider::Agy => "gemini-4-neon-high",
        };
        observe_model(&self.db, origin, Some(model)).unwrap();
    }

    fn save_lead(&self, lead: &Origin, since: f64, pending: bool, automatic: bool) {
        let mut state = new_record(lead.clone(), since);
        state.room.clone_from(&self.room);
        state.pending = pending;
        state.automatic = automatic;
        state.announced = true;
        state.handoff = "Synthetic handoff".into();
        state.mode = Some(store::Mode::Interactive);
        state.info = Some(identity::load(&self.db, lead).unwrap());
        save(&self.keep, &self.room, &state).unwrap();
    }

    fn register_waiting_run(&self, lead: &Origin, id: &str, worker_sid: &str) -> Run {
        let run: Run = serde_json::from_value(json!({
            "id": id,
            "room": self.room,
            "lead": lead,
            "worktree": self.worktree,
            "directory": self._tmp.path().join(id),
            "lane": "fixture",
            "provider": "agy",
            "label": "fixture",
            "model": "neon",
            "created": self.now,
            "task_key": id,
            "conversation": worker_sid,
            "pid": 0,
            "start": 0,
            "argv": "",
            "state": "waiting on lead",
            "detail": "",
            "last_item": "",
            "grants": [],
            "before": [],
            "after": [],
            "attempt": 1
        }))
        .unwrap();
        fs::create_dir_all(&run.directory).unwrap();
        register_run(&self.keep, &run).unwrap();
        run
    }

    fn state(&self) -> RoomLead {
        record(&self.keep, &self.room).unwrap().unwrap()
    }
}

#[test]
fn h1_manual_take_clears_pending_and_survives_11_min_without_prompt() {
    let h = Harness::new();
    let old_lead = h.origin(Provider::Claude, "old-lead");
    h.join_dead(&old_lead, store::Mode::Interactive, h.now - 1800.);
    h.save_lead(&old_lead, h.now - 1800., false, false);

    let worker = h.origin(Provider::Agy, "worker-1");
    h.join_live(&worker, store::Mode::Headless, h.now);
    let _run = h.register_waiting_run(
        &old_lead,
        "00000000-0000-0000-0000-000000000001",
        &worker.session,
    );

    let taker = h.origin(Provider::Claude, "manual-taker");
    let taker_chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    let other = h.origin(Provider::Codex, "other-peer");
    h.join_live(&other, store::Mode::Interactive, h.now);

    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: taker.clone(),
        },
        &taker_chain,
        false,
    )
    .unwrap();

    assert!(
        !h.state().pending,
        "manual take already printed the handoff, so pending must be false"
    );

    // 11+ minutes of monitor polls with no new owner prompt: taker stays lead.
    for elapsed in [61., 300., 660., 720.] {
        poll_once(&h.keep, &h.projects, h.now + elapsed);
    }
    assert_eq!(
        h.state().lead,
        taker,
        "manual taker must not bounce on PickupTimeout"
    );
}

#[test]
fn h1_auto_transfer_to_busy_session_delivers_once_on_post_tool_use() {
    let h = Harness::new();
    let old_lead = h.origin(Provider::Codex, "low-codex-lead");
    h.join_live(&old_lead, store::Mode::Interactive, h.now);
    h.save_lead(&old_lead, h.now - 10., false, false);

    let busy_claude = h.origin(Provider::Claude, "busy-claude");
    h.join_live(&busy_claude, store::Mode::Interactive, h.now);
    h.db.begin_turn(&h.room, &busy_claude, "turn-1", Some("working"), h.now)
        .unwrap();

    // Codex is below margin (12% < 15%), Claude is healthy (88%).
    h.quotas(88., 12., 40.);
    poll_once(&h.keep, &h.projects, h.now);
    assert_eq!(h.state().lead, busy_claude);
    assert!(h.state().pending, "automatic transfer starts pending");
    assert!(
        store::has_addressed_signal(&h.keep, &busy_claude.session),
        "automatic transfer must touch the mid-turn signal file"
    );

    let hook_input: crate::hooks::HookInput = serde_json::from_value(json!({
        "session_id": busy_claude.session,
        "cwd": h.worktree,
        "tool_name": "Bash",
        "tool_input": {"command": "echo ok"}
    }))
    .unwrap();
    let mut out = Vec::new();
    assert!(
        crate::bridge::claude::deliver_mid_turn_at(&h.keep, &hook_input, &mut out, h.now + 5.),
        "PostToolUse must deliver pending automatic handoff"
    );
    let payload: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let ctx = payload["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        ctx.contains("lead moved from Codex (12% left) to Claude (88% left)"),
        "expected handoff body in additionalContext: {ctx}"
    );
    assert!(
        !h.state().pending,
        "PostToolUse delivery must clear pending"
    );

    // Second PostToolUse delivers nothing.
    let mut out2 = Vec::new();
    assert!(!crate::bridge::claude::deliver_mid_turn_at(
        &h.keep,
        &hook_input,
        &mut out2,
        h.now + 10.
    ));
    assert!(out2.is_empty());
}

#[test]
fn h2_gone_lead_with_fresh_monitor_items_allows_no_force_take() {
    // (a) Gone/idle lead + fresh monitor blocker item: link_item must not refresh lead turn activity.
    let h = Harness::new();
    let idle_lead = h.origin(Provider::Agy, "idle-agy-lead");
    h.join_live(&idle_lead, store::Mode::Interactive, h.now - 2700.);
    h.db.begin_turn(
        &h.room,
        &idle_lead,
        "stale-turn",
        Some("old prompt"),
        h.now - 2700.,
    )
    .unwrap();
    h.save_lead(&idle_lead, h.now - 2700., false, false);

    h.db.publish_at(
        PublishRequest {
            room: h.room.clone(),
            origin: idle_lead.clone(),
            kind: ItemKind::Blocker,
            summary: "No live lead candidate.".into(),
            data: json!({"auto_handoff": true, "monitor": true}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: "auto-lead-blocked:test".into(),
            caused_by: None,
            observed_at: h.now,
            ttl_secs: None,
        },
        Some(&h.keep),
        None,
        h.now,
    )
    .unwrap();

    let taker = h.origin(Provider::Claude, "taker-a");
    let taker_chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: taker.clone(),
        },
        &taker_chain,
        false,
    )
    .expect("fresh monitor blocker must not count as lead activity");
    assert_eq!(h.state().lead, taker);

    // (b) Idle lead promoted by an automatic monitor transfer 3 min ago:
    // neither rec.since nor the monitor's lead-moved Decision counts as activity.
    let h2 = Harness::new();
    let idle_agy = h2.origin(Provider::Agy, "idle-agy-9030f49f");
    h2.join_live(&idle_agy, store::Mode::Interactive, h2.now - 2700.);
    h2.db
        .begin_turn(
            &h2.room,
            &idle_agy,
            "stale-agy-turn",
            Some("07:33 prompt"),
            h2.now - 2700.,
        )
        .unwrap();
    let mut auto_state = new_record(idle_agy.clone(), h2.now - 180.);
    auto_state.room.clone_from(&h2.room);
    auto_state.automatic = true;
    auto_state.announced = false;
    auto_state.mode = Some(store::Mode::Interactive);
    auto_state.info = Some(identity::load(&h2.db, &idle_agy).unwrap());
    auto_state.handoff = "lead moved from Claude to Neon at 08:43, term 5".into();
    save(&h2.keep, &h2.room, &auto_state).unwrap();

    let runs = run_state::list(&h2.keep).unwrap_or_default();
    announce(
        &h2.keep,
        &h2.db,
        &BoundCaller {
            room: h2.room.clone(),
            origin: idle_agy.clone(),
        },
        &mut auto_state,
        &runs,
    )
    .unwrap();

    let taker2 = h2.origin(Provider::Claude, "release-session");
    let taker2_chain = h2.join_live(&taker2, store::Mode::Interactive, h2.now);
    take(
        &h2.keep,
        &h2.projects,
        &h2.db,
        &BoundCaller {
            room: h2.room.clone(),
            origin: taker2.clone(),
        },
        &taker2_chain,
        false,
    )
    .expect("automatic transfer 3 min ago to an idle lead must allow no-force take");
    assert_eq!(h2.state().lead, taker2);
}

#[test]
fn h3_stale_open_turn_is_idle_in_team_and_rejected_by_election() {
    let h = Harness::new();
    let stale_at = h.now - 4200.;
    let agy_idle = h.origin(Provider::Agy, "agy-9030f49f");
    h.join_live(&agy_idle, store::Mode::Interactive, stale_at);
    h.db.begin_turn(&h.room, &agy_idle, "open-0733", Some("07:33 ask"), stale_at)
        .unwrap();
    h.save_lead(&agy_idle, stale_at, false, false);

    // 1. `bridge team` must read the stale open turn as idle, not busy.
    let roster = crate::bridge::team::roster(
        &h.keep,
        &h.db,
        &h.room,
        crate::bridge::team::Viewer::default(),
        h.now,
    )
    .unwrap();
    let agy_member = roster
        .iter()
        .find(|m| m.session == agy_idle.session)
        .expect("agy member in team");
    assert_eq!(
        agy_member.state, "idle",
        "stale open turn from 70 min ago must not read busy"
    );

    // 2. Election must reject the stale-turn idle session.
    let policy = policy::Policy::load(&h.keep).unwrap();
    let cfg = config::load(&h.keep, &h.repo).unwrap().config;
    let cands = candidates::gather(
        &h.keep,
        &h.db,
        &h.room,
        Some(&cfg),
        &policy,
        &candidates::GatherOpts {
            now: h.now,
            automatic: true,
            include_incumbent: true,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .unwrap();
    let agy_cand = cands
        .iter()
        .find(|c| {
            c.origin
                .as_ref()
                .is_some_and(|o| o.session == agy_idle.session)
        })
        .expect("agy candidate gathered");
    assert!(
        agy_cand.filters.can_turn.is_err(),
        "stale open turn must not bypass election idle check: {:?}",
        agy_cand.filters
    );
    let outcome = election::elect(&cands, &policy, election::seed(&h.room, 5));
    assert!(
        outcome.winner.is_none(),
        "only-candidate idle agy window must not be elected: {:?}",
        outcome
    );

    // 3. No-force take agrees it is gone/idle.
    let taker = h.origin(Provider::Claude, "release-taker");
    let taker_chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: taker.clone(),
        },
        &taker_chain,
        false,
    )
    .expect("no-force take succeeds on idle agy lead");
    assert_eq!(h.state().lead, taker);
}

#[test]
fn h3_idle_past_take_window_is_rejected_by_automatic_election() {
    let h = Harness::new();
    let idle_at = h.now - 1200.; // 20 min: past 15 min take window, under 30 min attended_secs.
    let agy_idle = h.origin(Provider::Agy, "agy-20m-idle");
    h.join_live(&agy_idle, store::Mode::Interactive, idle_at);
    h.db.begin_turn(&h.room, &agy_idle, "t1", Some("ask"), idle_at)
        .unwrap();
    h.db.finish_turn(&h.room, &agy_idle, "t1", Some("done"), idle_at + 5.)
        .unwrap();
    h.save_lead(&agy_idle, idle_at, false, false);

    let policy = policy::Policy::load(&h.keep).unwrap();
    let cfg = config::load(&h.keep, &h.repo).unwrap().config;
    let cands = candidates::gather(
        &h.keep,
        &h.db,
        &h.room,
        Some(&cfg),
        &policy,
        &candidates::GatherOpts {
            now: h.now,
            automatic: true,
            include_incumbent: true,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .unwrap();
    let cand = cands
        .iter()
        .find(|c| {
            c.origin
                .as_ref()
                .is_some_and(|o| o.session == agy_idle.session)
        })
        .unwrap();
    assert!(
        cand.filters.can_turn.is_err(),
        "20 min idle session (takeable without --force) must be rejected by automatic election"
    );

    let taker = h.origin(Provider::Claude, "taker-20m");
    let taker_chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    assert!(take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: taker,
        },
        &taker_chain,
        false,
    )
    .is_ok());
}

#[test]
fn h3_finish_turn_closes_prior_open_turn_and_agy_stop_falls_back_to_enrolled_room() {
    let h = Harness::new();
    let s1 = h.origin(Provider::Agy, "agy-s1");
    h.join_live(&s1, store::Mode::Interactive, h.now - 60.);
    h.db.begin_turn(&h.room, &s1, "agy:agy-s1:s0:1000", Some("ask"), h.now - 60.)
        .unwrap();
    // Mismatched fallback turn key on finish_turn must still close the prior open turn.
    h.db.finish_turn(&h.room, &s1, "turn:999", Some("done"), h.now)
        .unwrap();
    let roster = crate::bridge::team::roster(
        &h.keep,
        &h.db,
        &h.room,
        crate::bridge::team::Viewer::default(),
        h.now,
    )
    .unwrap();
    assert_eq!(
        roster
            .iter()
            .find(|m| m.session == s1.session)
            .unwrap()
            .state,
        "idle"
    );

    // `agy` stop with cwd: None and 2 workspace_paths recovers the enrolled room and closes the turn.
    let s2 = h.origin(Provider::Agy, "agy-s2-multiws");
    h.join_live(&s2, store::Mode::Interactive, h.now - 30.);
    h.db.begin_turn(
        &h.room,
        &s2,
        "agy:agy-s2-multiws:s0:2000",
        Some("ask"),
        h.now - 30.,
    )
    .unwrap();
    let stop_input = crate::bridge::agy::AgyHookInput {
        conversation_id: Some(s2.session.clone()),
        cwd: None,
        workspace_paths: vec![h.worktree.clone(), "/tmp/other-ws".into()],
        response: Some("finished".into()),
        ..Default::default()
    };
    crate::bridge::agy::handle_hook_at(&h.keep, "stop", &stop_input, &mut Vec::new(), h.now)
        .unwrap();
    let roster2 = crate::bridge::team::roster(
        &h.keep,
        &h.db,
        &h.room,
        crate::bridge::team::Viewer::default(),
        h.now,
    )
    .unwrap();
    assert_eq!(
        roster2
            .iter()
            .find(|m| m.session == s2.session)
            .unwrap()
            .state,
        "idle"
    );
}

#[test]
fn h1_failed_flush_keeps_pending_and_ack_checks_term_provider_session() {
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "flush-taker");
    h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    let mut rec = h.state();
    rec.term = 4;
    save(&h.keep, &h.room, &rec).unwrap();
    store::touch_addressed_signal(&h.keep, &taker.session);

    // Failed write+flush must leave pending = true, signal intact, and briefed = false.
    assert_eq!(
        inject_mid_turn(&h.keep, &h.db, &taker.session, h.now + 1., |_| false),
        Some(false)
    );
    assert!(
        h.state().pending,
        "failed flush must keep state.pending = true"
    );
    assert!(
        store::has_addressed_signal(&h.keep, &taker.session),
        "failed flush must keep addressed signal intact"
    );
    assert!(
        !h.db.briefed(&taker.session).unwrap(),
        "failed flush must not mark session briefed"
    );

    // Advancing the room term during write prevents ack_pending from clearing the newer term.
    assert_eq!(
        inject_mid_turn(&h.keep, &h.db, &taker.session, h.now + 2., |_| {
            let mut next = h.state();
            next.term = 5;
            next.pending = true;
            save(&h.keep, &h.room, &next).unwrap();
            true
        }),
        Some(true)
    );
    assert!(
        h.state().pending,
        "ack_pending must not clear pending after term changed from 4 to 5"
    );

    // Reset briefed so the final delivery tests the clean term 5 ack.
    assert_eq!(
        inject_mid_turn(&h.keep, &h.db, &taker.session, h.now + 3., |_| true),
        Some(true)
    );
    assert!(
        !h.state().pending,
        "successful flush on matching (term, provider, session) must clear pending"
    );
    assert!(
        h.db.briefed(&taker.session).unwrap(),
        "successful flush must mark session briefed"
    );
}

#[test]
fn h4_manual_take_with_multiple_live_runs_posts_one_decision_item() {
    let h = Harness::new();
    let old = h.origin(Provider::Claude, "h4-old-lead");
    h.join_live(&old, store::Mode::Interactive, h.now - 1200.);
    h.save_lead(&old, h.now - 1200., false, false);

    let w1 = h.origin(Provider::Agy, "h4-worker-1");
    let w2 = h.origin(Provider::Agy, "h4-worker-2");
    h.join_live(&w1, store::Mode::Headless, h.now - 1200.);
    h.join_live(&w2, store::Mode::Headless, h.now - 1200.);
    let r1 = h.register_waiting_run(&old, "00000000-0000-0000-0000-000000000401", &w1.session);
    let r2 = h.register_waiting_run(&old, "00000000-0000-0000-0000-000000000402", &w2.session);

    let taker = h.origin(Provider::Agy, "h4-new-lead");
    let taker_chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: taker.clone(),
        },
        &taker_chain,
        false,
    )
    .unwrap();

    let sql = rusqlite::Connection::open(store::default_path(&h.keep)).unwrap();
    let decision_count: i64 = sql
        .query_row(
            "SELECT COUNT(*) FROM bridge_items WHERE room = ?1 AND kind = 'decision'",
            [&h.room],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        decision_count, 1,
        "one take must post one decision item regardless of live run count"
    );

    for run_id in [&r1.id, &r2.id] {
        for sid in [&taker.session, &old.session] {
            let has_lead: bool = sql
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_participants WHERE run = ?1 AND session = ?2 AND role = 'lead')",
                    [run_id, sid],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                has_lead,
                "participant role='lead' missing for session {sid} on run {run_id}"
            );
        }
    }
}

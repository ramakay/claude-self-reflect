use super::*;
use serde_json::json;

#[path = "handoff_feed_tests.rs"]
mod feed_tests;
#[path = "handoff_meter_tests.rs"]
mod meter_tests;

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
            .note_verified_human(&origin.session, mode, mode == store::Mode::Interactive, at)
            .unwrap();
        let model = match origin.provider {
            Provider::Pi => {
                unreachable!("Pi is independent and has no routed lane or provider hook")
            }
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
            Provider::Pi => "pi",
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
            .note_verified_human(&origin.session, mode, mode == store::Mode::Interactive, at)
            .unwrap();
        let model = match origin.provider {
            Provider::Pi => {
                unreachable!("Pi is independent and has no routed lane or provider hook")
            }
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

/// `inject` as the next hook: retried while busy with nothing written (`next_hook`).
fn deliver(h: &Harness, o: &Origin, mut write: impl FnMut(&str) -> bool) -> bool {
    let hook = |w: &std::cell::Cell<bool>| {
        inject(&h.keep, &h.room, o, |b| {
            w.set(true);
            write(b)
        })
    };
    super::review_tests::next_hook(hook, |sent| *sent)
}

/// `inject_mid_turn` as the next hook, retried the same way.
fn deliver_mid(
    h: &Harness,
    sid: &str,
    now: f64,
    mut write: impl FnMut(&str) -> bool,
) -> Option<bool> {
    let hook = |w: &std::cell::Cell<bool>| {
        inject_mid_turn(&h.keep, &h.db, sid, now, |b| {
            w.set(true);
            write(b)
        })
    };
    // `None` means no pending handoff, not a busy lock: never retried.
    super::review_tests::next_hook(hook, |sent| *sent != Some(false))
}

#[test]
fn headless_winner_ending_before_pickup_cancels_pending() {
    let h = Harness::new();
    let winner = h.origin(Provider::Agy, "headless-winner");
    h.join_live(&winner, store::Mode::Headless, h.now);
    h.save_lead(&winner, h.now, true, true);
    let mut state = h.state();
    state.mode = Some(store::Mode::Headless);
    save(&h.keep, &h.room, &state).unwrap();

    ended(&h.keep, &h.room, &winner.session).unwrap();
    let ended = h.state();
    assert!(
        !ended.pending,
        "headless end must cancel the pending handoff"
    );
    assert_eq!(ended.pending_outcome.as_deref(), Some("cancelled_on_end"));
    monitor::poll(&h.keep, &h.projects, ended.lease_until.unwrap() + 1.);
    assert!(!h.state().pending);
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
        ctx.contains("lead moved from codex-lead (Codex, low-code, 12% left) to claude-busy (Claude, busy-cla, 88% left)"),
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
    h.db.finish_turn(&h.room, &idle_lead, "stale-turn", None, h.now - 2699.)
        .unwrap();

    h.db.publish_at(
        PublishRequest {
            room: h.room.clone(),
            origin: idle_lead.clone(),
            kind: ItemKind::Blocker,
            summary: "No live lead candidate.".into(),
            data: json!({"auto_handoff": true, "monitor": true, "turn_id": "stale-turn"}),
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
    h2.db
        .finish_turn(&h2.room, &idle_agy, "stale-agy-turn", None, h2.now - 2699.)
        .unwrap();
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
fn h3_quiet_session_after_turn_end_is_idle_in_team_and_rejected_by_election() {
    let h = Harness::new();
    let stale_at = h.now - 4200.;
    let agy_idle = h.origin(Provider::Agy, "agy-9030f49f");
    h.join_live(&agy_idle, store::Mode::Interactive, stale_at);
    h.db.begin_turn(&h.room, &agy_idle, "open-0733", Some("07:33 ask"), stale_at)
        .unwrap();
    h.save_lead(&agy_idle, stale_at, false, false);
    h.db.finish_turn(&h.room, &agy_idle, "open-0733", None, stale_at + 1.)
        .unwrap();

    // All three readers agree about a quiet live window after its turn ends.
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
        "completed turn from 70 min ago must read idle"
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
        "completed turn must not bypass election idle check: {:?}",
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
fn h1_failed_hook_flush_consumes_the_claim_without_marking_briefed() {
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "flush-taker");
    h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    store::touch_addressed_signal(&h.keep, &taker.session);

    assert_eq!(
        deliver_mid(&h, &taker.session, h.now + 1., |_| false),
        Some(false)
    );
    assert!(
        !h.state().pending,
        "a failed output must not release a claimed term for replay"
    );
    assert!(
        store::has_addressed_signal(&h.keep, &taker.session),
        "failed flush must keep addressed signal intact"
    );
    assert!(
        !h.db.briefed(&taker.session).unwrap(),
        "failed flush must not mark session briefed"
    );
}

#[test]
fn h1_superseding_term_during_write_keeps_its_pending_handoff() {
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "superseded-taker");
    h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    assert_eq!(
        deliver_mid(&h, &taker.session, h.now + 2., |_| {
            let mut next = h.state();
            next.term += 1;
            next.pending = true;
            save(&h.keep, &h.room, &next).unwrap();
            true
        }),
        Some(true)
    );
    assert!(
        h.state().pending,
        "finishing the old hook must preserve the superseding term"
    );
}

#[test]
fn h1_successful_mid_turn_pickup_marks_the_recipient_briefed() {
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "successful-taker");
    h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    assert_eq!(
        deliver_mid(&h, &taker.session, h.now + 3., |_| true),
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

#[test]
fn h5_launcher_keeps_control_after_lead_moves_and_ps_labels_launcher() {
    let h = Harness::new();
    let anchor = scope::ancestor_chain(scope::current_ppid())
        .into_iter()
        .next()
        .expect("ancestor process info");
    let a = h.origin(Provider::Claude, "h5-launcher-a");
    store::explicit_join(
        &h.db,
        &h.room,
        &a,
        Some((anchor.pid, anchor.started_at_us)),
        h.now - 1200.,
    )
    .unwrap();
    h.db.note_verified_human(&a.session, store::Mode::Interactive, true, h.now - 1200.)
        .unwrap();
    observe_model(&h.db, &a, Some("claude-opus-5-5")).unwrap();
    h.save_lead(&a, h.now - 1200., false, false);

    let w_live = h.origin(Provider::Agy, "h5-worker-live");
    let w_done = h.origin(Provider::Agy, "h5-worker-done");
    h.join_live(&w_live, store::Mode::Headless, h.now - 1200.);
    h.join_live(&w_done, store::Mode::Headless, h.now - 1200.);
    let make_run = |key: &str, worker_sid: &str| {
        let id = run_state::run_id(&h.room, &a, key);
        let mut run = h.register_waiting_run(&a, &id, worker_sid);
        run.task_key = key.into();
        run_state::save(&h.keep, &run).unwrap();
        run
    };
    let r_live = make_run("h5-live", &w_live.session);
    run_state::emit(&h.keep, &r_live, ItemKind::Task, "Task H5 live", false).unwrap();
    let r_done = make_run("h5-done", &w_done.session);
    run_state::emit(&h.keep, &r_done, ItemKind::Task, "Task H5 done", false).unwrap();
    run_state::update(&h.keep, &r_done.id, |r| {
        r.state = "done".into();
        Ok(())
    })
    .unwrap();

    // Move room lead to B while A is idle past the take window.
    let b = h.origin(Provider::Agy, "h5-room-lead-b");
    let b_chain = h.join_live(&b, store::Mode::Interactive, h.now);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: b.clone(),
        },
        &b_chain,
        false,
    )
    .unwrap();

    struct CallerGuard;
    impl CallerGuard {
        fn set(room: &str, origin: &Origin) -> Self {
            CALLER_OVERRIDE.with(|c| *c.borrow_mut() = Some((room.to_owned(), origin.clone())));
            Self
        }
    }
    impl Drop for CallerGuard {
        fn drop(&mut self) {
            CALLER_OVERRIDE.with(|c| *c.borrow_mut() = None);
        }
    }

    let c = h.origin(Provider::Codex, "h5-unrelated-c");
    h.join_live(&c, store::Mode::Interactive, h.now);

    let ask_id = run_state::emit_numbered(
        &h.keep,
        &run_state::read(&h.keep, &r_live.id).unwrap(),
        ItemKind::Ask,
        "Which port for H5?",
        true,
        Some(1),
    )
    .unwrap();

    // Caller A (launcher) retains resume, grant/control, steer/answer, and stop after lead moves to B.
    {
        let _guard = CallerGuard::set(&h.room, &a);
        let mut r_live_loaded = run_state::read(&h.keep, &r_live.id).unwrap();
        adopt_resume(&h.keep, &mut r_live_loaded)
            .expect("launcher A must be allowed to resume its own run after lead moved to B");
        let mut r_done_loaded = run_state::read(&h.keep, &r_done.id).unwrap();
        adopt_resume(&h.keep, &mut r_done_loaded)
            .expect("launcher A must be allowed to resume its dormant run too");

        assert!(
            require_run_control(&h.keep, &r_live_loaded)
                .unwrap()
                .is_launcher
        );
        let expected_lead = r_live_loaded.lead.clone();
        crate::bridge::run_cli::with_write_authority(
            &h.keep,
            &r_live.id,
            &expected_lead,
            |r, _| {
                let ans_id = run_state::emit_locked(
                    &h.keep,
                    r,
                    ItemKind::Answer,
                    "Use port 8080.",
                    false,
                    Some(1),
                )?;
                r.last_item = ans_id;
                Ok(())
            },
        )
        .unwrap();

        let sql = rusqlite::Connection::open(store::default_path(&h.keep)).unwrap();
        let (ans_origin, acked): (String, bool) = sql
            .query_row(
                "SELECT i.origin_session, q.answered_at IS NOT NULL
                 FROM bridge_items i
                 JOIN bridge_run_questions q ON q.item = ?1
                 WHERE i.room = ?2 AND i.kind = 'answer'
                 ORDER BY i.seq DESC LIMIT 1",
                [&ask_id, &h.room],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            ans_origin, a.session,
            "launcher reply must be attributed to launcher A"
        );
        assert!(acked, "launcher reply must ack worker's numbered question");
    }

    // Room lead B also keeps control over runs in the room.
    {
        let _guard = CallerGuard::set(&h.room, &b);
        let r_live_loaded = run_state::read(&h.keep, &r_live.id).unwrap();
        assert!(
            !require_run_control(&h.keep, &r_live_loaded)
                .unwrap()
                .is_launcher
        );
        let expected_lead = r_live_loaded.lead.clone();
        crate::bridge::run_cli::with_write_authority(
            &h.keep,
            &r_live.id,
            &expected_lead,
            |_, _| Ok(()),
        )
        .unwrap();
    }

    // Unrelated peer C is still refused.
    {
        let _guard = CallerGuard::set(&h.room, &c);
        let mut r_live_loaded = run_state::read(&h.keep, &r_live.id).unwrap();
        let err = adopt_resume(&h.keep, &mut r_live_loaded)
            .unwrap_err()
            .to_string();
        assert!(err.contains("is the room lead."), "got: {err}");
    }

    // `ps_rows` keeps room lead distinct from launcher and labels the launcher cleanly.
    let rows = crate::bridge::run_cli::ps_rows(&h.keep).unwrap();
    let row = rows.iter().find(|r| r["run"] == r_live.id).unwrap();
    assert_eq!(row["lead"]["session"], b.session);
    assert_eq!(row["launcher"]["session"], a.session);
    assert!(
        row["launcher_label"]
            .as_str()
            .unwrap_or("")
            .contains("Claude Code"),
        "expected launcher_label for Claude Code: {row}"
    );

    // Launcher A can stop its live run and is recorded in stopped_by.
    let mut sleeper = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = sleeper.id();
    let proc_info = scope::proc_info(pid).unwrap();
    let argv = run_state::argv_after_exec(pid, |a| a == "sleep 30");
    run_state::update(&h.keep, &r_live.id, |r| {
        r.pid = pid;
        r.start = proc_info.started_at_us;
        r.argv = argv.clone();
        Ok(())
    })
    .unwrap();
    {
        let _guard = CallerGuard::set(&h.room, &a);
        run_state::stop_by_caller(&h.keep, &r_live.id).unwrap();
    }
    let _ = sleeper.wait();
    let stopped = run_state::read(&h.keep, &r_live.id).unwrap();
    assert_eq!(stopped.state, "stopped");
    assert_eq!(
        stopped
            .stopped_by
            .as_ref()
            .and_then(|s| s.session.as_deref()),
        Some(a.session.as_str())
    );
}

#[test]
fn replayed_unmatched_agy_stop_leaves_the_next_turn_open() {
    let h = Harness::new();
    let worker = h.origin(Provider::Agy, "agy-stop-replay");
    h.join_live(&worker, store::Mode::Interactive, h.now);
    let peer = h.origin(Provider::Claude, "reply-reader");
    h.join_live(&peer, store::Mode::Interactive, h.now);
    let stop = |at| {
        h.db.finish_turn(&h.room, &worker, "turn:123", Some("Finished A"), at)
            .unwrap();
    };
    h.db.begin_turn(&h.room, &worker, "a", Some("first"), h.now)
        .unwrap();
    stop(h.now + 1.);
    assert!(h
        .db
        .open_turn_key(&h.room, &worker.session)
        .unwrap()
        .is_none());
    h.db.begin_turn(&h.room, &worker, "b", Some("second"), h.now + 2.)
        .unwrap();
    stop(h.now + 3.);
    assert_eq!(
        h.db.open_turn_key(&h.room, &worker.session)
            .unwrap()
            .as_deref(),
        Some("b")
    );
    let (_, card) =
        h.db.pane_room_snapshot(&h.room, None, 20, h.now + 4.)
            .unwrap();
    let replies: Vec<_> = card
        .turns
        .iter()
        .flat_map(|t| {
            t.items
                .iter()
                .filter(|v| v.item.is_peer_reply())
                .map(|_| t.prompt.as_deref())
        })
        .collect();
    assert_eq!(replies, [Some("first")]);
}

#[test]
fn h3_review_late_finish_turn_preserves_newer_open_turn_and_agy_closes_single_open() {
    let h = Harness::new();
    let sql = rusqlite::Connection::open(store::default_path(&h.keep)).unwrap();
    let ended = |sid: &str, key: &str| -> Option<f64> {
        sql.query_row(
            "SELECT ended_at FROM bridge_turns WHERE room = ?1 AND session = ?2 AND key = ?3",
            [&h.room, sid, key],
            |r| r.get(0),
        )
        .unwrap()
    };

    // Claude: A ended, B open, late finish_turn(A) must keep B open.
    let claude = h.origin(Provider::Claude, "h3-r2-claude");
    h.join_live(&claude, store::Mode::Interactive, h.now - 30.);
    h.db.begin_turn(&h.room, &claude, "turn-a", Some("A"), h.now - 30.)
        .unwrap();
    h.db.finish_turn(&h.room, &claude, "turn-a", Some("done A"), h.now - 25.)
        .unwrap();
    h.db.begin_turn(&h.room, &claude, "turn-b", Some("B"), h.now - 10.)
        .unwrap();
    h.db.finish_turn(&h.room, &claude, "turn-a", None, h.now)
        .unwrap();
    assert!(
        ended(&claude.session, "turn-b").is_none(),
        "late finish_turn(A) must keep live turn B open for Claude"
    );
    assert!(super::super::standing::active_turns(&h.db, &h.room, h.now)
        .unwrap()
        .contains(&claude.session));

    // Agy: A already exists (ended), B open, late finish_turn(A) must keep B open.
    let agy = h.origin(Provider::Agy, "h3-r2-agy");
    h.join_live(&agy, store::Mode::Interactive, h.now - 30.);
    h.db.begin_turn(&h.room, &agy, "agy-a", Some("A"), h.now - 30.)
        .unwrap();
    h.db.finish_turn(&h.room, &agy, "agy-a", Some("done A"), h.now - 25.)
        .unwrap();
    h.db.begin_turn(&h.room, &agy, "agy-b", Some("B"), h.now - 10.)
        .unwrap();
    h.db.finish_turn(&h.room, &agy, "agy-a", None, h.now)
        .unwrap();
    assert!(
        ended(&agy.session, "agy-b").is_none(),
        "late finish_turn(A) must keep live turn B open for Agy"
    );

    // Agy mismatched fallback key closes ONLY the single newest open turn started <= now.
    let agy2 = h.origin(Provider::Agy, "h3-r2-agy2");
    h.join_live(&agy2, store::Mode::Interactive, h.now - 30.);
    h.db.begin_turn(&h.room, &agy2, "t2", Some("newer"), h.now - 10.)
        .unwrap();
    sql.execute(
        "INSERT INTO bridge_turns (room, session, key, provider, started_at, updated_at)
         VALUES (?1, ?2, 't1', 'agy', ?3, ?3)",
        rusqlite::params![&h.room, &agy2.session, h.now - 30.],
    )
    .unwrap();
    h.db.finish_turn(&h.room, &agy2, "turn:fallback", Some("done"), h.now)
        .unwrap();
    assert!(
        ended(&agy2.session, "t2").is_some(),
        "agy mismatched-key Stop must close the newest open turn (t2)"
    );
    assert!(
        ended(&agy2.session, "t1").is_none(),
        "agy mismatched-key Stop must close at most one open turn, leaving older t1 open"
    );
}

#[test]
fn manual_take_and_post_tool_use_print_one_handoff() {
    for pending_self in [false, true] {
        let h = Harness::new();
        let taker = h.origin(Provider::Claude, "manual-taker");
        let chain = h.join_live(&taker, store::Mode::Interactive, h.now);
        if pending_self {
            h.save_lead(&taker, h.now, true, true);
        }
        store::touch_addressed_signal(&h.keep, &taker.session);
        let caller = BoundCaller {
            room: h.room.clone(),
            origin: taker.clone(),
        };
        let input = crate::hooks::HookInput {
            session_id: Some(taker.session.clone()),
            tool_name: Some("Read".into()),
            ..Default::default()
        };
        let mut copies = 0;
        assert!(
            take_and_deliver(&h.keep, &h.projects, &h.db, &caller, &chain, true, |text| {
                // The room lock is released. Fire PostToolUse before the manual writer prints.
                let handoff = h.state().handoff;
                let mut bytes = Vec::new();
                if crate::bridge::claude::deliver_mid_turn_at(&h.keep, &input, &mut bytes, h.now) {
                    let hook: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let block = hook["hookSpecificOutput"]["additionalContext"]
                        .as_str()
                        .unwrap();
                    copies += usize::from(block.starts_with(&handoff));
                }
                assert!(text.starts_with(&handoff));
                copies += 1;
                true
            })
            .unwrap()
        );
        assert_eq!(copies, 1, "pending_self={pending_self}");
        assert!(!h.state().pending);
    }
}

#[test]
fn repeat_manual_take_after_hook_pickup_returns_report_without_rearming() {
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "repeat-taker");
    let chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    let original = h.state();
    assert!(deliver(&h, &taker, |_| true));
    let caller = BoundCaller {
        room: h.room.clone(),
        origin: taker.clone(),
    };
    let repeat = take(&h.keep, &h.projects, &h.db, &caller, &chain, false).unwrap();
    assert_eq!(repeat, original.handoff);
    assert_eq!(h.state().term, original.term);
    assert!(!inject(&h.keep, &h.room, &taker, |_| true));
}

#[test]
fn h1_review_same_recipient_manual_take_clears_pending_and_survives_pickup_timeout() {
    let h = Harness::new();
    let x = h.origin(Provider::Claude, "h1-r2-self-x");
    let x_chain = h.join_live(&x, store::Mode::Interactive, h.now);
    let y = h.origin(Provider::Agy, "h1-r2-other-y");
    h.join_live(&y, store::Mode::Interactive, h.now);

    // Pending automatic handoff already targeting X, with waiting work and pickup window elapsed.
    h.save_lead(&x, h.now - 10., true, true);
    store::touch_addressed_signal(&h.keep, &x.session);
    let _run = h.register_waiting_run(&x, "00000000-0000-0000-0000-000000000801", "worker-801");

    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: x.clone(),
        },
        &x_chain,
        false,
    )
    .unwrap();

    assert!(
        !h.state().pending,
        "same-recipient manual take must clear pending"
    );
    assert!(
        !store::has_addressed_signal(&h.keep, &x.session),
        "same-recipient manual take must clear addressed signal when no addressed item waits"
    );

    // Advance past the 10-min pickup timeout (even without a prompt hook); X must stay lead.
    poll_once(&h.keep, &h.projects, h.now + 660.);
    poll_once(&h.keep, &h.projects, h.now + 720.);
    assert_eq!(
        h.state().lead,
        x,
        "lead must stay with X past pickup timeout after X ran manual take"
    );
}

#[test]
fn h1_review_manual_take_keeps_pending_on_announce_or_flush_failure_and_never_creates_presence() {
    let h = Harness::new();
    let old = h.origin(Provider::Claude, "h1-r2-old");
    h.join_live(&old, store::Mode::Interactive, h.now - 1000.);
    h.save_lead(&old, h.now - 1000., false, false);

    // Caller has no bridge_presence row at all.
    let taker = h.origin(Provider::Claude, "h1-r2-taker-no-presence");
    let proc_info = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &h.db,
        &h.room,
        &taker,
        Some((proc_info.pid, proc_info.started_at_us)),
        h.now,
    )
    .unwrap();
    fs::create_dir_all(h.keep.join("usage")).unwrap();
    fs::write(
        h.keep.join("usage").join(format!("{}.json", taker.session)),
        json!({"at": h.now, "model": {"id": "claude-opus-5-5"}}).to_string(),
    )
    .unwrap();
    observe_model(&h.db, &taker, Some("claude-opus-5-5")).unwrap();
    let taker_chain = vec![scope::ProcInfo {
        comm: "claude".into(),
        ..proc_info
    }];

    // 1. Announce failure on manual take keeps pending = true, briefed = false, signal intact,
    //    and never inserts a synthetic headless presence row.
    {
        let _fail = fail_announce_once_guard();
        let err = take(
            &h.keep,
            &h.projects,
            &h.db,
            &BoundCaller {
                room: h.room.clone(),
                origin: taker.clone(),
            },
            &taker_chain,
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("injected announce failure"),
            "unexpected error: {err:#}"
        );
    }
    assert!(
        h.state().pending,
        "announce failure on manual take must keep state.pending = true"
    );
    assert!(
        store::has_addressed_signal(&h.keep, &taker.session),
        "announce failure on manual take must keep addressed signal set"
    );
    assert!(
        !h.db.briefed(&taker.session).unwrap(),
        "announce failure on manual take must not mark briefed"
    );
    assert_eq!(
        super::super::standing::presence_mode(&h.db, &taker.session).unwrap(),
        None,
        "manual take must never insert a headless presence row when caller has none"
    );

    // Next hook prompt (inject) delivers the handoff once and clears pending.
    let mut delivered = Vec::new();
    assert!(deliver(&h, &taker, |block| {
        delivered.push(block.to_owned());
        true
    }));
    assert_eq!(delivered.len(), 1);
    assert!(!h.state().pending);
    assert!(!inject(&h.keep, &h.room, &taker, |_| true));

    // 2. Output flush failure (deliver returns false) on manual take keeps pending = true,
    //    signal set, briefed = false, and next inject delivers once.
    let taker2 = h.origin(Provider::Agy, "h1-r2-taker2");
    let taker2_chain = h.join_live(&taker2, store::Mode::Interactive, h.now);
    let flushed = take_and_deliver(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: taker2.clone(),
        },
        &taker2_chain,
        true,
        |_| false,
    )
    .unwrap();
    assert!(!flushed);
    assert!(
        h.state().pending,
        "flush failure on manual take must keep state.pending = true"
    );
    assert!(
        store::has_addressed_signal(&h.keep, &taker2.session),
        "flush failure on manual take must keep addressed signal set"
    );
    assert!(
        !h.db.briefed(&taker2.session).unwrap(),
        "flush failure on manual take must not mark briefed"
    );
    let mut delivered2 = Vec::new();
    assert!(deliver(&h, &taker2, |block| {
        delivered2.push(block.to_owned());
        true
    }));
    assert_eq!(delivered2.len(), 1);
    assert!(!h.state().pending);
    assert!(!inject(&h.keep, &h.room, &taker2, |_| true));
}

#[test]
fn h1_superseding_term_keeps_its_signal_and_delivers_its_own_copy() {
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "h1-r2-ack-fail");
    h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    let mut rec = h.state();
    rec.term = 4;
    save(&h.keep, &h.room, &rec).unwrap();
    store::touch_addressed_signal(&h.keep, &taker.session);

    // The old response flushes while the next term becomes pending.
    let ok = deliver(&h, &taker, |_| {
        let mut next = h.state();
        next.term = 5;
        next.pending = true;
        save(&h.keep, &h.room, &next).unwrap();
        true
    });
    assert!(ok, "the old response flushed");
    assert!(
        store::has_addressed_signal(&h.keep, &taker.session),
        "the next term must keep its addressed signal"
    );
    assert!(
        !h.db.briefed(&taker.session).unwrap(),
        "inject leaves the prompt adapter responsible for marking the session briefed"
    );
    assert!(h.state().pending);

    let mut retried = Vec::new();
    assert_eq!(
        deliver_mid(&h, &taker.session, h.now + 1., |block| {
            retried.push(block.to_owned());
            true
        }),
        Some(true)
    );
    assert_eq!(retried.len(), 1);
    assert!(!h.state().pending);
    assert!(!store::has_addressed_signal(&h.keep, &taker.session));
    let raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path(&h.keep, &h.room)).unwrap()).unwrap();
    assert_eq!(
        raw.get("pending_outcome").and_then(|v| v.as_str()),
        Some("picked_up"),
        "successful ack must record pending_outcome = picked_up"
    );

    // Interactive session end cancels pending distinctly from picked_up.
    h.save_lead(&taker, h.now + 2., true, true);
    ended(&h.keep, &h.room, &taker.session).unwrap();
    let ended_rec = h.state();
    assert!(!ended_rec.pending);
    assert!(ended_rec.ended);
    let raw_end: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path(&h.keep, &h.room)).unwrap()).unwrap();
    assert_eq!(
        raw_end.get("pending_outcome").and_then(|v| v.as_str()),
        Some("cancelled_on_end"),
        "session-end cancellation must record pending_outcome = cancelled_on_end"
    );
}

#[test]
fn held_recipient_lock_defers_to_the_next_hook_within_hook_busy() {
    let h = Harness::new();
    let winner = h.origin(Provider::Claude, "locked-winner");
    h.join_live(&winner, store::Mode::Interactive, h.now);
    h.save_lead(&winner, h.now, true, true);
    let lock = recipient_delivery_lock(&h.keep, &winner.session)
        .unwrap()
        .unwrap();
    let start = std::time::Instant::now();
    assert!(!inject(&h.keep, &h.room, &winner, |_| panic!(
        "recipient locked"
    )));
    let elapsed = start.elapsed();
    // The lock stays held for the whole call, so a hook that blocked on it would not
    // return. HOOK_BUSY bounds the lock wait only; the call also reads the room record
    // and the store, which took 16-28 ms under a parallel `cargo test --lib` on the
    // Studio.
    assert!(
        elapsed < store::HOOK_BUSY * 5,
        "contended hook took {elapsed:?}"
    );
    assert!(h.state().pending);
    // Unlock the file description itself, including any descriptor inherited by a fork.
    lock.unlock().unwrap();
    assert!(deliver(&h, &winner, |_| true));
    assert!(!h.state().pending);
}

#[test]
fn r3_claim_contention_counts_both_hook_writers_and_the_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let h = Harness::new();
    let winner = h.origin(Provider::Claude, "claim-contended");
    h.join_live(&winner, store::Mode::Interactive, h.now);
    h.save_lead(&winner, h.now, true, true);
    let lock = room_lock(&h.keep, &h.room, false).unwrap();
    let writes = AtomicUsize::new(0);
    let write = |_: &str| {
        writes.fetch_add(1, Ordering::SeqCst);
        true
    };
    std::thread::scope(|s| {
        let prompt = s.spawn(|| inject(&h.keep, &h.room, &winner, write));
        let mid = s.spawn(|| inject_mid_turn(&h.keep, &h.db, &winner.session, h.now, write));
        assert!(!prompt.join().unwrap());
        assert_eq!(mid.join().unwrap(), Some(false));
    });
    assert!(h.state().pending);
    assert_eq!(
        writes.load(Ordering::SeqCst),
        0,
        "a busy room cannot authorize a write"
    );
    lock.unlock().unwrap();
    assert!(deliver(&h, &winner, write));
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert!(!h.state().pending);
}

#[test]
fn r3_claim_agy_returns_one_json_response_per_hook() {
    let h = Harness::new();
    let winner = h.origin(Provider::Agy, "agy-one-response");
    h.join_live(&winner, store::Mode::Interactive, h.now);
    h.save_lead(&winner, h.now, true, true);
    store::touch_addressed_signal(&h.keep, &winner.session);
    store::touch_enrolled_marker(&h.keep, &winner.session);
    let input = crate::bridge::agy::AgyHookInput {
        conversation_id: Some(winner.session.clone()),
        invocation_num: Some(1),
        ..Default::default()
    };
    let invoke = || {
        let mut out = Vec::new();
        let sent =
            crate::bridge::agy::handle_hook_at(&h.keep, "pre-invocation", &input, &mut out, h.now)
                .unwrap();
        (
            sent,
            serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
        )
    };
    let lock = room_lock(&h.keep, &h.room, false).unwrap();
    assert_eq!(invoke(), (false, json!({})));
    lock.unlock().unwrap();
    // Retry only the busy answer: not sent and an empty response.
    let busy = |out: &(bool, serde_json::Value)| *out == (false, json!({}));
    let (sent, response) = super::review_tests::next_hook(|_| invoke(), |out| !busy(out));
    assert!(sent);
    assert!(response["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap()
        .contains("Synthetic handoff"));
    assert_eq!(invoke(), (false, json!({})));
}

#[test]
fn h1_review_concurrent_deliveries_emit_once_and_contended_lock_stays_in_budget() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Barrier,
    };

    // Part 1: Two concurrent deliveries to the same recipient must emit at most once.
    let h = Harness::new();
    let taker = h.origin(Provider::Claude, "h1-r2-concurrent");
    h.join_live(&taker, store::Mode::Interactive, h.now);
    h.save_lead(&taker, h.now, true, true);
    store::touch_addressed_signal(&h.keep, &taker.session);

    let emits = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|scope| {
        let h_ref = &h;
        let taker_ref = &taker;
        let emits1 = Arc::clone(&emits);
        let b1 = Arc::clone(&barrier);
        scope.spawn(move || {
            b1.wait();
            let _ = inject(&h_ref.keep, &h_ref.room, taker_ref, |_| {
                emits1.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(60));
                true
            });
        });
        let emits2 = Arc::clone(&emits);
        let b2 = Arc::clone(&barrier);
        scope.spawn(move || {
            b2.wait();
            let _ = inject_mid_turn(
                &h_ref.keep,
                &h_ref.db,
                &taker_ref.session,
                h_ref.now + 1.,
                |_| {
                    emits2.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    true
                },
            );
        });
    });
    assert_eq!(
        emits.load(Ordering::SeqCst),
        1,
        "two concurrent delivery hooks for one recipient must emit only once"
    );
    assert!(!h.state().pending);

    // Part 2: Contended room lock keeps hook inside budget (< 80 ms, not 24 x 10 ms),
    // keeps signal + pending intact, and a later hook delivers cleanly once unlocked.
    let taker2 = h.origin(Provider::Agy, "h1-r2-contended");
    h.join_live(&taker2, store::Mode::Interactive, h.now + 2.);
    h.save_lead(&taker2, h.now + 2., true, true);
    store::touch_addressed_signal(&h.keep, &taker2.session);

    let held_lock = room_lock(&h.keep, &h.room, false).unwrap();
    let notice = PendingNotice::Winner(h.state().term);
    let t_ack = std::time::Instant::now();
    assert!(
        claim_pending(&h.keep, Some(&h.db), &h.room, &taker2, notice).is_err(),
        "contended room lock must error quickly instead of waiting on a full lock"
    );
    let ack_elapsed = t_ack.elapsed();
    assert!(
        ack_elapsed < std::time::Duration::from_millis(100),
        "contended claim took {ack_elapsed:?}, exceeding bounded lock budget"
    );
    let ok = inject(&h.keep, &h.room, &taker2, |_| panic!("room locked"));
    assert!(!ok, "a contended claim must return false for retry");
    assert!(
        store::has_addressed_signal(&h.keep, &taker2.session),
        "a contended claim must keep the addressed signal set"
    );
    assert!(h.state().pending);

    held_lock.unlock().unwrap();
    assert!(
        deliver(&h, &taker2, |_| true),
        "later hook after room lock release must deliver and clear pending"
    );
    assert!(!h.state().pending);
    assert!(!store::has_addressed_signal(&h.keep, &taker2.session));
}

#[test]
fn h4_review_unannounced_manual_move_retried_by_monitor_and_reaches_worker() {
    let h = Harness::new();
    let old = h.origin(Provider::Claude, "h4-r2-old");
    h.join_dead(&old, store::Mode::Interactive, h.now - 1800.);
    h.save_lead(&old, h.now - 1800., false, false);

    let worker = h.origin(Provider::Agy, "h4-r2-worker");
    h.join_live(&worker, store::Mode::Headless, h.now);
    let r = h.register_waiting_run(
        &old,
        "00000000-0000-0000-0000-000000000499",
        &worker.session,
    );
    run_state::save(&h.keep, &r).unwrap();

    let taker = h.origin(Provider::Claude, "h4-r2-taker");
    let taker_chain = h.join_live(&taker, store::Mode::Interactive, h.now);
    {
        let _fail = fail_announce_once_guard();
        let err = take(
            &h.keep,
            &h.projects,
            &h.db,
            &BoundCaller {
                room: h.room.clone(),
                origin: taker.clone(),
            },
            &taker_chain,
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("injected announce failure"),
            "unexpected err: {err:#}"
        );
    }
    assert!(!h.state().announced);

    let sql = rusqlite::Connection::open(store::default_path(&h.keep)).unwrap();
    let decision_count = || -> i64 {
        sql.query_row(
            "SELECT COUNT(*) FROM bridge_items WHERE room = ?1 AND kind = 'decision'",
            [&h.room],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(decision_count(), 0);

    // Monitor retries unannounced manual transfers and posts exactly one item.
    poll_once(&h.keep, &h.projects, h.now + 5.);
    poll_once(&h.keep, &h.projects, h.now + 10.);
    assert!(
        h.state().announced,
        "monitor must retry and announce unannounced manual take"
    );
    assert_eq!(
        decision_count(),
        1,
        "monitor must publish exactly one lead-moved item per term"
    );

    // Worker gets signal + move notice in both prompt push and mid-turn push.
    assert!(
        store::has_addressed_signal(&h.keep, &worker.session),
        "live worker session must receive addressed signal for lead move"
    );
    let pushed = h.db.select_for_push(&worker.session, h.now + 10.).unwrap();
    assert!(
        pushed
            .iter()
            .any(|i| i.kind == ItemKind::Decision && i.summary.contains("Lead moved from")),
        "worker prompt push must include lead-moved decision item: {pushed:?}"
    );
    h.db.begin_turn(&h.room, &worker, "w-turn-1", Some("work"), h.now + 10.)
        .unwrap();
    let mid =
        h.db.prepare_mid_turn_push(&worker.session, "w-turn-1", h.now + 10.)
            .unwrap();
    assert!(
        mid.as_ref()
            .is_some_and(|(text, _)| text.contains("Lead moved from")),
        "worker mid-turn push must include lead-moved decision item: {mid:?}"
    );
}

#[test]
fn h5_review_displaced_non_launcher_cannot_persist_grant() {
    let h = Harness::new();
    let a = h.origin(Provider::Claude, "h5-r2-launcher-a");
    h.join_live(&a, store::Mode::Interactive, h.now - 1200.);
    h.save_lead(&a, h.now - 1200., false, false);

    let worker = h.origin(Provider::Agy, "h5-r2-worker");
    h.join_live(&worker, store::Mode::Headless, h.now - 1200.);
    let run_id = run_state::run_id(&h.room, &a, "h5-r2-key");
    let mut run = h.register_waiting_run(&a, &run_id, &worker.session);
    run.task_key = "h5-r2-key".into();
    run_state::save(&h.keep, &run).unwrap();

    // Non-launcher B takes lead (term 2), passes initial check, then is displaced by C (term 3).
    let b = h.origin(Provider::Agy, "h5-r2-lead-b");
    let b_chain = h.join_live(&b, store::Mode::Interactive, h.now - 600.);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: b.clone(),
        },
        &b_chain,
        true,
    )
    .unwrap();
    {
        CALLER_OVERRIDE.with(|cell| *cell.borrow_mut() = Some((h.room.clone(), b.clone())));
        assert!(require_run_control(&h.keep, &run).is_ok());
        CALLER_OVERRIDE.with(|cell| *cell.borrow_mut() = None);
    }

    let c = h.origin(Provider::Codex, "h5-r2-lead-c");
    let c_chain = h.join_live(&c, store::Mode::Interactive, h.now);
    take(
        &h.keep,
        &h.projects,
        &h.db,
        &BoundCaller {
            room: h.room.clone(),
            origin: c.clone(),
        },
        &c_chain,
        true,
    )
    .unwrap();

    // Displaced non-launcher B must be refused under the room lock before persisting a grant.
    {
        CALLER_OVERRIDE.with(|cell| *cell.borrow_mut() = Some((h.room.clone(), b.clone())));
        let res = super::super::run_cli::apply_grant(&h.keep, &run.id, "command(echo ok)");
        CALLER_OVERRIDE.with(|cell| *cell.borrow_mut() = None);
        assert!(
            res.is_err(),
            "displaced non-launcher B must not persist grant: {res:?}"
        );
    }
    assert!(
        run_state::read(&h.keep, &run.id).unwrap().grants.is_empty(),
        "refused grant must leave run.grants empty"
    );

    // Current lead C succeeds and logs/uses its current term.
    {
        CALLER_OVERRIDE.with(|cell| *cell.borrow_mut() = Some((h.room.clone(), c.clone())));
        let (_, _, _, term) =
            super::super::run_cli::apply_grant(&h.keep, &run.id, "command(echo ok)").unwrap();
        CALLER_OVERRIDE.with(|cell| *cell.borrow_mut() = None);
        assert_eq!(term, h.state().term);
    }
    assert_eq!(
        run_state::read(&h.keep, &run.id).unwrap().grants,
        vec!["command(echo ok)".to_owned()]
    );
}

#[test]
fn quiet_claude_turn_uses_process_identity_for_pane_team_take_and_election() {
    use crate::companion::bridge_view::{load_snapshot, BridgeTurnStatus};

    let h = Harness::new();
    let at = h.now - 1200.;
    let lead = h.origin(Provider::Claude, "quiet-claude");
    h.join_live(&lead, store::Mode::Interactive, at);
    h.save_lead(&lead, at, false, false);
    h.db.begin_turn(&h.room, &lead, "quiet", Some("long tool"), at)
        .unwrap();

    let check_pane = |expected| {
        let (_, card) =
            h.db.pane_room_snapshot(&h.room, Some(&lead.session), 20, h.now)
                .unwrap();
        let working_since = card.activity[&lead.session].working_since;
        assert_eq!(
            working_since,
            (expected == BridgeTurnStatus::Working).then_some(at)
        );
        let pane = load_snapshot(&h.keep, &h.repo, &lead.session, h.now);
        let turn = pane.turns.iter().find(|t| t.prompt == "long tool").unwrap();
        assert_eq!(turn.status, expected);
        let busy = pane
            .team
            .iter()
            .any(|m| m.session == lead.session && m.state == "busy");
        assert_eq!(busy, expected == BridgeTurnStatus::Working);
    };
    check_pane(BridgeTurnStatus::Working);
    assert!(check_idle_in(Some(&h.keep), &h.db, &h.room, &h.state(), h.now).is_err());
    let policy = policy::Policy::load(&h.keep).unwrap();
    let candidates = candidates::gather(
        &h.keep,
        &h.db,
        &h.room,
        None,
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
    let candidate = candidates
        .iter()
        .find(|c| c.origin.as_ref() == Some(&lead))
        .unwrap();
    assert!(candidate.filters.can_turn.is_ok());

    // A reused PID has the wrong start time and cannot keep the old turn active.
    h.join_dead(&lead, store::Mode::Interactive, at);
    assert!(!super::super::standing::active_turns(&h.db, &h.room, h.now)
        .unwrap()
        .contains(&lead.session));
    check_pane(BridgeTurnStatus::Done);
    assert!(check_idle_in(Some(&h.keep), &h.db, &h.room, &h.state(), h.now).is_ok());
}

#[test]
fn h3_review_running_tool_past_900s_stays_active_and_eligible() {
    let h = Harness::new();
    let lead = h.origin(Provider::Claude, "h3-r2-long-tool");
    h.join_live(&lead, store::Mode::Interactive, h.now - 901.);
    h.save_lead(&lead, h.now - 901., false, false);

    // Begin a turn 1000 s ago with a tool still running 901 s after its last update.
    h.db.begin_turn(
        &h.room,
        &lead,
        "long-tool",
        Some("running cargo"),
        h.now - 1000.,
    )
    .unwrap();
    h.db.record_turn_tool(&h.room, &lead, "long-tool", Some("Bash"), h.now - 901.)
        .unwrap();

    assert!(
        super::super::standing::active_turns(&h.db, &h.room, h.now)
            .unwrap()
            .contains(&lead.session),
        "turn with non-null running_tool past 900 s must stay active"
    );
    assert!(
        check_idle_in(Some(&h.keep), &h.db, &h.room, &h.state(), h.now).is_err(),
        "live lead running a 901 s tool call must keep take eligibility protection"
    );
    let (_, card) = h.db.pane_room_snapshot(&h.room, None, 20, h.now).unwrap();
    assert!(
        card.activity
            .get(&lead.session)
            .and_then(|a| a.working_since)
            .is_some(),
        "pane room_turns must report working_since for a 901 s running tool"
    );

    // Once finished (running_tool cleared and ended_at set), it becomes idle again.
    h.db.finish_turn(&h.room, &lead, "long-tool", Some("done"), h.now - 901.)
        .unwrap();
    assert!(!super::super::standing::active_turns(&h.db, &h.room, h.now)
        .unwrap()
        .contains(&lead.session));
    assert!(check_idle_in(Some(&h.keep), &h.db, &h.room, &h.state(), h.now).is_ok());
}

#[test]
fn h2_review_monitor_decision_excluded_from_pane_event_id_and_driver_blocker_tagged() {
    let h = Harness::new();
    let lead = h.origin(Provider::Claude, "h2-r2-lead");
    h.join_live(&lead, store::Mode::Interactive, h.now);

    // Baseline normal item sets event_id = ";item:<baseline_seq>".
    h.db.publish_at(
        PublishRequest {
            room: h.room.clone(),
            origin: lead.clone(),
            kind: ItemKind::Decision,
            summary: "Human decision".into(),
            data: json!({}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "human-dec:1".into(),
            caused_by: None,
            observed_at: h.now,
            ttl_secs: None,
        },
        Some(&h.keep),
        None,
        h.now,
    )
    .unwrap();
    let (_, baseline_card) = h.db.pane_room_snapshot(&h.room, None, 20, h.now).unwrap();
    let baseline_eid = baseline_card
        .activity
        .get(&lead.session)
        .and_then(|a| a.event_id.clone())
        .expect("baseline decision must produce event_id");

    // Observed monitor decision must NOT advance pane MAX(seq) event_id.
    h.db.publish_at(
        PublishRequest {
            room: h.room.clone(),
            origin: lead.clone(),
            kind: ItemKind::Decision,
            summary: "Auto lead move".into(),
            data: json!({"monitor": true}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: "lead-moved:test-mon".into(),
            caused_by: None,
            observed_at: h.now + 1.,
            ttl_secs: None,
        },
        Some(&h.keep),
        None,
        h.now + 1.,
    )
    .unwrap();
    let (_, after_mon_card) =
        h.db.pane_room_snapshot(&h.room, None, 20, h.now + 1.)
            .unwrap();
    assert_eq!(
        after_mon_card
            .activity
            .get(&lead.session)
            .and_then(|a| a.event_id.as_deref()),
        Some(baseline_eid.as_str()),
        "observed monitor decision must not advance pane MAX(seq) event_id"
    );

    // Seat driver blocker carries {"monitor": true} and does not advance pane event_id.
    drive::publish_driver_item(
        &h.keep,
        &h.db,
        &h.room,
        lead.clone(),
        ItemKind::Blocker,
        "Seat paused on gate".into(),
        None,
        None,
        None,
        "seat-blocker:h2".into(),
        h.now + 2.,
    )
    .unwrap();
    let sql = rusqlite::Connection::open(store::default_path(&h.keep)).unwrap();
    let raw_data: String = sql
        .query_row(
            "SELECT data FROM bridge_items WHERE room = ?1 AND kind = 'blocker'",
            [&h.room],
            |r| r.get(0),
        )
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw_data).unwrap();
    assert_eq!(
        parsed.get("monitor").and_then(|v| v.as_bool()),
        Some(true),
        "seat driver blocker must carry monitor: true marker (got {raw_data})"
    );
    let (_, after_blocker_card) =
        h.db.pane_room_snapshot(&h.room, None, 20, h.now + 2.)
            .unwrap();
    assert_eq!(
        after_blocker_card
            .activity
            .get(&lead.session)
            .and_then(|a| a.event_id.as_deref()),
        Some(baseline_eid.as_str()),
        "seat driver monitor blocker must not advance pane MAX(seq) event_id"
    );
}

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

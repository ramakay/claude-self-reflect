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

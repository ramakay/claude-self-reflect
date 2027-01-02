//! Tests for `brief.rs` (NEWSESSION1, design Appendix B: T1, T2, T9, T12, T14, and the engine
//! half of T3). Owner: worker T. Written before E's step 3: every test that needs `build` or
//! `deliver_once` is `#[ignore]`d with the step that makes it pass, and `-- --ignored` shows each
//! one failing on I1 (the `todo!()` bodies).
//!
//! FORMAT PINS the brief must meet (they come from design section 3; E builds to them):
//! - the first line holds `CSR BRIDGE room brief`; the block ends with `[[CSR:BRIDGE]]`;
//! - parts in order: lead (its label), owner's window (`item::short_sid` of the session), live
//!   runs (by label), open tasks (by `data.task`), the owner's asks (quoted), one next line;
//! - the next line says `follow` for a live lead, `csr_bridge_take_lead` (then the engine's own
//!   absolute path) for a take, and `does not take` for a headless session;
//! - 3 runs shown, 5 tasks shown, the newest 3 asks shown; the older ones never appear.
use super::*;
use crate::bridge::{
    item::{self, ItemKind, Origin, Provider, Trust},
    lead, run_state, scope,
    store::{self, BridgeStore, Mode, PublishRequest},
};
use crate::companion::private;
use serde_json::json;
use std::{collections::BTreeSet, fs, path::PathBuf};

/// A valid room id (`r_` and 12 hex digits): published items validate it.
const ROOM: &str = "r_b21ef0c0de01";
const MIN: f64 = 60.;
const HOUR: f64 = 3600.;

fn me_pid() -> (u32, i64) {
    let p = scope::proc_info(std::process::id()).unwrap();
    (p.pid, p.started_at_us)
}

struct Room {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    db: BridgeStore,
    now: f64,
}

impl Room {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            _tmp: tmp,
            keep,
            db,
            now: store::now_secs(),
        }
    }

    fn origin(&self, provider: Provider, session: &str) -> Origin {
        Origin {
            provider,
            session: session.into(),
            worktree: "/repo".into(),
        }
    }

    /// Enroll `o` (alive: bound to this test process) with a presence row and eligible model.
    fn join(&self, o: &Origin, mode: Mode, human_at: Option<f64>) {
        let (pid, start) = me_pid();
        store::explicit_join(&self.db, ROOM, o, Some((pid, start)), self.now - 5.).unwrap();
        self.db
            .note_presence(&o.session, mode, false, self.now - 5.)
            .unwrap();
        if let Some(at) = human_at {
            self.db.note_presence(&o.session, mode, true, at).unwrap();
        }
        match o.provider {
            Provider::Pi => {
                unreachable!("Pi is independent and has no routed lane or provider hook")
            }
            Provider::Claude => {
                fs::create_dir_all(self.keep.join("usage")).unwrap();
                fs::write(
                    self.keep.join("usage").join(format!("{}.json", o.session)),
                    json!({"at": self.now, "model": {"id": "claude-opus-5-5"}}).to_string(),
                )
                .unwrap();
            }
            Provider::Codex => {
                lead::observe_model(&self.db, o, Some("gpt-6.2-astra")).unwrap();
            }
            Provider::Agy => {
                lead::observe_model(&self.db, o, Some("gemini-4-neon-high")).unwrap();
            }
        }
    }

    fn record(&self, lead: &Origin, ended: bool, pending: bool, handoff: &str, mode: &str) {
        let rec = json!({
            "lead": lead, "info": null, "launchers": {}, "since": self.now - HOUR,
            "ended": ended, "closing_note": "", "handoff": handoff, "pending": pending,
            "announced": true, "room": ROOM, "available": {}, "checked_at": self.now - HOUR,
            "duties": {}, "labels": {}, "previous": [], "observers": {}, "automatic": false,
            "force_hold": false, "blocked_since": null, "recovering": {}, "mode": mode
        });
        private::ensure_dir(&self.keep.join("bridge-leads"), &self.keep).unwrap();
        let path = self
            .keep
            .join("bridge-leads")
            .join(blake3::hash(ROOM.as_bytes()).to_hex().as_str());
        private::write_atomic(&path, &rec.to_string(), &self.keep).unwrap();
        // Passes today: the engine's own reader parses the fixture.
        assert!(lead::record(&self.keep, ROOM).unwrap().is_some());
    }

    /// A live run (this process) in the room; its state file is what `run_state::list` reads.
    fn run(&self, label: &str, conversation: &str, lead: &Origin) -> PathBuf {
        let id = uuid::Uuid::new_v4().to_string();
        let (pid, start) = me_pid();
        let directory = self.keep.join("run-work").join(&id);
        fs::create_dir_all(&directory).unwrap();
        let run: run_state::Run = serde_json::from_value(json!({
            "id": id, "room": ROOM, "lead": lead, "worktree": "/repo", "directory": directory,
            "lane": "fixture", "provider": "codex", "label": label, "model": "fixture",
            "created": self.now - 10. * MIN, "task_key": label, "conversation": conversation,
            "pid": pid, "start": start, "argv": "", "state": "running", "detail": "",
            "last_item": "", "grants": [], "before": [], "after": [], "attempt": 1
        }))
        .unwrap();
        run_state::save(&self.keep, &run).unwrap();
        run_state::control(&self.keep, &id)
            .unwrap()
            .join("state.json")
    }

    fn task(&self, by: &Origin, label: &str, status: &str, summary: &str, age: f64) {
        self.db
            .publish(
                PublishRequest {
                    room: ROOM.into(),
                    origin: by.clone(),
                    kind: ItemKind::Task,
                    summary: summary.into(),
                    data: json!({"task": label, "status": status}),
                    to: None,
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: format!("{label}:{status}"),
                    caused_by: None,
                    observed_at: self.now - age,
                    ttl_secs: None,
                },
                Some(&self.keep),
            )
            .unwrap();
    }

    fn prompt(&self, by: &Origin, key: &str, text: &str, age: f64) {
        self.db
            .begin_turn(ROOM, by, key, Some(text), self.now - age)
            .unwrap();
    }

    fn build(&self, me: &Origin, mode: Mode) -> Option<String> {
        build(&self.keep, &self.db, ROOM, me, mode, self.now).unwrap()
    }

    /// Every path under the keep, so a test can say "no file was created".
    fn files(&self) -> BTreeSet<PathBuf> {
        fn walk(dir: &std::path::Path, out: &mut BTreeSet<PathBuf>) {
            for e in fs::read_dir(dir).into_iter().flatten().flatten() {
                out.insert(e.path());
                if e.path().is_dir() {
                    walk(&e.path(), out);
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(&self.keep, &mut out);
        out
    }
}

/// The populated room of T1: a live interactive Claude lead, the viewer (an interactive Codex
/// session), the owner's window (an interactive agy session that typed last), 2 live runs,
/// 7 open tasks (plus one done) and 5 owner prompts.
struct Populated {
    r: Room,
    lead: Origin,
    me: Origin,
    owner: Origin,
}

fn populated(long: bool) -> Populated {
    let r = Room::new();
    let lead = r.origin(Provider::Claude, "leadclde-0000-0000");
    let me = r.origin(Provider::Codex, "mecodex1-0000-0000");
    let owner = r.origin(Provider::Agy, "ownrwin1-0000-0000");
    r.join(&lead, Mode::Interactive, Some(r.now - 600.));
    r.join(&me, Mode::Interactive, None);
    r.join(&owner, Mode::Interactive, Some(r.now - 20.));
    r.record(&lead, false, false, "", "interactive");
    let pad = if long {
        " ".to_owned() + &"w".repeat(150)
    } else {
        String::new()
    };
    for (i, label) in ["RUNLBL1", "RUNLBL2"].into_iter().enumerate() {
        r.run(&format!("{label}{pad}"), &format!("worker-{i}"), &lead);
    }
    for i in 1..=7 {
        // The pinned field is `data.task`, so that is what the long fixture pads (a brief that
        // prints labels only must still overflow); the summary carries the same text.
        let label = if long {
            format!("TSKA{i}-{}", "t".repeat(200))
        } else {
            format!("TSKA{i}")
        };
        r.task(
            &lead,
            &label,
            "queued",
            &format!("{label} build it"),
            100. + f64::from(i),
        );
    }
    r.task(&lead, "TSKDONE", "queued", "TSKDONE older work", 300.);
    r.task(&lead, "TSKDONE", "done", "TSKDONE older work", 50.);
    for i in 1..=5 {
        let pad = if long {
            " ".to_owned() + &"q".repeat(300)
        } else {
            String::new()
        };
        let by = if i % 2 == 0 { &owner } else { &lead };
        r.prompt(
            by,
            &format!("k{i}"),
            &format!("ASKQ{i} please do the thing{pad}"),
            500. - f64::from(i) * 60.,
        );
    }
    Populated { r, lead, me, owner }
}

fn pos(block: &str, needle: &str) -> usize {
    block
        .find(needle)
        .unwrap_or_else(|| panic!("`{needle}` missing from the brief:\n{block}"))
}

fn count(block: &str, needles: impl IntoIterator<Item = String>) -> usize {
    needles.into_iter().filter(|n| block.contains(n)).count()
}

fn next_line(block: &str) -> String {
    block
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.contains("[[CSR:BRIDGE]]"))
        .unwrap()
        .to_lowercase()
}

// ---- T1 ------------------------------------------------------------------------------------

#[test]
fn a_populated_room_gets_every_part_in_order_within_budget() {
    let p = populated(false);
    let block = p.r.build(&p.me, Mode::Interactive).expect("a brief is due");
    assert!(block.len() <= BRIEF_MAX_BYTES, "{} bytes", block.len());
    assert!(block
        .lines()
        .next()
        .unwrap()
        .contains("CSR BRIDGE room brief"));
    assert!(block.trim_end().ends_with("[[CSR:BRIDGE]]"), "{block}");
    // The parts, in design order.
    let at = [
        pos(&block, "CSR BRIDGE room brief"),
        pos(&block, "Claude"),
        pos(&block, &item::short_sid(&p.owner.session)),
        pos(&block, "RUNLBL1"),
        pos(&block, "TSKA"),
        pos(&block, "ASKQ"),
    ];
    assert!(
        at.windows(2).all(|w| w[0] < w[1]),
        "order {at:?} in\n{block}"
    );
    assert!(
        block.to_lowercase().contains("live"),
        "the lead's standing: {block}"
    );
    assert!(block.contains("RUNLBL2"), "both live runs: {block}");
    let next = next_line(&block);
    assert!(next.contains("follow"), "{next}");
    // 5 of 7 open tasks, never the done one; the newest 3 asks, never the older 2.
    assert_eq!(
        count(&block, (1..=7).map(|i| format!("TSKA{i}"))),
        5,
        "{block}"
    );
    assert!(!block.contains("TSKDONE"));
    for shown in ["ASKQ3", "ASKQ4", "ASKQ5"] {
        assert!(block.contains(shown), "{shown} in\n{block}");
    }
    for hidden in ["ASKQ1", "ASKQ2"] {
        assert!(!block.contains(hidden), "{hidden} in\n{block}");
    }
}

#[test]
fn over_budget_tasks_give_way_first_and_the_lead_owner_and_next_lines_never() {
    let p = populated(true);
    let block = p.r.build(&p.me, Mode::Interactive).unwrap();
    assert!(block.len() <= BRIEF_MAX_BYTES, "{} bytes", block.len());
    assert!(block.trim_end().ends_with("[[CSR:BRIDGE]]"));
    assert!(block.contains("Claude"), "lead line: {block}");
    assert!(
        block.contains(&item::short_sid(&p.owner.session)),
        "owner line: {block}"
    );
    assert!(next_line(&block).contains("follow"), "{block}");
    // Give-way order: tasks first, then asks, then runs. Read as implications, so any cut that
    // honors the order passes. The padded fixture is over budget (so something is cut) whether
    // the brief prints task labels or summaries.
    let tasks = count(&block, (1..=7).map(|i| format!("TSKA{i}")));
    let asks = count(&block, (3..=5).map(|i| format!("ASKQ{i}")));
    let runs = count(&block, (1..=2).map(|i| format!("RUNLBL{i}")));
    assert!(tasks < 5, "tasks were not cut: {tasks} in\n{block}");
    assert!(
        asks == 3 || tasks == 0,
        "an ask was dropped while {tasks} tasks stayed:\n{block}"
    );
    assert!(
        runs == 2 || asks == 0,
        "a run was dropped while {asks} asks stayed:\n{block}"
    );
    assert!(
        !block.contains("ASKQ1") && !block.contains("ASKQ2"),
        "{block}"
    );
    // More live runs than fit: three are named, never the whole fleet; still within the cap.
    for i in 3..=6 {
        p.r.run(
            &format!("RUNLBL{i} {}", "w".repeat(150)),
            &format!("worker-{i}"),
            &p.lead,
        );
    }
    let block = p.r.build(&p.me, Mode::Interactive).unwrap();
    assert!(block.len() <= BRIEF_MAX_BYTES, "{} bytes", block.len());
    assert!(
        count(&block, (1..=6).map(|i| format!("RUNLBL{i}"))) <= 3,
        "{block}"
    );
    assert!(block.contains(&item::short_sid(&p.owner.session)));
    assert!(next_line(&block).contains("follow"));
}

#[test]
fn the_next_line_names_the_take_tool_then_the_engine_path_and_what_a_refusal_means() {
    let p = populated(false);
    // The lead ended: an interactive viewer takes it.
    p.r.record(&p.lead, true, false, "", "interactive");
    p.r.db.mark_session_left(&p.lead.session, p.r.now).unwrap();
    let block = p.r.build(&p.me, Mode::Interactive).unwrap();
    let tool = pos(&block, "csr_bridge_take_lead");
    let exe = std::env::current_exe().unwrap();
    let path = pos(&block, exe.to_str().unwrap());
    assert!(
        tool < path,
        "the MCP tool first, then the absolute path:\n{block}"
    );
    assert!(
        block.to_lowercase().contains("refus"),
        "what a refusal means:\n{block}"
    );
    assert!(block.to_lowercase().contains("gone") || block.to_lowercase().contains("ended"));
}

#[test]
fn a_headless_session_gets_the_brief_and_is_told_it_does_not_take() {
    let p = populated(false);
    p.r.record(&p.lead, true, false, "", "interactive");
    p.r.db.mark_session_left(&p.lead.session, p.r.now).unwrap();
    let block = p.r.build(&p.me, Mode::Headless).unwrap();
    assert!(next_line(&block).contains("does not take"), "{block}");
    assert!(!block.contains("csr_bridge_take_lead"), "{block}");
}

// ---- T2 ------------------------------------------------------------------------------------

#[test]
fn a_solo_room_gets_no_brief_and_creates_no_file() {
    let r = Room::new();
    let me = r.origin(Provider::Codex, "mecodex1-0000-0000");
    r.join(&me, Mode::Interactive, Some(r.now));
    let before = r.files();
    assert_eq!(r.build(&me, Mode::Interactive), None);
    let mut wrote = false;
    assert!(!deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &me,
        Mode::Interactive,
        r.now,
        |_| {
            wrote = true;
            true
        }
    ));
    assert!(!wrote, "a solo user pays 0 bytes");
    assert!(
        !r.db.briefed(&me.session).unwrap(),
        "a solo room is not marked briefed"
    );
    assert_eq!(r.files(), before);
}

#[test]
fn bridge_off_or_a_vendor_not_consented_gets_no_brief_and_creates_no_file() {
    // Control: the populated room does get a brief.
    let p = populated(false);
    assert!(p.r.build(&p.me, Mode::Interactive).is_some());
    let before = p.r.files();
    // The kill switch (CSR_NO_BRIDGE), thread-local in tests.
    {
        let _off = scope::KillSwitchForTest::set(true);
        assert_eq!(p.r.build(&p.me, Mode::Interactive), None);
        let mut wrote = false;
        assert!(!deliver_once(
            &p.r.keep,
            &p.r.db,
            ROOM,
            &p.me,
            Mode::Interactive,
            p.r.now,
            |_| {
                wrote = true;
                true
            }
        ));
        assert!(!wrote);
    }
    // The bridge switched off in bridge.json.
    scope::set_enabled(&p.r.keep, false, "test", &[Provider::Codex]).unwrap();
    assert_eq!(p.r.build(&p.me, Mode::Interactive), None);
    // The bridge on, but this viewer's vendor is not consented.
    scope::set_enabled(&p.r.keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    assert_eq!(p.r.build(&p.me, Mode::Interactive), None);
    let after = p.r.files();
    let made: Vec<_> = after.difference(&before).collect();
    assert!(made.is_empty(), "no file was created: {made:?}");
}

/// `CSR_BRIDGE_RUN` is process-wide (also read by `lead::take`); setting it here broke briefs
/// and takes in parallel `cargo test` threads (CI 12-01). The thread-local stand-in keeps it here.
#[test]
fn a_managed_run_gets_no_brief() {
    let p = populated(false);
    assert!(p.r.build(&p.me, Mode::Interactive).is_some(), "control");
    super::MANAGED_RUN.with(|m| m.set(true));
    let got = p.r.build(&p.me, Mode::Interactive);
    super::MANAGED_RUN.with(|m| m.set(false));
    assert_eq!(got, None);
}

// ---- T9: the owner's asks ------------------------------------------------------------------

#[test]
fn owner_asks_come_only_from_interactive_sessions_and_are_cleaned() {
    let p = populated(false);
    // Newer than every ask in `populated`, none of which may appear.
    let scripted = p.r.origin(Provider::Codex, "exechead-0000-0000");
    p.r.join(&scripted, Mode::Headless, None);
    p.r.prompt(&scripted, "k1", "HEADLESSPROMPT run the export", 4.);
    let wrapper = p.r.origin(Provider::Codex, "tuiwrap1-0000-0000");
    p.r.join(&wrapper, Mode::Interactive, None);
    p.r.prompt(&wrapper, "k1", "# AGENTS.md instructions for /repo", 3.);
    let worker = p.r.origin(Provider::Codex, "workerx1-0000-0000");
    p.r.join(&worker, Mode::Interactive, None); // a run worker, however its row reads
    p.r.run("RUNLBL9", &worker.session, &p.lead);
    p.r.prompt(&worker, "k1", "WORKERPROMPT implement item four", 2.);
    // A prompt stored raw, as an older binary or a bug could: the brief must clean it itself.
    let canary = format!("sk-ant-{}", "A1b2C3d4E5".repeat(3));
    p.r.db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO bridge_turns (room, session, key, provider, prompt, started_at, updated_at)
                 VALUES (?1, ?2, 'kc', 'claude', ?3, ?4, ?4)",
                rusqlite::params![ROOM, p.lead.session, format!("rotate {canary} today"), p.r.now - 1.],
            )?;
            Ok(())
        })
        .unwrap();
    let block = p.r.build(&p.me, Mode::Interactive).unwrap();
    assert!(
        !block.contains("HEADLESSPROMPT"),
        "a headless prompt is never an ask:\n{block}"
    );
    assert!(!block.contains("# AGENTS.md instructions"), "{block}");
    assert!(
        !block.contains("WORKERPROMPT"),
        "a run worker's prompt is never an ask:\n{block}"
    );
    assert!(
        !block.contains(&canary) && !block.contains("sk-ant-"),
        "{block}"
    );
    assert!(
        block.contains("Details withheld")
            || block.contains("[redacted]")
            || block.contains("[secret"),
        "the secret hit leaves a marker, not the text:\n{block}"
    );
    // The interactive asks that remain still show (newest first, 3 in all).
    assert!(
        block.contains("ASKQ5") && block.contains("ASKQ4"),
        "{block}"
    );
    assert!(block.len() <= BRIEF_MAX_BYTES);
}

// ---- T3, the engine half: once per session id ----------------------------------------------

#[test]
fn deliver_once_writes_one_block_per_session_id_and_marks_it_after_the_flush() {
    let p = populated(false);
    let (r, me) = (&p.r, &p.me);
    let mut out = Vec::new();
    // A flush that fails does not mark the session: the next prompt tries again.
    assert!(!deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        me,
        Mode::Interactive,
        r.now,
        |_| false
    ));
    assert!(!r.db.briefed(&me.session).unwrap());
    // First prompt: one block.
    assert!(deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        me,
        Mode::Interactive,
        r.now,
        |b| {
            out.push(b.to_owned());
            true
        }
    ));
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("CSR BRIDGE room brief") && out[0].len() <= BRIEF_MAX_BYTES);
    assert!(r.db.briefed(&me.session).unwrap());
    // Prompts 2 and 3: none, and the writer is not called.
    for k in 0..2 {
        let called = std::cell::Cell::new(false);
        assert!(!deliver_once(
            &r.keep,
            &r.db,
            ROOM,
            me,
            Mode::Interactive,
            r.now + 60. * f64::from(k + 1),
            |_| {
                called.set(true);
                true
            }
        ));
        assert!(!called.get());
    }
    // A new session id (a clear, a fresh start) gets one block again.
    let fresh = r.origin(Provider::Codex, "mecodex2-0000-0000");
    r.join(&fresh, Mode::Interactive, None);
    let mut again = 0;
    assert!(deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &fresh,
        Mode::Interactive,
        r.now,
        |_| {
            again += 1;
            true
        }
    ));
    assert_eq!(again, 1);
}

#[test]
fn a_pending_handoff_wins_the_prompt_and_counts_as_the_brief() {
    let p = populated(false);
    let r = &p.r;
    // Me is the new lead, with a handoff waiting.
    r.record(
        &p.me,
        false,
        true,
        "HANDOFFTEXT Lead moved here.\n[[CSR:BRIDGE]]",
        "interactive",
    );
    let mut blocks = Vec::new();
    assert!(deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &p.me,
        Mode::Interactive,
        r.now,
        |b| {
            blocks.push(b.to_owned());
            true
        }
    ));
    assert_eq!(blocks.len(), 1, "one block on this prompt");
    assert!(blocks[0].contains("HANDOFFTEXT"), "{}", blocks[0]);
    assert!(!blocks[0].contains("CSR BRIDGE room brief"));
    assert!(
        r.db.briefed(&p.me.session).unwrap(),
        "the handoff counts as the session's brief"
    );
    // The next prompt: neither the handoff nor the room brief again.
    assert!(!deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &p.me,
        Mode::Interactive,
        r.now + MIN,
        |_| true
    ));
}

#[test]
fn the_room_brief_replaces_the_512_byte_push_on_that_prompt_and_its_items_stay_pending() {
    let p = populated(false);
    let r = &p.r;
    // An addressed item that the 512 B push would deliver on this prompt.
    r.db.publish(
        PublishRequest {
            room: ROOM.into(),
            origin: p.owner.clone(),
            kind: ItemKind::Ask,
            summary: "PUSHITEM please look".into(),
            data: json!({}),
            to: Some(p.me.session.clone()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: "push-1".into(),
            caused_by: None,
            observed_at: r.now - 5.,
            ttl_secs: None,
        },
        Some(&r.keep),
    )
    .unwrap();
    let mut blocks = Vec::new();
    assert!(deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &p.me,
        Mode::Interactive,
        r.now,
        |b| {
            blocks.push(b.to_owned());
            true
        }
    ));
    assert_eq!(blocks.len(), 1, "one block on this prompt");
    assert!(blocks[0].contains("CSR BRIDGE room brief"), "{}", blocks[0]);
    assert!(
        !blocks[0].contains("PUSHITEM"),
        "the push does not run on this prompt"
    );
    assert!(
        r.db.has_pending_addressed(&p.me.session, r.now).unwrap(),
        "the push's items stay pending"
    );
}

// ---- T12, T14 ------------------------------------------------------------------------------

#[test]
fn twenty_briefs_leave_the_run_tables_and_state_files_alone() {
    let p = populated(false);
    let r = &p.r;
    let states: Vec<PathBuf> = r
        .files()
        .into_iter()
        .filter(|f| f.file_name().is_some_and(|n| n == "state.json"))
        .filter(|f| f.starts_with(r.keep.join("bridge-control")))
        .collect();
    assert_eq!(states.len(), 2, "control: the fixture's two live runs");
    let tables = [
        "bridge_runs",
        "bridge_run_items",
        "bridge_run_questions",
        "bridge_participants",
    ];
    let snapshot = || -> (Vec<i64>, Vec<Vec<u8>>) {
        (
            tables
                .iter()
                .map(|t| {
                    r.db.with_conn(|c| {
                        Ok(c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |x| x.get(0))?)
                    })
                    .unwrap()
                })
                .collect(),
            states.iter().map(|s| fs::read(s).unwrap()).collect(),
        )
    };
    let before = snapshot();
    for _ in 0..20 {
        assert!(r.build(&p.me, Mode::Interactive).is_some());
    }
    for i in 0..20 {
        let who = r.origin(Provider::Codex, &format!("briefed{i:02}-0000"));
        r.join(&who, Mode::Interactive, None);
        assert!(deliver_once(
            &r.keep,
            &r.db,
            ROOM,
            &who,
            Mode::Interactive,
            r.now,
            |_| true
        ));
    }
    assert_eq!(snapshot(), before);
}

#[test]
#[ignore = "perf, run by name: needs E step 3 and an idle machine (5 ms p99); not in the commit gate"]
fn the_hook_cost_is_one_indexed_read_after_the_first_prompt() {
    let p = populated(false);
    let r = &p.r;
    let first = std::time::Instant::now();
    assert!(deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &p.me,
        Mode::Interactive,
        r.now,
        |_| true
    ));
    let first = first.elapsed();
    assert!(first.as_millis() <= 150, "first prompt: {first:?}");
    let mut taken: Vec<std::time::Duration> = (0..1000)
        .map(|_| {
            let t = std::time::Instant::now();
            assert!(!deliver_once(
                &r.keep,
                &r.db,
                ROOM,
                &p.me,
                Mode::Interactive,
                r.now,
                |_| true
            ));
            t.elapsed()
        })
        .collect();
    taken.sort();
    let p99 = taken[989];
    assert!(p99.as_millis() <= 5, "p99 of 1,000 later prompts: {p99:?}");
}

// ---- guard that passes on I1 ---------------------------------------------------------------

#[test]
fn the_brief_cap_is_under_both_vendor_limits() {
    // Claude Code spills hook output over 10,000 characters; Codex's default is about 2,500
    // tokens (four bytes each). One brief must sit well under both.
    assert_eq!(BRIEF_MAX_BYTES, 2048);
}

// ---- last active carries its day -------------------------------------------------------------

/// The sample view read on 2026-11-26 21:53 UTC, with the lead and the owner last active
/// `lead_ago` and `owner_ago` seconds before the read.
fn dated_block(lead_ago: f64, owner_ago: f64) -> String {
    crate::companion::recall::with_utc_dates(|| {
        let mut v = sample_view();
        v.lead.as_mut().unwrap().last_active = v.read_at - lead_ago;
        v.owner.as_mut().unwrap().at = v.read_at - owner_ago;
        render(&v)
    })
}

#[test]
fn last_active_today_stays_a_bare_clock_time() {
    let block = dated_block(100., 50.);
    assert!(
        block.contains("last active 21:51 UTC."),
        "same-day clock time: {block}"
    );
    assert!(block.contains("last prompt 21:52 UTC."), "{block}");
}

#[test]
fn last_active_on_an_earlier_day_names_the_day() {
    // Lead last active 2026-11-24 21:51 (a Tuesday); the owner's prompt, 2026-11-25 21:52.
    let block = dated_block(2. * 86_400. + 100., 86_400. + 50.);
    assert!(
        block.contains("last active Tue 11-24 21:51 UTC."),
        "an earlier day carries its date: {block}"
    );
    assert!(
        block.contains("last prompt Wed 11-25 21:52 UTC."),
        "{block}"
    );
}

#[test]
fn worker_model_and_unknown_model_get_not_eligible_next_line() {
    let p = populated(false);
    p.r.record(&p.lead, true, false, "", "interactive");
    p.r.db.mark_session_left(&p.lead.session, p.r.now).unwrap();
    // Worker-class Codex model (sol) cannot lead.
    lead::observe_model(&p.r.db, &p.me, Some("gpt-6.2-sol")).unwrap();
    let block = p.r.build(&p.me, Mode::Interactive).unwrap();
    assert!(block.contains(
        "Next: this session's model does not lead. Report to the lead and work on the open task."
    ));
    let data = view(&p.r.keep, &p.r.db, ROOM, &p.me, Mode::Interactive, p.r.now)
        .unwrap()
        .unwrap();
    assert_eq!(data.verdict, Verdict::NotEligible);

    // Unknown Claude model (no usage file) cannot lead.
    let unknown_claude = p.r.origin(Provider::Claude, "unknown-claude-0000");
    store::explicit_join(&p.r.db, ROOM, &unknown_claude, Some(me_pid()), p.r.now).unwrap();
    p.r.db
        .note_presence(&unknown_claude.session, Mode::Interactive, true, p.r.now)
        .unwrap();
    let block2 = p.r.build(&unknown_claude, Mode::Interactive).unwrap();
    assert!(block2.contains("Next: this session's model does not lead."));
}

#[test]
fn brief_advises_taking_lead_for_codex_model_found_only_in_rollout() {
    let r = Room::new();
    let sid = "019b1234-5678-7000-8000-000000000002";
    let me = r.origin(Provider::Codex, sid);
    // Room::join would also record a model in bridge_session_models.
    store::explicit_join(&r.db, ROOM, &me, Some(me_pid()), r.now - 5.).unwrap();
    r.db.note_presence(sid, Mode::Interactive, true, r.now)
        .unwrap();
    r.task(&me, "CHECK1", "queued", "Check the build", 1.);
    assert!(lead::identity::load(&r.db, &me).unwrap().model.is_none());

    let sessions = r._tmp.path().join(".codex/sessions/2026/12/01");
    fs::create_dir_all(&sessions).unwrap();
    let meta = json!({"type": "session_meta", "payload": {"id": sid}});
    let context =
        json!({"type": "turn_context", "payload": {"model": "gpt-6.2-astra", "effort": "high"}});
    fs::write(
        sessions.join(format!("rollout-2026-12-01T16-00-00-{sid}.jsonl")),
        format!("{meta}\n{context}\n"),
    )
    .unwrap();

    let block = r
        .build(&me, Mode::Interactive)
        .expect("brief for open work");
    assert!(
        block.contains("Next: take. The lead is unassigned."),
        "{block}"
    );
}

#[test]
fn between_turns_lead_renders_lease_end_and_term() {
    crate::companion::recall::with_utc_dates(|| {
        let mut v = sample_view();
        let l = v.lead.as_mut().unwrap();
        l.standing = Standing::BetweenTurns;
        l.mode = Mode::Headless;
        l.last_active = v.read_at - 300.;
        l.lease_until = Some(v.read_at + 600.);
        l.lease_source = Some("default: no published TTL".into());
        l.term = Some(7);
        let block = render(&v);
        assert!(block.contains("between turns (headless), lease until"));
        assert!(block.contains("15 min after its last request; default: no published TTL"));
        assert!(block.contains("term 7"));
    });
}

#[test]
fn election_aware_brief_tells_non_winner_to_follow_better_candidate() {
    let r = Room::new();
    let repo_dir = r._tmp.path().join("real-repo");
    fs::create_dir_all(&repo_dir).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo_dir)
        .status()
        .unwrap()
        .success());
    fs::write(
        r.keep.join("bridge.toml"),
        include_str!("../../tests/fixtures/bridge/lead.toml"),
    )
    .unwrap();
    fs::write(
        r.keep.join("agy-usage.json"),
        json!({"at": r.now, "groups": [
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.95}]},
            {"name": "Codex", "buckets": [{"window": "weekly", "left": 0.35}]}
        ]})
        .to_string(),
    )
    .unwrap();
    let worktree = repo_dir.to_string_lossy().into_owned();
    let me = Origin {
        provider: Provider::Codex,
        session: "codex-low-0000".into(),
        worktree: worktree.clone(),
    };
    let better = Origin {
        provider: Provider::Agy,
        session: "agy-high-0000".into(),
        worktree,
    };
    r.join(&me, Mode::Interactive, Some(r.now));
    r.join(&better, Mode::Interactive, Some(r.now));
    let block = r.build(&me, Mode::Interactive).unwrap();
    assert!(block.contains("is the better candidate"));
    assert!(block.contains("Take the lead if it has not taken in 10 minutes."));
}

#[test]
fn deliver_once_renews_headless_lead_inside_lease_before_injecting_handoff() {
    let p = populated(false);
    let r = &p.r;
    let headless = r.origin(Provider::Agy, "headless-lead-0000");
    r.join(&headless, Mode::Headless, None);
    let path = r
        .keep
        .join("bridge-leads")
        .join(blake3::hash(ROOM.as_bytes()).to_hex().as_str());
    private::ensure_dir(&r.keep.join("bridge-leads"), &r.keep).unwrap();
    // Add a driver so `of_record_in` reads BetweenTurns/Live inside lease for this unseated headless lead.
    let updated = json!({
        "lead": headless,
        "info": null,
        "launchers": {},
        "since": r.now - 120.,
        "ended": true,
        "closing_note": "",
        "handoff": "RENEWED_HANDOFF\n[[CSR:BRIDGE]]",
        "pending": true,
        "announced": true,
        "room": ROOM,
        "available": {},
        "checked_at": r.now - 60.,
        "duties": {},
        "labels": {},
        "previous": [],
        "observers": {},
        "automatic": false,
        "force_hold": false,
        "blocked_since": null,
        "recovering": {},
        "mode": "headless",
        "driver": p.owner,
        "term": 4,
        "lease_until": r.now + 600.,
        "lease_source": "default: no published TTL"
    });
    private::write_atomic(&path, &updated.to_string(), &r.keep).unwrap();

    let mut out = Vec::new();
    assert!(deliver_once(
        &r.keep,
        &r.db,
        ROOM,
        &headless,
        Mode::Headless,
        r.now,
        |b| {
            out.push(b.to_owned());
            true
        }
    ));
    assert_eq!(out.len(), 1);
    assert!(out[0].contains("RENEWED_HANDOFF"));
    let after = lead::record(&r.keep, ROOM).unwrap().unwrap();
    assert!(!after.ended);
    assert_eq!(after.term, 4);
}

#[test]
fn room_brief_names_you_and_lead_from_team_name_of() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join(".claude-self-reflect/csr-companion");
    scope::set_enabled(
        &keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let sessions_dir = tmp.path().join(".claude/sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let viewer_sid = "a07ff42f-0000-0000-0000-000000000001";
    let lead_sid = "0c829848-0000-0000-0000-000000000002";
    fs::write(
        sessions_dir.join("1001.json"),
        json!({"sessionId": viewer_sid, "name": "csr-engine-7c"}).to_string(),
    )
    .unwrap();
    fs::write(
        sessions_dir.join("1002.json"),
        json!({"sessionId": lead_sid, "name": "csr-engine-3b"}).to_string(),
    )
    .unwrap();

    let origin = |sid: &str| Origin {
        provider: Provider::Claude,
        session: sid.into(),
        worktree: "/repo".into(),
    };
    let viewer = origin(viewer_sid);
    let lead_origin = origin(lead_sid);
    let (pid, start) = me_pid();
    for o in [&lead_origin, &viewer] {
        store::explicit_join(&db, ROOM, o, Some((pid, start)), now - 5.).unwrap();
        db.note_presence(&o.session, Mode::Interactive, true, now - 5.)
            .unwrap();
    }
    fs::create_dir_all(keep.join("usage")).unwrap();
    fs::write(
        keep.join("usage").join(format!("{lead_sid}.json")),
        json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
    )
    .unwrap();

    let rec = json!({
        "lead": lead_origin, "info": null, "launchers": {}, "since": now - HOUR,
        "ended": false, "closing_note": "", "handoff": "", "pending": false,
        "announced": true, "room": ROOM, "available": {}, "checked_at": now - HOUR,
        "duties": {}, "labels": {}, "previous": [], "observers": {}, "automatic": false,
        "force_hold": false, "blocked_since": null, "recovering": {}, "mode": "interactive"
    });
    private::ensure_dir(&keep.join("bridge-leads"), &keep).unwrap();
    let path = keep
        .join("bridge-leads")
        .join(blake3::hash(ROOM.as_bytes()).to_hex().as_str());
    private::write_atomic(&path, &rec.to_string(), &keep).unwrap();

    let block = build(&keep, &db, ROOM, &viewer, Mode::Interactive, now)
        .unwrap()
        .expect("a brief is due");
    assert!(
        block.contains("You: csr-engine-7c (Claude Code, a07ff42f), peer"),
        "{block}"
    );
    assert!(
        block.contains("Lead: csr-engine-3b (Claude Code Opus, 0c829848)"),
        "{block}"
    );
    assert!(block.len() <= BRIEF_MAX_BYTES, "{} bytes", block.len());

    let data = view(&keep, &db, ROOM, &viewer, Mode::Interactive, now)
        .unwrap()
        .unwrap();
    let json = serde_json::to_value(&data).unwrap();
    assert_eq!(json["you"]["name"], "csr-engine-7c");
    assert_eq!(json["lead"]["name"], "csr-engine-3b");

    fs::write(
        sessions_dir.join("1001.json"),
        json!({"sessionId": viewer_sid, "name": "Auto work title", "nameSource": "auto"})
            .to_string(),
    )
    .unwrap();
    let block = build(&keep, &db, ROOM, &viewer, Mode::Interactive, now)
        .unwrap()
        .expect("a brief is due");
    assert!(
        block.contains("You: Auto work title (Claude Code, a07ff42f), peer"),
        "{block}"
    );
}

#[test]
fn room_brief_uses_claude_transcript_rename_when_no_registry_file() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join(".claude-self-reflect/csr-companion");
    scope::set_enabled(
        &keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let viewer_sid = "a07ff42f-0000-0000-0000-000000000001";
    let peer_sid = "0c829848-0000-0000-0000-000000000002";

    // No ~/.claude/sessions registry file; only the Claude transcript `/rename` entry exists.
    let proj = tmp.path().join(".claude/projects/repo");
    fs::create_dir_all(&proj).unwrap();
    fs::write(
        proj.join(format!("{viewer_sid}.jsonl")),
        format!(
            "{}\n",
            json!({"type": "custom-title", "customTitle": "rename-from-transcript"})
        ),
    )
    .unwrap();

    let origin = |sid: &str| Origin {
        provider: Provider::Claude,
        session: sid.into(),
        worktree: "/repo".into(),
    };
    let viewer = origin(viewer_sid);
    let peer = origin(peer_sid);
    let (pid, start) = me_pid();
    for o in [&viewer, &peer] {
        store::explicit_join(&db, ROOM, o, Some((pid, start)), now - 5.).unwrap();
        db.note_presence(&o.session, Mode::Interactive, true, now - 5.)
            .unwrap();
    }
    super::super::team::reset_transcript_counters();
    let cold_block = build(&keep, &db, ROOM, &viewer, Mode::Interactive, now)
        .unwrap()
        .expect("a brief is due");
    let (cold_walks, cold_reads, _) = super::super::team::transcript_counters();
    assert_eq!(cold_walks, 0, "brief must never walk transcript dirs");
    assert_eq!(cold_reads, 0, "cold brief must not read transcripts");
    assert!(
        cold_block.contains("You: claude-a07f (Claude Code, a07ff42f)"),
        "cold brief without registry must fall back without walking: {cold_block}"
    );

    // Non-hook path populates the process cache once.
    super::super::team::reset_transcript_counters();
    assert_eq!(
        super::super::team::claude_transcript_titles(&keep, viewer_sid),
        (Some("rename-from-transcript".into()), None)
    );
    let (warm_walks, warm_reads, _) = super::super::team::transcript_counters();
    assert_eq!(warm_walks, 1);
    assert_eq!(warm_reads, 1);

    // Warm hook brief uses the cached transcript rename without walking or reading.
    super::super::team::reset_transcript_counters();
    let data = view(&keep, &db, ROOM, &viewer, Mode::Interactive, now)
        .unwrap()
        .expect("brief view");
    let block = render(&data);
    let (hit_walks, hit_reads, _) = super::super::team::transcript_counters();
    assert_eq!(hit_walks, 0, "warm brief must do zero directory walks");
    assert_eq!(hit_reads, 0, "warm brief hit must do zero file reads");
    assert!(
        block.contains("You: rename-from-transcript (Claude Code, a07ff42f)"),
        "warm brief must use cached transcript /rename when registry file is absent: {block}"
    );
}

#[test]
fn brief_take_verdict_with_cold_claude_peer_does_zero_transcript_walks() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join(".claude-self-reflect/csr-companion");
    scope::set_enabled(
        &keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let (pid, start) = me_pid();

    // Eligible Codex viewer in a room with no lead -> Verdict::Take, which runs candidates::gather.
    let me = Origin {
        provider: Provider::Codex,
        session: "codex-take-0001".into(),
        worktree: "/repo".into(),
    };
    store::explicit_join(&db, ROOM, &me, Some((pid, start)), now - 5.).unwrap();
    db.note_presence(&me.session, Mode::Interactive, true, now - 5.)
        .unwrap();
    lead::observe_model(&db, &me, Some("gpt-6.2-astra")).unwrap();

    // Cold Claude peer with an uncached transcript rename and no registry file.
    let peer_sid = "c01d0000-0000-0000-0000-000000000099";
    let peer = Origin {
        provider: Provider::Claude,
        session: peer_sid.into(),
        worktree: "/repo".into(),
    };
    store::explicit_join(&db, ROOM, &peer, Some((pid, start)), now - 5.).unwrap();
    db.note_presence(&peer.session, Mode::Interactive, true, now - 5.)
        .unwrap();
    let proj = tmp.path().join(".claude/projects/repo");
    fs::create_dir_all(&proj).unwrap();
    fs::write(
        proj.join(format!("{peer_sid}.jsonl")),
        format!(
            "{}\n",
            json!({"type": "custom-title", "customTitle": "cold-peer-rename"})
        ),
    )
    .unwrap();

    super::super::team::reset_transcript_counters();
    let data = view(&keep, &db, ROOM, &me, Mode::Interactive, now)
        .unwrap()
        .expect("brief view");
    assert_eq!(data.verdict, Verdict::Take);
    let (walks, reads, _) = super::super::team::transcript_counters();
    assert_eq!(
        walks, 0,
        "Verdict::Take brief must never walk transcript dirs"
    );
    assert_eq!(
        reads, 0,
        "cold Verdict::Take brief must not read transcripts"
    );
}

#[test]
fn brief_take_verdict_with_gone_claude_lead_does_zero_transcript_walks() {
    let r = Room::new();
    let me = r.origin(Provider::Codex, "codex-take-0001");
    r.join(&me, Mode::Interactive, Some(r.now));
    let gone = r.origin(Provider::Claude, "c01d1000-0000-0000-0000-000000000099");
    // Older records can lack a model and have no usage file.
    r.record(&gone, true, false, "", "interactive");

    super::super::team::reset_transcript_counters();
    lead::identity::MODEL_TRANSCRIPT_WALKS.set(0);
    let data = view(&r.keep, &r.db, ROOM, &me, Mode::Interactive, r.now)
        .unwrap()
        .expect("brief view");
    assert_eq!(data.verdict, Verdict::Take);
    let lead = data.lead.as_ref().expect("the gone lead is still shown");
    assert_eq!(lead.standing, Standing::Gone);
    assert_eq!(lead.who.label, "Claude Code");
    assert!(render(&data).contains("Lead: claude-c01d (Claude Code, c01d1000), gone"));
    assert_eq!(
        lead::identity::MODEL_TRANSCRIPT_WALKS.get(),
        0,
        "rendering the gone lead must not discover a model transcript"
    );
    let (walks, reads, _) = super::super::team::transcript_counters();
    assert_eq!(
        walks, 0,
        "rendering the gone lead must not find title transcripts"
    );
    assert_eq!(reads, 0, "rendering the gone lead must not read titles");
}

#[test]
fn s4_review3_brief_room_name_falls_back_to_room_id_when_no_worktree_resolves() {
    let r = Room::new();
    let outside_a = r._tmp.path().join("outside-a");
    let outside_b = r._tmp.path().join("outside-b");
    fs::create_dir_all(&outside_a).unwrap();
    fs::create_dir_all(&outside_b).unwrap();

    // Parent enrolled and then left; two workers sit in non-git scratch folders.
    let parent = Origin {
        provider: Provider::Claude,
        session: "parent".into(),
        worktree: "/nonexistent/repo-a".into(),
    };
    r.join(&parent, Mode::Interactive, Some(r.now - 10.));
    r.db.mark_session_left("parent", r.now - 2.).unwrap();

    let w1 = Origin {
        provider: Provider::Codex,
        session: "w1".into(),
        worktree: outside_a.to_string_lossy().into_owned(),
    };
    let w2 = Origin {
        provider: Provider::Agy,
        session: "w2".into(),
        worktree: outside_b.to_string_lossy().into_owned(),
    };
    r.join(&w1, Mode::Headless, None);
    r.join(&w2, Mode::Headless, None);

    let block = build(&r.keep, &r.db, ROOM, &w1, Mode::Headless, r.now)
        .unwrap()
        .expect("room with two live workers gets a brief");
    assert!(
        block.contains(&format!("Room: {ROOM}.")),
        "unresolvable room must fall back to room id {ROOM}, got:\n{block}"
    );
    assert!(
        !block.contains("Room: outside-a."),
        "must not print scratch folder basename, got:\n{block}"
    );
}

#[test]
fn brief_uses_cached_model_facts_for_candidates_and_the_live_lead() {
    let r = Room::new();
    let me = r.origin(Provider::Claude, "c01d2000-0000-0000-0000-000000000099");
    r.join(&me, Mode::Interactive, Some(r.now));
    r.join(
        &r.origin(Provider::Codex, "codex-peer"),
        Mode::Interactive,
        None,
    );
    let project = r._tmp.path().join("projects/fixture");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join(format!("{}.jsonl", me.session)),
        json!({"type":"assistant","timestamp": r.now + 1., "message":{"model":"claude-haiku-5-5"}})
            .to_string(),
    )
    .unwrap();
    let brief = || {
        view(&r.keep, &r.db, ROOM, &me, Mode::Interactive, r.now)
            .unwrap()
            .unwrap()
    };
    let walks = &lead::identity::MODEL_TRANSCRIPT_WALKS;
    walks.set(0);
    assert_eq!(brief().verdict, Verdict::Take);
    assert_eq!(walks.get(), 0);

    r.record(&me, false, false, "", "interactive");
    assert_eq!(brief().lead.unwrap().who.label, "Claude Code (Opus)");
    assert_eq!(walks.get(), 0);

    assert_eq!(
        lead::current_claude_model(&r.keep, &me.session).as_deref(),
        Some("claude-haiku-5-5")
    );
    walks.set(0);
    assert_eq!(brief().lead.unwrap().who.label, "Claude Code (Haiku)");
    assert_eq!(walks.get(), 0);
}

#[test]
fn stale_tasks_older_than_72h_are_hidden_and_counted_and_terminal_tasks_are_closed() {
    let r = Room::new();
    let lead = r.origin(Provider::Claude, "leadclde-0000-0000");
    let me = r.origin(Provider::Codex, "mecodex1-0000-0000");
    r.join(&lead, Mode::Interactive, Some(r.now - 60.));
    r.join(&me, Mode::Interactive, None);
    r.record(&lead, false, false, "", "interactive");

    // 1. Task untouched for 80 hours -> hidden and counted as 1 older hidden.
    r.task(&lead, "STALE80", "open", "STALE80 old task", 80. * HOUR);

    // 2. Task opened 80 hours ago, but its thread got a decision 2 hours ago -> stays open.
    let kept =
        r.db.publish(
            PublishRequest {
                room: ROOM.into(),
                origin: lead.clone(),
                kind: ItemKind::Task,
                summary: "ACTIVE_THREAD opened long ago".into(),
                data: json!({"task": "ACTIVE_THREAD", "status": "open"}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "active-thread-open".into(),
                caused_by: None,
                observed_at: r.now - 80. * HOUR,
                ttl_secs: None,
            },
            Some(&r.keep),
        )
        .unwrap();
    r.db.publish(
        PublishRequest {
            room: ROOM.into(),
            origin: me.clone(),
            kind: ItemKind::Decision,
            summary: "ACTIVE_THREAD progress note".into(),
            data: json!({"thread": kept.item.id}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: "active-thread-update".into(),
            caused_by: Some(kept.item.id.clone()),
            observed_at: r.now - 2. * HOUR,
            ttl_secs: None,
        },
        Some(&r.keep),
    )
    .unwrap();

    // 3. Tasks ending in done, accept, drop, merged, shipped -> never open, not counted as hidden.
    r.task(&lead, "DROPPED1", "queued", "DROPPED1 task", 5. * HOUR);
    r.task(&lead, "DROPPED1", "drop", "DROPPED1 dropped", 1. * HOUR);
    r.task(&lead, "SHIPPED1", "open", "SHIPPED1 task", 5. * HOUR);
    r.task(&lead, "SHIPPED1", "shipped", "SHIPPED1 shipped", 1. * HOUR);
    r.task(&lead, "MERGED1", "open", "MERGED1 task", 5. * HOUR);
    r.task(&lead, "MERGED1", "merged", "MERGED1 merged", 1. * HOUR);
    r.task(&lead, "ACCEPTED1", "open", "ACCEPTED1 task", 5. * HOUR);
    r.task(&lead, "ACCEPTED1", "accept", "ACCEPTED1 accept", 1. * HOUR);

    let block = r.build(&me, Mode::Interactive).unwrap();
    assert!(!block.contains("STALE80"));
    assert!(block.contains("ACTIVE_THREAD (open)"));
    assert!(block.contains("1 older tasks hidden"));
    for closed in ["DROPPED1", "SHIPPED1", "MERGED1", "ACCEPTED1"] {
        assert!(!block.contains(closed), "{closed} should be closed");
    }
}

//! Tests for `standing.rs` and the `lead take` guard (NEWSESSION1, design Appendix B: T4 to T8).
//! Owner: worker T. Written before E's step 2, so a test that needs E's code is `#[ignore]`d with
//! the step that makes it pass; `cargo test -- --ignored` shows each one failing on I1.
//!
//! Every fixture is written first and checked by a clause that passes today (the record parses
//! through `lead::record`; a forced take succeeds), so a broken fixture cannot read as a correct
//! refusal.
//!
//! The Codex TUI on a shared daemon row of the section 4 table is written against CX's
//! `codex_host::shared_host(pid)` (aa965b1f, feat/newsession1-cx): it reads the pid's command line
//! and says yes for `codex app-server ...`. The fixture is a real process whose command line is
//! `codex app-server`, so the tests need no import from `codex_host` and wait only for that module
//! and E's `standing()` to meet on the integration branch.
use super::*;
use crate::bridge::{
    item::{Origin, Provider},
    lead,
    scope::{self, BoundCaller, ProcInfo},
    store::{self, BridgeStore, Mode},
};
use crate::companion::private;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

const MIN: f64 = 60.;
const HOUR: f64 = 3600.;
/// A valid room id (`r_` and 12 hex digits): `take` publishes a decision item that validates it.
const ROOM: &str = "r_5a11d1a9c0de";

fn me() -> (u32, i64) {
    let p = scope::proc_info(std::process::id()).unwrap();
    (p.pid, p.started_at_us)
}

struct Room {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    keep: PathBuf,
    projects: PathBuf,
    db: BridgeStore,
    now: f64,
}

impl Room {
    /// A keep with the bridge on for every vendor, a git repo for `take`, and (when `meter`) a
    /// fresh agy reading of 96% so the weekly gate passes.
    fn new(meter: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo = tmp.path().join("repo");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        fs::write(
            keep.join("bridge.toml"),
            include_str!("../../tests/fixtures/bridge/lead.toml"),
        )
        .unwrap();
        let now = store::now_secs();
        if meter {
            Self::meter(&keep, now, 0.96);
        }
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            projects: tmp.path().join("projects"),
            _tmp: tmp,
            repo,
            keep,
            db,
            now,
        }
    }

    fn meter(keep: &std::path::Path, now: f64, left: f64) {
        fs::write(
            keep.join("agy-usage.json"),
            json!({"at":now,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":left}]}]})
                .to_string(),
        )
        .unwrap();
    }

    fn origin(&self, provider: Provider, session: &str) -> Origin {
        Origin {
            provider,
            session: session.into(),
            worktree: self.repo.to_string_lossy().into_owned(),
        }
    }

    /// Enroll `o`. `alive`: bound to this test process; else bound to this pid with a start time
    /// that does not match, which reads as a dead process (deterministic, no sleeping child).
    fn enroll(&self, o: &Origin, alive: bool, seen: f64) {
        let (pid, start) = me();
        let bound = (pid, if alive { start } else { start + 1 });
        store::explicit_join(&self.db, ROOM, o, Some(bound), seen).unwrap();
    }

    fn leave(&self, o: &Origin) {
        self.db.mark_session_left(&o.session, self.now).unwrap();
    }

    fn record_path(&self) -> PathBuf {
        self.keep
            .join("bridge-leads")
            .join(blake3::hash(ROOM.as_bytes()).to_hex().as_str())
    }

    /// Write the room's lead record as raw JSON: `RoomLead`'s `ended`, `previous` and `since` are
    /// private to `lead.rs`. The key set is the live record's (design M6), ids scrubbed.
    fn write(&self, lead: &Origin, since: f64, ended: bool, previous: &[&str], extra: Value) {
        let mut rec = json!({
            "lead": lead, "info": null, "launchers": {}, "since": since, "ended": ended,
            "closing_note": "", "handoff": "", "pending": false, "announced": true,
            "room": ROOM, "available": {}, "checked_at": since, "duties": {}, "labels": {},
            "previous": previous, "observers": {}, "automatic": false, "force_hold": false,
            "blocked_since": null, "recovering": {}
        });
        for (k, v) in extra.as_object().into_iter().flatten() {
            rec[k] = v.clone();
        }
        private::ensure_dir(&self.keep.join("bridge-leads"), &self.keep).unwrap();
        private::write_atomic(&self.record_path(), &rec.to_string(), &self.keep).unwrap();
        // Fixture check that passes today: the engine's own reader parses what was written.
        assert!(lead::record(&self.keep, ROOM).unwrap().is_some());
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(self.record_path()).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes()).unwrap()
    }

    fn view(&self) -> Option<LeadView> {
        standing(&self.keep, &self.db, ROOM, self.now).unwrap()
    }

    /// An interactive agy session that wants the lead: enrolled on this process, bridge on.
    fn taker(&self, sid: &str, mode: Mode) -> (BoundCaller, Vec<ProcInfo>) {
        let origin = self.origin(Provider::Agy, sid);
        let (pid, start) = me();
        store::explicit_join(&self.db, ROOM, &origin, Some((pid, start)), self.now).unwrap();
        self.db
            .note_verified_human(sid, mode, true, self.now)
            .unwrap();
        lead::observe_model(&self.db, &origin, Some("gemini-4-neon-high")).unwrap();
        let process = scope::proc_info(pid).unwrap();
        (
            BoundCaller {
                room: ROOM.into(),
                origin,
            },
            vec![ProcInfo {
                comm: "agy".into(),
                ..process
            }],
        )
    }

    fn take(&self, t: &(BoundCaller, Vec<ProcInfo>), force: bool) -> anyhow::Result<String> {
        lead::take(&self.keep, &self.projects, &self.db, &t.0, &t.1, force)
    }
}

// ---- guards that pass on I1 (the verdict is already written) -------------------------------

fn view(origin: &Origin, standing: Standing) -> LeadView {
    LeadView {
        origin: origin.clone(),
        label: "Codex (Astra)".into(),
        standing,
        last_active: 0.,
        mode: Mode::Interactive,
        driver: None,
        lease_until: None,
        lease_source: None,
        term: 0,
    }
}

#[test]
fn verdict_table_follows_live_and_between_takes_gone_resumes_self_and_never_takes_headless() {
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: "/repo".into(),
    };
    let lead = origin(Provider::Codex, "lead");
    let other = origin(Provider::Claude, "other");
    let (live, between, gone) = (
        view(&lead, Standing::Live),
        view(&lead, Standing::BetweenTurns),
        view(&lead, Standing::Gone),
    );
    for who in [Mode::Interactive, Mode::Headless] {
        assert_eq!(verdict(Some(&live), &other, who, true), Verdict::Follow);
        assert_eq!(verdict(Some(&between), &other, who, true), Verdict::Follow);
        // The recorded lead itself carries on (resume, clear, compact). Its own record that reads
        // gone (ended, row left) refuses lead commands ("Take the lead first"), so it takes it
        // back; that take needs no --force, headless or not.
        assert_eq!(verdict(Some(&live), &lead, who, true), Verdict::Resume);
        assert_eq!(verdict(Some(&gone), &lead, who, true), Verdict::Take);
    }
    assert_eq!(
        verdict(Some(&gone), &other, Mode::Interactive, true),
        Verdict::Take
    );
    assert_eq!(
        verdict(None, &other, Mode::Interactive, true),
        Verdict::Take
    );
    assert_eq!(
        verdict(Some(&gone), &other, Mode::Interactive, false),
        Verdict::NotEligible
    );
    assert_eq!(
        verdict(None, &other, Mode::Interactive, false),
        Verdict::NotEligible
    );
    assert_eq!(
        verdict(Some(&gone), &other, Mode::Headless, true),
        Verdict::HeadlessNoTake
    );
    assert_eq!(
        verdict(None, &other, Mode::Headless, true),
        Verdict::HeadlessNoTake
    );
}

// ---- T4: the standing table ---------------------------------------------------------------

#[test]
fn no_record_reads_as_none_and_changes_nothing() {
    let r = Room::new(false);
    assert!(r.view().is_none());
    assert!(!r.record_path().exists());
}

#[test]
fn own_process_lead_is_live_while_its_process_lives_however_long_idle() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Claude, "claude-lead");
    let idle = r.now - 3. * HOUR;
    r.enroll(&lead, true, idle);
    r.db.begin_turn(ROOM, &lead, "k1", Some("old prompt"), idle)
        .unwrap();
    r.write(&lead, idle, false, &[], json!({}));
    let v = r.view().expect("a record names a lead");
    // A Claude row with a live pid and 3 h idle is live: the 15-minute rule is for takes, not here.
    assert_eq!(v.standing, Standing::Live);
    assert_eq!(v.origin, lead);
    assert!((v.last_active - idle).abs() < 5., "{}", v.last_active);
}

#[test]
fn own_process_lead_is_gone_when_pid_dead_row_left_or_ended() {
    // pid dead
    let r = Room::new(false);
    let lead = r.origin(Provider::Claude, "claude-lead");
    r.enroll(&lead, false, r.now);
    r.write(&lead, r.now - MIN, false, &[], json!({}));
    assert_eq!(r.view().unwrap().standing, Standing::Gone);
    // row left
    let r = Room::new(false);
    r.enroll(&lead, true, r.now);
    r.leave(&lead);
    r.write(&lead, r.now - MIN, false, &[], json!({}));
    assert_eq!(r.view().unwrap().standing, Standing::Gone);
    // ended, even with the process still alive: an interactive lead that ended is gone
    let r = Room::new(false);
    r.enroll(&lead, true, r.now);
    r.write(
        &lead,
        r.now - MIN,
        true,
        &[],
        json!({"mode": "interactive"}),
    );
    assert_eq!(r.view().unwrap().standing, Standing::Gone);
}

#[test]
fn s4_review5_departed_claude_standing_skips_model_discovery() {
    let r = Room::new(false);
    let gone = r.origin(Provider::Claude, "c01d5000-0000-0000-0000-000000000099");
    r.write(
        &gone,
        r.now - HOUR,
        true,
        &[],
        json!({"mode":"interactive"}),
    );

    lead::identity::MODEL_TRANSCRIPT_WALKS.set(0);
    let view = r.view().expect("departed lead in standing");
    assert_eq!(view.standing, Standing::Gone);
    assert_eq!(view.label, "Claude Code");
    assert_eq!(lead::identity::MODEL_TRANSCRIPT_WALKS.get(), 0);
}

#[test]
fn s4_review6_departed_claude_standing_prefers_saved_label() {
    let r = Room::new(false);
    let gone = r.origin(Provider::Claude, "c01d5000-0000-0000-0000-000000000098");
    let usage = r.keep.join(crate::companion::usage::FOLDER);
    fs::create_dir_all(&usage).unwrap();
    fs::write(
        usage.join(format!("{}.json", gone.session)),
        json!({"at": r.now - 2. * HOUR, "model": {"id": "claude-opus-4-6"}}).to_string(),
    )
    .unwrap();

    for (saved, expected) in [
        (Some("Claude Code (Sonnet)"), "Claude Code (Sonnet)"),
        (Some(""), "Claude Code (Opus)"),
        (None, "Claude Code (Opus)"),
    ] {
        let mut info = json!({
            "origin": gone, "harness": "Claude Code", "model": "claude-sonnet-4-6",
            "role": "lead"
        });
        if let Some(label) = saved {
            info["label"] = json!(label);
        }
        r.write(
            &gone,
            r.now - HOUR,
            true,
            &[],
            json!({"mode": "interactive", "info": info}),
        );

        lead::identity::MODEL_TRANSCRIPT_WALKS.set(0);
        let view = r.view().expect("departed lead in standing");
        assert_eq!(view.standing, Standing::Gone);
        assert_eq!(view.label, expected, "saved label: {saved:?}");
        assert_eq!(lead::identity::MODEL_TRANSCRIPT_WALKS.get(), 0);
    }
}

#[test]
fn headless_lead_with_a_running_turn_is_live() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "exec-lead");
    r.enroll(&lead, true, r.now - MIN);
    r.db.begin_turn(ROOM, &lead, "k1", Some("run it"), r.now - MIN)
        .unwrap();
    r.write(
        &lead,
        r.now - 2. * MIN,
        false,
        &[],
        json!({"mode": "headless"}),
    );
    let v = r.view().unwrap();
    assert_eq!(v.standing, Standing::Live);
    assert_eq!(v.mode, Mode::Headless);
}

#[test]
fn headless_lead_between_turns_follows_its_driver_inside_the_window_only() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let driver = r.origin(Provider::Claude, "driver");
    r.enroll(&lead, false, r.now - 5. * MIN);
    r.enroll(&driver, true, r.now - 10.);
    // The turn ended 5 minutes ago, inside the 15-minute window, and the driver lives.
    r.write(
        &lead,
        r.now - 5. * MIN,
        true,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    let v = r.view().unwrap();
    assert_eq!(v.standing, Standing::BetweenTurns);
    assert_eq!(v.mode, Mode::Headless);
    assert_eq!(v.driver, Some(driver.clone()));
    // 10.1.4: the same lead, quiet for 3 hours, is gone though its driver still lives.
    let r4 = Room::new(false);
    r4.enroll(&lead, false, r4.now - 3. * HOUR);
    r4.enroll(&driver, true, r4.now - 10.);
    r4.write(
        &lead,
        r4.now - 3. * HOUR,
        true,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    let gone = r4.view().unwrap();
    assert_eq!(gone.standing, Standing::Gone);
    assert_eq!(gone.driver, None);
    // The driver dies: gone.
    let r2 = Room::new(false);
    r2.enroll(&lead, false, r2.now - HOUR);
    r2.enroll(&driver, false, r2.now - 10.);
    r2.write(
        &lead,
        r2.now - 2. * MIN,
        true,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    assert_eq!(r2.view().unwrap().standing, Standing::Gone);
    // The driver left the room: gone too.
    let r3 = Room::new(false);
    r3.enroll(&lead, false, r3.now - HOUR);
    r3.enroll(&driver, true, r3.now - 10.);
    r3.leave(&driver);
    r3.write(
        &lead,
        r3.now - 2. * MIN,
        true,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    assert_eq!(r3.view().unwrap().standing, Standing::Gone);
}

#[test]
fn headless_lead_with_no_driver_known_holds_for_fifteen_minutes() {
    let lead_of = |r: &Room| r.origin(Provider::Agy, "agy-p-lead");
    let at = |age: f64| {
        let r = Room::new(false);
        let lead = lead_of(&r);
        r.enroll(&lead, false, r.now - age);
        r.write(&lead, r.now - age, true, &[], json!({"mode": "headless"}));
        r.view().unwrap().standing
    };
    assert_eq!(at(5. * MIN), Standing::BetweenTurns);
    assert_eq!(at(20. * MIN), Standing::Gone);
}

// ---- T5: the live record's own shape --------------------------------------------------------

/// The shape of the CSR room's record on 2026-11-30 (design M6): a Codex exec lead, `ended: true`,
/// no `mode`, no `driver`, `previous` holding the Claude session that drove it and the lead itself.
fn real_shape(r: &Room, lead: &Origin, age: f64) {
    r.write(
        lead,
        r.now - age,
        true,
        &["e8804001-d74f-4f6f-b26c-076834a921a4", &lead.session],
        json!({
            "info": {"origin": lead, "harness": "Codex", "model": "gpt-6.2-astra",
                     "role": "lead", "label": "Codex (Astra)"},
            "closing_note": "Codex (Astra) ended.\nNo open threads recorded.",
            "labels": {"codex": "Codex (Astra)"},
            "available": {"agy": true, "claude": true, "codex": true}
        }),
    );
    assert!(r.json().get("mode").is_none() && r.json().get("driver").is_none());
}

#[test]
fn the_live_record_shape_is_between_turns_inside_the_window_then_gone() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "01a225b0-53a1-7563-a230-734ed792217d");
    let driver = r.origin(Provider::Claude, "e8804001-d74f-4f6f-b26c-076834a921a4");
    r.enroll(&lead, false, r.now - 5. * MIN);
    r.leave(&lead);
    r.enroll(&driver, true, r.now - 30.);
    real_shape(&r, &lead, 5. * MIN);
    let before = r.bytes();
    let v = r.view().unwrap();
    assert_eq!(v.standing, Standing::BetweenTurns);
    assert_eq!(v.origin, lead);
    assert!(v.label.contains("Codex"));
    assert_eq!(r.bytes(), before, "standing() never writes the record");
    // With that session dead and the lead quiet past the window: gone. (An old record with no
    // driver known and the lead inside the window still holds, as `headless_lead_with_no_driver_
    // known_holds_for_fifteen_minutes` pins.)
    let r2 = Room::new(false);
    r2.enroll(&lead, false, r2.now - 20. * MIN);
    r2.leave(&lead);
    r2.enroll(&driver, false, r2.now - 30.);
    real_shape(&r2, &lead, 20. * MIN);
    assert_eq!(r2.view().unwrap().standing, Standing::Gone);
    // The lead's real age on 12-01 (about 19.5 h), with that session alive: gone, driver unset.
    let r3 = Room::new(false);
    r3.enroll(&lead, false, r3.now - 19.5 * HOUR);
    r3.leave(&lead);
    r3.enroll(&driver, true, r3.now - 30.);
    real_shape(&r3, &lead, 19.5 * HOUR);
    let v3 = r3.view().unwrap();
    assert_eq!(v3.standing, Standing::Gone);
    assert_eq!(v3.driver, None);
}

#[test]
fn a_headless_lead_reads_between_turns_up_to_the_window_edge_and_gone_from_it() {
    let at = |age: f64| {
        let r = Room::new(false);
        let lead = r.origin(Provider::Codex, "exec-lead");
        let driver = r.origin(Provider::Claude, "driver");
        r.enroll(&lead, false, r.now - age);
        r.enroll(&driver, true, r.now - 10.);
        r.write(
            &lead,
            r.now - age,
            true,
            &[],
            json!({"mode": "headless", "driver": driver}),
        );
        r.view().unwrap().standing
    };
    assert_eq!(at(14. * MIN), Standing::BetweenTurns);
    assert_eq!(at(16. * MIN), Standing::Gone);
}

/// The brief of every interactive session changes from follow to take once the lead passes the
/// window: this is how the room finds a new lead after an exec lead ends, with no take run by
/// anything but a live session. The auto hand-off (`lead/monitor.rs`) never reads standing.
#[test]
fn the_verdict_flips_from_follow_to_take_when_a_headless_lead_passes_the_window() {
    let verdict_at = |age: f64| {
        let r = Room::new(false);
        let lead = r.origin(Provider::Codex, "exec-lead");
        let driver = r.origin(Provider::Claude, "driver");
        r.enroll(&lead, false, r.now - age);
        r.enroll(&driver, true, r.now - 10.);
        r.write(
            &lead,
            r.now - age,
            true,
            &[],
            json!({"mode": "headless", "driver": driver}),
        );
        let other = r.origin(Provider::Claude, "new-tui");
        verdict(r.view().as_ref(), &other, Mode::Interactive, true)
    };
    assert_eq!(verdict_at(5. * MIN), Verdict::Follow);
    assert_eq!(verdict_at(3. * HOUR), Verdict::Take);
}

#[test]
fn standing_never_writes() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "01a225b0-53a1-7563-a230-734ed792217d");
    let driver = r.origin(Provider::Claude, "e8804001-d74f-4f6f-b26c-076834a921a4");
    r.enroll(&lead, false, r.now - HOUR);
    r.enroll(&driver, true, r.now - 30.);
    real_shape(&r, &lead, 14. * HOUR);
    let count = |r: &Room, sql: &str| -> i64 {
        r.db.with_conn(|c| Ok(c.query_row(sql, [], |row| row.get(0))?))
            .unwrap()
    };
    let rows = |r: &Room| {
        (
            r.bytes(),
            count(r, "SELECT COUNT(*) FROM bridge_sessions"),
            count(r, "SELECT COUNT(*) FROM bridge_items"),
            count(r, "SELECT COUNT(*) FROM bridge_presence"),
            count(
                r,
                "SELECT CAST(SUM(last_seen) AS INTEGER) FROM bridge_sessions",
            ),
        )
    };
    let before = rows(&r);
    for _ in 0..5 {
        r.view();
    }
    assert_eq!(rows(&r), before);
}

// ---- T6: the take guard and the milestone ---------------------------------------------------

#[test]
fn milestone_t1_5_new_session_takes_ended_lead() {
    let r = Room::new(true);
    let old = r.origin(Provider::Claude, "old-interactive-lead");
    r.enroll(&old, false, r.now - 2. * HOUR);
    r.leave(&old);
    r.write(
        &old,
        r.now - 2. * HOUR,
        true,
        &[],
        json!({"mode": "interactive"}),
    );
    let me = r.taker("new-session", Mode::Interactive);
    // An ended interactive lead is gone: the new interactive session takes it with no --force.
    let handoff = r
        .take(&me, false)
        .expect("an ended interactive lead is taken");
    assert!(!handoff.is_empty());
    let after = r.json();
    assert_eq!(after["lead"]["session"], "new-session");
    assert_eq!(after["ended"], false);
    assert_eq!(after["previous"], json!(["old-interactive-lead"]));
    // `take` is the only writer of the new keys: the taker's mode, recorded from its presence.
    assert_eq!(after["mode"], "interactive", "{after}");
    // And the reader now says the taker leads, live.
    let v = r.view().unwrap();
    assert_eq!(v.origin, me.0.origin);
    assert_eq!(v.standing, Standing::Live);
    assert_eq!(v.mode, Mode::Interactive);
}

#[test]
fn take_refuses_a_lead_between_turns_inside_the_window_unless_forced() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let driver = r.origin(Provider::Claude, "driver");
    r.enroll(&lead, false, r.now - 5. * MIN);
    r.leave(&lead);
    r.enroll(&driver, true, r.now - 10.);
    r.write(
        &lead,
        r.now - 5. * MIN,
        true,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    let me = r.taker("new-session", Mode::Interactive);
    let before = r.bytes();
    let refused = r.take(&me, false);
    assert!(refused.is_err(), "a lead between turns must not be taken");
    let text = refused.unwrap_err().to_string();
    assert!(text.contains("between turns"));
    assert!(text.contains("quiet for 15 minutes"));
    assert_eq!(
        r.bytes(),
        before,
        "a refused take leaves the record's bytes"
    );
    // Positive control: the fixture is sound, and --force still takes.
    r.take(&me, true)
        .expect("--force takes a lead between turns");
    assert_eq!(r.json()["lead"]["session"], "new-session");
    assert_eq!(r.json()["previous"], json!(["exec-lead"]));
}

#[test]
fn take_refuses_the_old_record_shape_between_turns_inside_the_window_too() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Codex, "01a225b0-53a1-7563-a230-734ed792217d");
    let driver = r.origin(Provider::Claude, "e8804001-d74f-4f6f-b26c-076834a921a4");
    r.enroll(&lead, false, r.now - 5. * MIN);
    r.leave(&lead);
    r.enroll(&driver, true, r.now - 30.);
    real_shape(&r, &lead, 5. * MIN);
    let me = r.taker("new-session", Mode::Interactive);
    let before = r.bytes();
    assert!(r.take(&me, false).is_err());
    assert_eq!(r.bytes(), before);
    r.take(&me, true).expect("--force takes");
}

/// The 12-01 repro: a Codex exec lead that ended about 19.5 h ago, its Claude driver still
/// alive, in the live room's record shape (no `mode`, no `driver`). A plain take succeeds.
#[test]
fn take_succeeds_without_force_on_the_live_record_shape_quiet_past_the_window() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Codex, "01a225b0-53a1-7563-a230-734ed792217d");
    let driver = r.origin(Provider::Claude, "e8804001-d74f-4f6f-b26c-076834a921a4");
    r.enroll(&lead, false, r.now - 19.5 * HOUR);
    r.leave(&lead);
    r.enroll(&driver, true, r.now - 30.);
    real_shape(&r, &lead, 19.5 * HOUR);
    let me = r.taker("new-session", Mode::Interactive);
    let handoff = r
        .take(&me, false)
        .expect("a headless lead quiet past the window is taken with no --force");
    assert!(!handoff.is_empty());
    let after = r.json();
    assert_eq!(after["lead"]["session"], "new-session");
    assert_eq!(after["ended"], false);
    assert_eq!(after["mode"], "interactive");
    assert_eq!(
        after["previous"],
        json!([
            "e8804001-d74f-4f6f-b26c-076834a921a4",
            "01a225b0-53a1-7563-a230-734ed792217d"
        ])
    );
    assert_eq!(r.view().unwrap().standing, Standing::Live);
}

/// Same, for a new-shape record that names its driver: 3 h quiet, driver alive, no --force.
#[test]
fn take_succeeds_without_force_on_a_named_driver_quiet_past_the_window() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let driver = r.origin(Provider::Claude, "driver");
    r.enroll(&lead, false, r.now - 3. * HOUR);
    r.leave(&lead);
    r.enroll(&driver, true, r.now - 10.);
    r.write(
        &lead,
        r.now - 3. * HOUR,
        true,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    let me = r.taker("new-session", Mode::Interactive);
    r.take(&me, false)
        .expect("a headless lead quiet past the window is taken with no --force");
    assert_eq!(r.json()["lead"]["session"], "new-session");
    assert_eq!(r.json()["previous"], json!(["exec-lead"]));
}

/// A lead with a running turn and a live driver is Live: a plain take refuses and writes nothing.
#[test]
fn take_refuses_a_live_headless_lead_with_a_running_turn() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let driver = r.origin(Provider::Claude, "driver");
    r.enroll(&lead, true, r.now - MIN);
    r.enroll(&driver, true, r.now - 10.);
    r.db.begin_turn(ROOM, &lead, "k1", Some("run it"), r.now - MIN)
        .unwrap();
    r.write(
        &lead,
        r.now - 2. * MIN,
        false,
        &[],
        json!({"mode": "headless", "driver": driver}),
    );
    assert_eq!(r.view().unwrap().standing, Standing::Live);
    let me = r.taker("new-session", Mode::Interactive);
    let before = r.bytes();
    assert!(r.take(&me, false).is_err());
    assert_eq!(r.bytes(), before);
    r.take(&me, true).expect("--force takes a live lead");
}

/// Register a live bridge run whose conversation is `session` (a managed worker).
fn worker_run(r: &Room, session: &str) {
    let id = uuid::Uuid::new_v4().to_string();
    let lead = r.origin(Provider::Claude, "launcher");
    let run: crate::bridge::run_state::Run = serde_json::from_value(json!({
        "id": id, "room": ROOM, "lead": lead, "worktree": r.repo,
        "directory": r.keep.join(&id), "lane": "fixture", "provider": "agy",
        "label": "fixture", "model": "neon", "created": r.now, "task_key": "test",
        "conversation": session, "pid": 0, "start": 0,
        "argv": "", "state": "waiting on lead", "detail": "", "last_item": "", "grants": [],
        "before": [], "after": [], "attempt": 0
    }))
    .unwrap();
    crate::bridge::run_state::save(&r.keep, &run).unwrap();
}

#[test]
fn a_managed_worker_never_takes_the_lead() {
    // Control: the same room and taker, interactive and not a worker, takes.
    let r = Room::new(true);
    let me = r.taker("interactive", Mode::Interactive);
    r.take(&me, false).expect("an interactive session takes");
    let r = Room::new(true);
    let me = r.taker("worker", Mode::Headless);
    worker_run(&r, "worker");
    assert!(r.take(&me, false).is_err());
    assert!(r.take(&me, true).is_err(), "not even with --force");
    assert!(!r.record_path().exists());
}

#[test]
fn a_headless_non_worker_takes_with_force() {
    let r = Room::new(true);
    let me = r.taker("scripted", Mode::Headless);
    let refused = r.take(&me, false).unwrap_err().to_string();
    assert!(refused.contains("only with --force"), "{refused}");
    assert!(!r.record_path().exists());
    r.take(&me, true)
        .expect("a headless lead takes with --force");
    assert_eq!(r.json()["mode"], "headless");
    assert_eq!(r.json()["lead"]["session"], "scripted");
}

#[test]
fn a_live_lead_keeps_the_fifteen_minute_idle_rule() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Claude, "busy-lead");
    r.enroll(&lead, true, r.now - MIN);
    r.write(&lead, r.now - 5. * MIN, false, &[], json!({}));
    let me = r.taker("new-session", Mode::Interactive);
    let before = r.bytes();
    let refused = r.take(&me, false).unwrap_err().to_string();
    assert!(refused.contains("is leading and was active"), "{refused}");
    assert_eq!(r.bytes(), before);
    r.take(&me, true).expect("--force takes a live lead");
}

// ---- T7: the race ---------------------------------------------------------------------------

#[test]
fn two_takes_at_once_on_a_gone_lead_one_wins_and_previous_grows_by_one() {
    let r = Room::new(true);
    let old = r.origin(Provider::Claude, "old-lead");
    r.enroll(&old, false, r.now - 2. * HOUR);
    r.leave(&old);
    r.write(
        &old,
        r.now - 2. * HOUR,
        true,
        &[],
        json!({"mode": "interactive"}),
    );
    let (a, b) = (
        r.taker("taker-a", Mode::Interactive),
        r.taker("taker-b", Mode::Interactive),
    );
    let barrier = std::sync::Barrier::new(2);
    let results: Vec<anyhow::Result<String>> = std::thread::scope(|s| {
        let ha = s.spawn(|| {
            barrier.wait();
            r.take(&a, false)
        });
        let hb = s.spawn(|| {
            barrier.wait();
            r.take(&b, false)
        });
        vec![ha.join().unwrap(), hb.join().unwrap()]
    });
    let won: Vec<_> = results.iter().filter(|x| x.is_ok()).collect();
    assert_eq!(won.len(), 1, "exactly one take wins: {results:?}");
    let loser = results.iter().find_map(|x| x.as_ref().err()).unwrap();
    let text = loser.to_string();
    assert!(
        text.contains("in progress")
            || text.contains("is leading and was active")
            || text.contains("Room leadership changed"),
        "the loser reads a refusal: {text}"
    );
    let rec = r.json();
    let lead = rec["lead"]["session"].as_str().unwrap();
    assert!(lead == "taker-a" || lead == "taker-b", "{lead}");
    assert_eq!(
        rec["previous"],
        json!(["old-lead"]),
        "previous grows by one"
    );
}

// ---- T8: the meter --------------------------------------------------------------------------

#[test]
fn an_unknown_meter_no_longer_refuses_when_the_lead_is_gone_or_absent() {
    // Control: with a known reading the same fixture takes (the fixture is sound).
    let known = Room::new(true);
    let old = known.origin(Provider::Claude, "old-lead");
    known.enroll(&old, false, known.now - 2. * HOUR);
    known.leave(&old);
    known.write(
        &old,
        known.now - 2. * HOUR,
        true,
        &[],
        json!({"mode": "interactive"}),
    );
    let me = known.taker("new-session", Mode::Interactive);
    known
        .take(&me, false)
        .expect("known meter, gone lead: taken");

    // Lead gone, no meter file: taken, and the handoff says so.
    let r = Room::new(false);
    r.enroll(&old, false, r.now - 2. * HOUR);
    r.leave(&old);
    r.write(
        &old,
        r.now - 2. * HOUR,
        true,
        &[],
        json!({"mode": "interactive"}),
    );
    let me = r.taker("new-session", Mode::Interactive);
    let handoff = r
        .take(&me, false)
        .expect("an unknown meter does not refuse a take of a gone lead");
    assert!(handoff.contains("weekly quota unknown"), "{handoff}");

    // No record at all: the same.
    let r = Room::new(false);
    let me = r.taker("new-session", Mode::Interactive);
    let handoff = r.take(&me, false).expect("no lead, unknown meter: taken");
    assert!(handoff.contains("weekly quota unknown"), "{handoff}");
}

#[test]
fn a_known_reading_under_the_floor_still_refuses_a_take() {
    let r = Room::new(true);
    Room::meter(&r.keep, r.now, 0.10); // the neon gate's floor is 25% left
    let old = r.origin(Provider::Claude, "old-lead");
    r.enroll(&old, false, r.now - 2. * HOUR);
    r.leave(&old);
    r.write(
        &old,
        r.now - 2. * HOUR,
        true,
        &[],
        json!({"mode": "interactive"}),
    );
    let me = r.taker("new-session", Mode::Interactive);
    let before = r.bytes();
    let refused = r.take(&me, false).unwrap_err().to_string();
    assert!(refused.contains("cannot take the lead"), "{refused}");
    assert_eq!(r.bytes(), before);
}

// ---- T11, struct half: an older binary's RoomLead ------------------------------------------

/// The `RoomLead` struct as the 47b89699 binary has it: frozen here, no `mode`, no `driver`.
/// An older binary parses a newer record and its next save drops the new keys.
#[derive(serde::Serialize, serde::Deserialize)]
struct OldRoomLead {
    lead: Origin,
    #[serde(default)]
    info: Option<Value>,
    launchers: std::collections::BTreeMap<String, Origin>,
    since: f64,
    ended: bool,
    closing_note: String,
    handoff: String,
    pending: bool,
    #[serde(default)]
    announced: bool,
    #[serde(default)]
    room: String,
    #[serde(default)]
    available: std::collections::BTreeMap<String, bool>,
    #[serde(default)]
    checked_at: f64,
    #[serde(default)]
    duties: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    labels: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    previous: Vec<String>,
    #[serde(default)]
    observers: std::collections::BTreeMap<String, Value>,
    #[serde(default)]
    automatic: bool,
    #[serde(default)]
    force_hold: bool,
    #[serde(default)]
    blocked_since: Option<f64>,
    #[serde(default)]
    recovering: std::collections::BTreeMap<String, f64>,
}

#[test]
fn a_record_with_mode_and_driver_parses_in_the_frozen_old_struct() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let driver = r.origin(Provider::Claude, "driver");
    r.write(
        &lead,
        r.now - HOUR,
        true,
        &["driver"],
        json!({"mode": "headless", "driver": driver}),
    );
    let old: OldRoomLead = serde_json::from_slice(&r.bytes()).expect("old binaries ignore keys");
    assert_eq!(old.lead, lead);
    assert_eq!(old.previous, vec!["driver".to_string()]);
    // An old save drops the new keys. The record still parses in the current engine.
    fs::write(r.record_path(), serde_json::to_vec(&old).unwrap()).unwrap();
    let after = r.json();
    assert!(after.get("mode").is_none() && after.get("driver").is_none());
    assert!(lead::record(&r.keep, ROOM).unwrap().is_some());
}

#[test]
fn standing_still_answers_after_an_old_binary_dropped_mode_and_driver() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let driver = r.origin(Provider::Claude, "driver");
    r.enroll(&lead, false, r.now - 5. * MIN);
    r.enroll(&driver, true, r.now - 10.);
    r.write(
        &lead,
        r.now - 5. * MIN,
        true,
        &["driver", "exec-lead"],
        json!({"mode": "headless", "driver": driver}),
    );
    let old: OldRoomLead = serde_json::from_slice(&r.bytes()).unwrap();
    fs::write(r.record_path(), serde_json::to_vec(&old).unwrap()).unwrap();
    // The `previous` rule applies: the newest live session in `previous` is the driver.
    assert_eq!(r.view().unwrap().standing, Standing::BetweenTurns);
}

/// The room always has a lead record, and an ended exec turn is not gone at once. Its next turn
/// (the same session, live again) reads live; within 15 minutes of its last sign of life, with a
/// live driver, it reads between turns. Either way the session itself resumes and others follow;
/// only Gone means take, and a headless lead reads Gone once it has been quiet for 15 minutes
/// (10.1.4; see `a_headless_lead_reads_between_turns_up_to_the_window_edge_and_gone_from_it`).
#[test]
fn an_ended_exec_turn_is_still_the_lead_not_gone() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Codex, "exec-lead");
    let other = r.origin(Provider::Claude, "new-tui");
    // The exec's next turn: its row is live again while the record still says ended.
    r.enroll(&lead, true, r.now - 10.);
    r.write(&lead, r.now - HOUR, true, &[], json!({"mode": "headless"}));
    let v = r.view().unwrap();
    assert_eq!(v.standing, Standing::Live);
    assert_eq!(
        verdict(Some(&v), &lead, Mode::Headless, true),
        Verdict::Resume
    );
    let follow = verdict(Some(&v), &other, Mode::Interactive, true);
    assert_eq!(follow, Verdict::Follow);
    // Between turns: the exec process is gone, its driver lives, it ended 5 minutes ago.
    let r = Room::new(false);
    let driver = r.origin(Provider::Claude, "driver");
    r.enroll(&lead, false, r.now - 5. * MIN);
    r.enroll(&driver, true, r.now - 10.);
    let extra = json!({"mode": "headless", "driver": driver});
    r.write(&lead, r.now - 5. * MIN, true, &[], extra);
    let v = r.view().unwrap();
    assert_eq!(v.standing, Standing::BetweenTurns);
    assert_eq!(
        verdict(Some(&v), &lead, Mode::Headless, true),
        Verdict::Resume
    );
    let follow = verdict(Some(&v), &other, Mode::Interactive, true);
    assert_eq!(follow, Verdict::Follow);
}

// ---- T4, the Codex TUI on the shared daemon -------------------------------------------------

/// A live process whose command line is `codex app-server`, the way `codex_host::shared_host`
/// recognizes the managed daemon (design M4). Killed on drop; it is the test's own child.
struct Daemon(std::process::Child);

impl Daemon {
    fn start() -> Self {
        // `yes` run as argv0 `codex`: no shell in between. Linux can still show the command
        // line a moment after spawn returns, so wait for it before the monitor reads it.
        use std::os::unix::process::CommandExt;
        let child = std::process::Command::new("yes")
            .arg0("codex")
            .arg("app-server")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let d = Self(child);
        // Fixture check that passes today: ps shows the daemon's command line.
        // macOS `yes` rewrites its own argv, so match the start only.
        let argv = crate::bridge::run_state::argv_after_exec(d.0.id(), |a| {
            a.starts_with("codex app-server")
        });
        assert!(argv.starts_with("codex app-server"), "{argv}");
        d
    }

    fn bound(&self) -> (u32, i64) {
        let p = scope::proc_info(self.0.id()).unwrap();
        (p.pid, p.started_at_us)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Room {
    /// Enroll `o` on the daemon's pid, last seen `ago` seconds back, and write an interactive,
    /// not-ended record for it that began at the same time.
    fn daemon_lead(&self, d: &Daemon, o: &Origin, ago: f64) {
        store::explicit_join(&self.db, ROOM, o, Some(d.bound()), self.now - ago).unwrap();
        self.db
            .note_verified_human(&o.session, Mode::Interactive, true, self.now - ago)
            .unwrap();
        self.write(
            o,
            self.now - ago,
            false,
            &[],
            json!({"mode": "interactive"}),
        );
    }
}

#[test]
fn plain_take_succeeds_when_the_bound_lead_dies_during_a_recent_turn() {
    let r = Room::new(true);
    let lead = r.origin(Provider::Claude, "dead-interactive");
    let started = r.now - MIN;
    r.enroll(&lead, false, started);
    r.write(&lead, started, false, &[], json!({"mode": "interactive"}));
    r.db.begin_turn(ROOM, &lead, "open", None, started).unwrap();
    let taker = r.taker("interactive-taker", Mode::Interactive);

    r.take(&taker, false).expect("the bound lead process died");
    assert_eq!(r.json()["lead"]["session"], taker.0.origin.session);
}

#[test]
fn monitor_keeps_a_quiet_shared_host_turn_until_the_bound_process_exits() {
    let r = Room::new(false);
    let host = Daemon::start();
    let lead = r.origin(Provider::Codex, "working-codex");
    // Past the 30-minute shared-host quiet window. Exactly 30 minutes sat on the boundary, and
    // float rounding made the lead live (then challenged) in about 1 run in 10.
    let age = 31. * MIN;
    r.daemon_lead(&host, &lead, age);
    r.write(
        &lead,
        r.now - age,
        false,
        &[],
        json!({"mode": "interactive", "wanted": {"waiting-peer": r.now}}),
    );
    r.db.begin_turn(ROOM, &lead, "quiet", None, r.now - age)
        .unwrap();
    lead::observe_model(&r.db, &lead, Some("gpt-6.2-astra")).unwrap();
    let peer = r.taker("waiting-peer", Mode::Interactive).0.origin;
    let config = include_str!("../../tests/fixtures/bridge/lead.toml")
        .replace("[defaults]", "[defaults]\nauto_handoff = true");
    fs::write(r.keep.join("bridge.toml"), config).unwrap();
    let quotas = json!({"at": r.now, "groups": [
        {"name": "Codex", "buckets": [{"window": "weekly", "left": 0.60}]},
        {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.96}]}
    ]});
    fs::write(r.keep.join("agy-usage.json"), quotas.to_string()).unwrap();

    lead::poll_once(&r.keep, &r.projects, r.now);
    assert_eq!(r.json()["lead"]["session"], lead.session);
    assert!(r.json()["checked_at"].as_f64().unwrap() > r.now - age);
    assert!(r.db.latest_lead_term(ROOM).unwrap().is_none());

    drop(host);
    lead::poll_once(&r.keep, &r.projects, r.now + 61.);
    let transfer = r.db.latest_lead_term(ROOM).unwrap().unwrap();
    assert_eq!(transfer.session, peer.session);
    assert_eq!(transfer.how, "succession");
}

#[test]
fn quiet_open_turn_on_a_shared_codex_host_blocks_plain_take() {
    use crate::bridge::{lead::candidates, team};

    let r = Room::new(true);
    let host = Daemon::start();
    let lead = r.origin(Provider::Codex, "quiet-shared-codex");
    let age = 30. * MIN;
    let started = r.now - age;
    r.daemon_lead(&host, &lead, age);
    lead::observe_model(&r.db, &lead, Some("gpt-6.2-astra")).unwrap();
    r.db.begin_turn(ROOM, &lead, "quiet", Some("long tool"), started)
        .unwrap();
    let taker = r.taker("interactive-taker", Mode::Interactive);

    let (_, pane) =
        r.db.pane_room_snapshot(ROOM, Some(&lead.session), 20, r.now)
            .unwrap();
    assert_eq!(pane.activity[&lead.session].working_since, Some(started));
    let team = team::roster(&r.keep, &r.db, ROOM, team::Viewer::default(), r.now).unwrap();
    assert!(team
        .iter()
        .any(|m| m.session == lead.session && m.state == "busy"));
    let candidates = candidates::gather(
        &r.keep,
        &r.db,
        ROOM,
        None,
        &lead::policy::Policy::load(&r.keep).unwrap(),
        &candidates::GatherOpts {
            now: r.now,
            automatic: true,
            include_incumbent: true,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .unwrap();
    let incumbent = candidates
        .iter()
        .find(|c| c.origin.as_ref() == Some(&lead))
        .unwrap();
    assert!(incumbent.filters.can_turn.is_ok());
    let err = r
        .take(&taker, false)
        .expect_err("plain take displaced a lead with an active turn");
    assert!(
        err.to_string().contains("is leading and was active"),
        "{err}"
    );
    assert_eq!(r.json()["lead"]["session"], lead.session);
    r.take(&taker, true).expect("--force takes the active lead");
}

#[test]
#[ignore = "needs CX codex_host on integration (and E step 2 standing)"]
fn a_tui_on_the_shared_daemon_is_live_with_a_sign_of_life_in_thirty_minutes() {
    let r = Room::new(false);
    let d = Daemon::start();
    let lead = r.origin(Provider::Codex, "01a22d07-tui-on-daemon");
    r.daemon_lead(&d, &lead, 10. * MIN);
    // The daemon pid is alive and the row is not left, yet the pid says nothing about this thread:
    // only the row's own sign of life does.
    assert_eq!(r.view().unwrap().standing, Standing::Live);
}

#[test]
#[ignore = "needs CX codex_host on integration (and E step 2 standing)"]
fn a_tui_on_the_shared_daemon_quiet_for_over_thirty_minutes_is_gone_though_the_daemon_lives() {
    let r = Room::new(false);
    let d = Daemon::start();
    let lead = r.origin(Provider::Codex, "01a22d07-tui-on-daemon");
    r.daemon_lead(&d, &lead, 45. * MIN);
    assert!(scope::is_agent_process_alive(
        d.bound().0,
        Some(d.bound().1)
    ));
    assert_eq!(r.view().unwrap().standing, Standing::Gone);
    // Control: the same ages on a plain TUI that owns its process stay live (pid rule, T4).
    let r2 = Room::new(false);
    let plain = r2.origin(Provider::Codex, "01a22d08-plain-tui");
    r2.enroll(&plain, true, r2.now - 45. * MIN);
    r2.write(
        &plain,
        r2.now - 45. * MIN,
        false,
        &[],
        json!({"mode": "interactive"}),
    );
    assert_eq!(r2.view().unwrap().standing, Standing::Live);
}

#[test]
#[ignore = "needs CX codex_host on integration (and E step 2 standing)"]
fn a_session_end_row_on_the_shared_daemon_is_gone_at_once() {
    let r = Room::new(false);
    let d = Daemon::start();
    let lead = r.origin(Provider::Codex, "01a22d07-tui-on-daemon");
    r.daemon_lead(&d, &lead, MIN);
    assert_eq!(
        r.view().unwrap().standing,
        Standing::Live,
        "control: a minute ago"
    );
    // CX's `end_session`: left_at set the way a reap does (reaped = 1), so a resume can rejoin.
    r.db.with_conn(|c| {
        Ok(c.execute(
            "UPDATE bridge_sessions SET left_at = ?2, reaped = 1 WHERE session = ?1",
            rusqlite::params![lead.session, r.now],
        )?)
    })
    .unwrap();
    assert_eq!(r.view().unwrap().standing, Standing::Gone);
}

#[test]
#[ignore = "needs CX codex_host on integration (and E step 2 standing)"]
fn rows_sharing_one_daemon_pid_are_judged_by_their_own_sign_of_life() {
    let r = Room::new(false);
    let d = Daemon::start();
    let lead = r.origin(Provider::Codex, "01a22d07-quiet-lead");
    let other = r.origin(Provider::Codex, "01a22d09-busy-tui");
    r.daemon_lead(&d, &lead, 45. * MIN);
    // A second thread on the same pid is active now. It must not keep the quiet lead alive.
    store::explicit_join(&r.db, ROOM, &other, Some(d.bound()), r.now).unwrap();
    assert_eq!(r.view().unwrap().origin, lead);
    assert_eq!(r.view().unwrap().standing, Standing::Gone);
}

// ---- S12 WP4: lease lifecycle, seated standing, renew, model gate, term fence ---------------

#[test]
fn lease_is_between_turns_before_expiry_and_gone_after_expiry() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Claude, "headless-claude");
    let driver = r.origin(Provider::Codex, "driver");
    let last_req = r.now - 30. * MIN;
    let lease_until = last_req + 3_600.;
    r.enroll(&lead, false, last_req);
    r.enroll(&driver, true, r.now - 10.);
    r.write(
        &lead,
        last_req,
        true,
        &[],
        json!({
            "mode": "headless",
            "driver": driver,
            "lease_until": lease_until,
            "lease_source": "transcript: 1h cache"
        }),
    );
    let before = standing(&r.keep, &r.db, ROOM, lease_until - 1.0)
        .unwrap()
        .unwrap();
    assert_eq!(before.standing, Standing::BetweenTurns);
    // The lease goes through JSON, which can move it by one ulp.
    assert!(before
        .lease_until
        .is_some_and(|l| (l - lease_until).abs() < 1e-3));
    let after = standing(&r.keep, &r.db, ROOM, lease_until + 1.0)
        .unwrap()
        .unwrap();
    assert_eq!(after.standing, Standing::Gone);
}

#[test]
fn seated_lead_with_no_driver_session_holds_the_lease_and_unseated_dead_driver_does_not() {
    {
        let _seat_guard = lead::seat::SeatEnabledGuard::enable();
        let r = Room::new(false);
        let seat_conv = r.origin(Provider::Agy, "seat-conv-1");
        let lease_until = r.now + 600.;
        r.enroll(&seat_conv, false, r.now - 60.);
        r.write(
            &seat_conv,
            r.now - 60.,
            true,
            &[],
            json!({
                "mode": "headless",
                "lease_until": lease_until,
                "lease_source": "default: no published TTL"
            }),
        );
        lead::seat::write(
            &r.keep,
            ROOM,
            &lead::seat::Seat {
                run: "run-seat-1".into(),
                lane: "neon-lead".into(),
                conversation: Some(seat_conv.session.clone()),
                term: 1,
                last_wake: r.now - 60.,
                wakes: Vec::new(),
                failures: 0,
                paused: false,
                pause_reason: None,
                wake_attempt: 1,
                pending_asks: Vec::new(),
                reported_runs: Default::default(),
                denied_notified_attempt: 0,
                needs_election: false,
                pending_election: None,
            },
        )
        .unwrap();
        let v = standing(&r.keep, &r.db, ROOM, r.now).unwrap().unwrap();
        assert_eq!(v.standing, Standing::BetweenTurns);
        assert_eq!(v.driver, None);
        assert!(lead::current(&r.keep, ROOM).is_some());
    }

    // Unseated headless lead with a dead driver reads Gone even inside the lease.
    let r2 = Room::new(false);
    let unseated = r2.origin(Provider::Codex, "unseated-exec");
    let dead_driver = r2.origin(Provider::Claude, "dead-driver");
    r2.enroll(&unseated, false, r2.now - 60.);
    r2.enroll(&dead_driver, false, r2.now - 60.);
    r2.write(
        &unseated,
        r2.now - 60.,
        true,
        &[],
        json!({
            "mode": "headless",
            "driver": dead_driver,
            "lease_until": r2.now + 600.
        }),
    );
    assert_eq!(r2.view().unwrap().standing, Standing::Gone);
    assert!(lead::current(&r2.keep, ROOM).is_none());
}

#[test]
fn renew_reopens_headless_lead_inside_lease_keeps_term_and_since_and_injects_handoff() {
    let r = Room::new(false);
    let seat_conv = r.origin(Provider::Agy, "seat-conv-renew");
    let driver = r.origin(Provider::Claude, "driver");
    let since = r.now - 120.;
    let lease_until = r.now + 600.;
    r.enroll(&seat_conv, false, r.now - 60.);
    r.enroll(&driver, true, r.now - 10.);
    r.write(
        &seat_conv,
        since,
        true,
        &[],
        json!({
            "mode": "headless",
            "driver": driver,
            "term": 7,
            "pending": true,
            "handoff": "HANDOFF_BODY\n[[CSR:BRIDGE]]",
            "lease_until": lease_until,
            "lease_source": "default: no published TTL"
        }),
    );
    // Past lease: renew does nothing.
    assert!(!lead::renew(&r.keep, ROOM, &seat_conv, lease_until + 5.0).unwrap());
    // Wrong session: renew does nothing.
    let other = r.origin(Provider::Agy, "other-session");
    assert!(!lead::renew(&r.keep, ROOM, &other, r.now).unwrap());
    // Inside lease for the recorded headless lead: reopens and preserves term & since.
    assert!(lead::renew(&r.keep, ROOM, &seat_conv, r.now).unwrap());
    let rec = lead::record(&r.keep, ROOM).unwrap().unwrap();
    assert!(!rec.ended);
    assert_eq!(rec.term, 7);
    assert!((rec.since - since).abs() < 1e-6);
    assert!(rec.lease_until.is_none());
    // Now inject delivers the pending handoff.
    let mut delivered = String::new();
    assert!(lead::inject(&r.keep, ROOM, &seat_conv, |b| {
        delivered = b.to_owned();
        true
    }));
    assert!(delivered.contains("HANDOFF_BODY"));

    // Interactive lead that ended is never renewed.
    let r2 = Room::new(false);
    let interactive = r2.origin(Provider::Claude, "interactive-ended");
    r2.enroll(&interactive, true, r2.now - 30.);
    r2.write(
        &interactive,
        r2.now - 60.,
        true,
        &[],
        json!({"mode": "interactive", "lease_until": r2.now + 600.}),
    );
    assert!(!lead::renew(&r2.keep, ROOM, &interactive, r2.now).unwrap());
}

#[test]
fn model_gate_blocks_worker_and_unknown_models_even_with_force_and_register_run() {
    let r = Room::new(true);
    let worker_model = r.taker("sonnet-taker", Mode::Interactive);
    lead::observe_model(&r.db, &worker_model.0.origin, Some("claude-sonnet-5-5")).unwrap();
    // Remove observed neon model? Wait: `taker()` observed neon on Agy; switch to `claude` or observe `gemini-4-hydrogen-high` on Agy.
    lead::observe_model(
        &r.db,
        &worker_model.0.origin,
        Some("gemini-4-hydrogen-high"),
    )
    .unwrap();
    assert!(r.take(&worker_model, false).is_err());
    assert!(r.take(&worker_model, true).is_err());
    assert!(!r.record_path().exists());

    // Unknown model on Claude (no usage file, no transcript) is also refused even with --force.
    let unknown = r.origin(Provider::Claude, "unknown-claude");
    let (pid, start) = me();
    store::explicit_join(&r.db, ROOM, &unknown, Some((pid, start)), r.now).unwrap();
    r.db.note_verified_human(&unknown.session, Mode::Interactive, true, r.now)
        .unwrap();
    let proc_info = scope::proc_info(pid).unwrap();
    let caller = (
        BoundCaller {
            room: ROOM.into(),
            origin: unknown,
        },
        vec![ProcInfo {
            comm: "claude".into(),
            ..proc_info
        }],
    );
    assert!(r.take(&caller, false).is_err());
    assert!(r.take(&caller, true).is_err());

    // Eligible taker succeeds and logs a bridge_lead_terms row.
    let ok_taker = r.taker("good-neon", Mode::Interactive);
    assert!(r.take(&ok_taker, false).is_ok());
    let latest = crate::bridge::store_lead::latest(&r.db, ROOM)
        .unwrap()
        .unwrap();
    assert_eq!(latest.session, "good-neon");
    assert_eq!(latest.term, 1);
    assert_eq!(latest.how, "manual");

    // register_run on a fresh room enforces the model gate too.
    let r2 = Room::new(true);
    let bad_lead = r2.origin(Provider::Agy, "bad-lead");
    r2.enroll(&bad_lead, true, r2.now);
    lead::observe_model(&r2.db, &bad_lead, Some("gemini-2-flash")).unwrap();
    let run_id = uuid::Uuid::new_v4().to_string();
    let run: crate::bridge::run_state::Run = serde_json::from_value(json!({
        "id": run_id, "room": ROOM, "lead": bad_lead, "worktree": r2.repo,
        "directory": r2.keep.join(&run_id), "lane": "fixture", "provider": "agy",
        "label": "fixture", "model": "neon", "created": r2.now, "task_key": "test",
        "conversation": null, "pid": 0, "start": 0,
        "argv": "", "state": "starting", "detail": "", "last_item": "", "grants": [],
        "before": [], "after": [], "attempt": 0
    }))
    .unwrap();
    let err = lead::register_run(&r2.keep, &run).unwrap_err().to_string();
    assert!(err.contains("cannot lead"));
}

#[test]
fn term_fence_refuses_stale_csr_lead_term() {
    let r = Room::new(false);
    let lead = r.origin(Provider::Agy, "term8-lead");
    r.enroll(&lead, true, r.now);
    r.write(
        &lead,
        r.now,
        false,
        &[],
        json!({"handoff": "Term 8 handoff", "term": 8}),
    );
    // Thread-local stand-in: a process-wide CSR_LEAD_TERM fenced parallel lead tests (CI 12-01).
    lead::LEAD_TERM_ENV.with(|t| *t.borrow_mut() = Some("7".into()));
    let res = lead::require_current(&r.keep, ROOM);
    lead::LEAD_TERM_ENV.with(|t| *t.borrow_mut() = None);
    let msg = res.unwrap_err().to_string();
    assert!(msg.contains("This turn belongs to lead term 7. The room is at term 8."));
}

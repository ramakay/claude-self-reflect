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

//! One atomic room record owns the routing decision for all adopted runs.
//! Per-run state files remain readable by older supervisors. Task provenance
//! always uses the launcher, even across successive handoffs.
use super::{
    config, gates,
    item::{self, ItemKind, Origin, Provider, Trust},
    run_state::{self, Run},
    scope::{self, BoundCaller},
    standing::Standing,
    store::{self, BridgeStore, PublishRequest},
};
use crate::companion::private;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod handoff_tests;
pub(super) mod identity;
pub(crate) mod report;
#[cfg(test)]
mod review_tests;
pub(super) use identity::observe as observe_model;
pub(crate) use identity::{current_claude_model, format_node_label, harness, label, LeadInfo};
mod monitor;
// S12 parts 2, 2b, 2c and 3 (design: .plans/release-10.1.4/s12/DESIGN.md). One line per module so
// the work packages never edit the same line.
pub(crate) mod candidates; // WP4
pub(crate) mod drive; // WP3
pub(crate) mod election; // WP2
pub(crate) mod eligible; // WP1
pub(crate) mod lease; // WP1
pub(crate) mod policy; // WP1
pub(crate) mod seat; // WP3
pub(crate) use monitor::spawn_for_daemon;
pub fn poll_once(keep: &Path, projects: &Path, now: f64) {
    monitor::poll(keep, projects, now);
}
pub(super) use monitor::Duty;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ElectionSummary {
    pub at: f64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_up: Option<String>,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Serialize, Deserialize)]
pub(super) struct RoomLead {
    pub lead: Origin,
    #[serde(default)]
    pub(super) info: Option<LeadInfo>,
    pub launchers: BTreeMap<String, Origin>,
    pub(super) since: f64,
    pub(super) ended: bool,
    closing_note: String,
    handoff: String,
    pending: bool,
    #[serde(default)]
    announced: bool,
    #[serde(default)]
    room: String,
    #[serde(default)]
    available: BTreeMap<String, bool>,
    #[serde(default)]
    checked_at: f64,
    #[serde(default)]
    duties: BTreeMap<String, String>,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) previous: Vec<String>,
    #[serde(default)]
    observers: BTreeMap<String, LeadInfo>,
    #[serde(default)]
    pub(super) automatic: bool,
    #[serde(default)]
    force_hold: bool,
    #[serde(default)]
    blocked_since: Option<f64>,
    #[serde(default)]
    recovering: BTreeMap<String, f64>,
    /// NEWSESSION1: how the lead runs, written only by `take`. An older record has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mode: Option<store::Mode>,
    /// NEWSESSION1: the live session that started a headless lead, written only by `take`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) driver: Option<Origin>,
    /// S12: monotonically increasing term number per room.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) term: u64,
    /// S12 part 2: unix seconds until which an ended headless lead holds its lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) lease_until: Option<f64>,
    /// S12 part 2: explanation of the lease duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) lease_source: Option<String>,
    /// S12 part 3: last election outcome summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) election: Option<ElectionSummary>,
    /// S12 part 3: sessions recently refused a lead command (session -> unix seconds).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) wanted: BTreeMap<String, f64>,
    /// Distinct outcome when `pending` clears ("picked_up" or "cancelled_on_end").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending_outcome: Option<String>,
}

fn take_lock(keep: &Path, room: &str, force: bool) -> Result<File> {
    private::ensure_dir(&keep.join("bridge-leads"), keep)?;
    let lock = run_state::lock(&path(keep, room).with_extension("take-lock"))?;
    if force {
        fs2::FileExt::lock_exclusive(&lock)?;
    } else {
        try_lock_briefly(&lock, "Another take is in progress. Try again.")?;
    }
    Ok(lock)
}

fn path(keep: &Path, room: &str) -> PathBuf {
    keep.join("bridge-leads")
        .join(blake3::hash(room.as_bytes()).to_hex().as_str())
}

pub(super) fn record(keep: &Path, room: &str) -> Result<Option<RoomLead>> {
    match fs::read(path(keep, room)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save(keep: &Path, room: &str, state: &RoomLead) -> Result<()> {
    Ok(private::write_atomic(
        &path(keep, room),
        &serde_json::to_string(state)?,
        keep,
    )?)
}

pub(super) fn room_lock(keep: &Path, room: &str, try_only: bool) -> Result<File> {
    let dir = keep.join("bridge-leads");
    private::ensure_dir(&dir, keep)?;
    let lock = run_state::lock(&path(keep, room).with_extension("lock"))?;
    if try_only {
        try_lock_briefly(&lock, "Another lead operation is in progress. Try again.")?;
    } else {
        fs2::FileExt::lock_exclusive(&lock)?;
    }
    Ok(lock)
}

/// Bounded non-blocking lock for hot-path hook acks: one try plus at most one 2 ms retry.
fn room_lock_fast(keep: &Path, room: &str) -> Result<File> {
    let dir = keep.join("bridge-leads");
    private::ensure_dir(&dir, keep)?;
    let lock = run_state::lock(&path(keep, room).with_extension("lock"))?;
    if let Err(first) = fs2::FileExt::try_lock_exclusive(&lock) {
        std::thread::sleep(std::time::Duration::from_millis(2));
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| {
            anyhow::Error::from(first).context("Another lead operation is in progress.")
        })?;
    }
    Ok(lock)
}

fn recipient_delivery_lock(keep: &Path, session: &str) -> Result<Option<File>> {
    let dir = keep.join("bridge-leads").join("deliver");
    private::ensure_dir(&dir, keep)?;
    let hash = blake3::hash(session.as_bytes()).to_hex();
    let lock = run_state::lock(&dir.join(format!("{hash}.lock")))?;
    for attempt in 0..5 {
        if fs2::FileExt::try_lock_exclusive(&lock).is_ok() {
            return Ok(Some(lock));
        }
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    Ok(None)
}

/// A child forked by another thread (gate commands, git, agy) holds a copy of a flock until it
/// execs, so a free lock can read as busy for a moment. Retry for up to 250 ms before refusing.
fn try_lock_briefly(lock: &File, busy: &'static str) -> Result<()> {
    let mut tries = 0;
    while let Err(e) = fs2::FileExt::try_lock_exclusive(lock) {
        tries += 1;
        if tries >= 25 {
            return Err(anyhow::Error::from(e).context(busy));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

pub(super) fn route(keep: &Path, run: &Run) -> Result<Option<Origin>> {
    Ok(record(keep, &run.room)?
        .filter(|r| r.launchers.contains_key(&run.id))
        .map(|r| r.lead))
}

pub(crate) fn current(keep: &Path, room: &str) -> Option<LeadInfo> {
    if !scope::is_enabled(keep) {
        return None;
    }
    let lead = record(keep, room).ok().flatten()?;
    if lead.ended {
        let now = store::now_secs();
        let db_path = store::default_path(keep);
        let holds = if db_path.exists() {
            BridgeStore::open_for_hook(&db_path)
                .ok()
                .and_then(|db| super::standing::of_record_in(keep, &db, room, &lead, now).ok())
                .is_some_and(|v| v.standing == Standing::BetweenTurns)
        } else {
            lead.mode == Some(store::Mode::Headless)
                && lead.lease_until.is_some_and(|until| now < until)
        };
        if !holds {
            return None;
        }
    }
    current_info(keep, lead)
}

pub(super) fn effective_term(db: &BridgeStore, room: &str, state: &RoomLead) -> u64 {
    let table_term = super::store_lead::latest(db, room)
        .ok()
        .flatten()
        .filter(|r| r.session == state.lead.session)
        .map_or(0, |r| r.term);
    state.term.max(table_term)
}

pub(super) fn latest_room_term(
    db: Option<&BridgeStore>,
    room: &str,
    state: Option<&RoomLead>,
) -> u64 {
    let rec_term = state.map_or(0, |s| s.term);
    let table_term = db
        .and_then(|d| super::store_lead::latest(d, room).ok().flatten())
        .map_or(0, |r| r.term);
    rec_term.max(table_term)
}

pub(super) fn next_room_term(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    prior: Option<&RoomLead>,
) -> Result<u64> {
    let db_next = db.next_lead_term(room)?;
    let rec_next = prior.map_or(0, |p| p.term) + 1;
    let seat_next = seat::read(keep, room).ok().flatten().map_or(0, |s| s.term) + 1;
    Ok(db_next.max(rec_next).max(seat_next))
}

pub(super) fn next_room_term_from_keep(keep: &Path, room: &str) -> u64 {
    let prior = record(keep, room).ok().flatten();
    let db_path = store::default_path(keep);
    if db_path.exists() {
        if let Ok(db) = BridgeStore::open_for_hook(&db_path) {
            if let Ok(t) = next_room_term(keep, &db, room, prior.as_ref()) {
                return t;
            }
        }
    }
    let rec_next = prior.map_or(0, |p| p.term) + 1;
    let seat_next = seat::read(keep, room).ok().flatten().map_or(0, |s| s.term) + 1;
    rec_next.max(seat_next)
}

pub(crate) fn room_roles(
    keep: &Path,
    room: &str,
) -> (Option<LeadInfo>, BTreeMap<String, LeadInfo>) {
    if !scope::is_enabled(keep) {
        return Default::default();
    }
    let Some(mut lead) = record(keep, room).ok().flatten() else {
        return Default::default();
    };
    let observers = std::mem::take(&mut lead.observers);
    // The room always has a lead. An ended record is the lead between turns (a headless
    // `codex exec` lead ends after every turn) until another session takes the lead.
    (current_info(keep, lead), observers)
}

fn current_info(keep: &Path, lead: RoomLead) -> Option<LeadInfo> {
    // A Claude lead's model is what its own files say now; the stored snapshot may be older.
    let live = (lead.lead.provider == Provider::Claude)
        .then(|| identity::current_claude_model(keep, &lead.lead.session))
        .flatten();
    if let Some(model) = live {
        let mut info = lead.info.clone().unwrap_or_else(|| LeadInfo {
            origin: lead.lead.clone(),
            harness: identity::harness(Provider::Claude).into(),
            role: "lead".into(),
            label: String::new(),
            model: None,
        });
        info.label = identity::label(Provider::Claude, Some(&model));
        info.model = Some(model);
        return Some(info);
    }
    if let Some(mut info) = lead.info.clone().filter(|i| i.model.is_some()) {
        info.label = identity::label(info.origin.provider, info.model.as_deref());
        return Some(info);
    }
    recover_origin_info(keep, &lead.lead).or_else(|| {
        lead.info.map(|mut info| {
            info.label = identity::label(info.origin.provider, info.model.as_deref());
            info
        })
    })
}

pub(crate) fn recover_origin_info(keep: &Path, origin: &Origin) -> Option<LeadInfo> {
    let db_path = store::default_path(keep);
    if !db_path.exists() {
        let model = (origin.provider == Provider::Claude)
            .then(|| identity::current_claude_model(keep, &origin.session))
            .flatten();
        return Some(LeadInfo {
            origin: origin.clone(),
            harness: identity::harness(origin.provider).into(),
            role: "lead".into(),
            label: identity::label(origin.provider, model.as_deref()),
            model,
        });
    }
    let db = BridgeStore::open_for_hook(&db_path).ok()?;
    identity::load_with_keep(keep, &db, None, origin).ok()
}

#[derive(Debug, Clone)]
pub(super) struct Authority {
    pub term: u64,
}

fn mark_wanted_caller(keep: &Path, room: &str, db: Option<&BridgeStore>) {
    let Some(db) = db else { return };
    let scope::BindResult::Bound(caller) = scope::bind_mcp(db) else {
        return;
    };
    if caller.room != room {
        return;
    }
    let now = store::now_secs();
    let Ok(_guard) = room_lock(keep, room, true) else {
        return;
    };
    if let Ok(Some(mut state)) = record(keep, room) {
        if state.lead.session != caller.origin.session {
            state.wanted.retain(|_, ts| now - *ts <= 900.0);
            state.wanted.insert(caller.origin.session, now);
            let _ = save(keep, room, &state);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only stand-in for `CSR_LEAD_TERM`: the variable is process-wide, and setting it in
    /// one `cargo test` thread fenced the lead tests running beside it (CI 12-01).
    pub(super) static LEAD_TERM_ENV: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    /// Test-only stand-in for `scope::bind_mcp` so multi-actor run-control tests can switch callers safely.
    pub(super) static CALLER_OVERRIDE: std::cell::RefCell<Option<(String, Origin)>> =
        const { std::cell::RefCell::new(None) };
}

/// The seat's term fence, `CSR_LEAD_TERM`, as set by `launch` for a lead seat.
pub(super) fn lead_term_env() -> Option<String> {
    #[cfg(test)]
    if let Some(v) = LEAD_TERM_ENV.with(|c| c.borrow().clone()) {
        return Some(v);
    }
    std::env::var("CSR_LEAD_TERM").ok()
}

pub(super) struct RunControl {
    pub(super) term: u64,
    pub(super) is_launcher: bool,
}

pub(super) fn launcher(keep: &Path, run: &Run) -> Origin {
    if run.seat {
        return run.lead.clone();
    }
    record(keep, &run.room)
        .ok()
        .flatten()
        .and_then(|s| s.launchers.get(&run.id).cloned())
        .unwrap_or_else(|| run.lead.clone())
}

fn check_term_fence(
    hook_db: Option<&BridgeStore>,
    room: &str,
    state: Option<&RoomLead>,
) -> Result<()> {
    if let Some(raw_term) = lead_term_env().filter(|s| !s.trim().is_empty()) {
        let env_term: u64 = raw_term.trim().parse().context("invalid CSR_LEAD_TERM")?;
        let room_term = latest_room_term(hook_db, room, state);
        if room_term > 0 && env_term != room_term {
            bail!("This turn belongs to lead term {env_term}. The room is at term {room_term}.");
        }
    }
    Ok(())
}

/// Existing shells can still operate legacy rooms. After a handoff, a
/// supervisor command must come from the process enrolled as the new lead.
pub(super) fn require_current(keep: &Path, room: &str) -> Result<Authority> {
    let state = record(keep, room)?;
    let db_path = store::default_path(keep);
    let hook_db = db_path
        .exists()
        .then(|| BridgeStore::open_for_hook(&db_path).ok())
        .flatten();
    check_term_fence(hook_db.as_ref(), room, state.as_ref())?;
    if state.as_ref().is_none_or(|s| s.handoff.is_empty()) {
        let term = latest_room_term(hook_db.as_ref(), room, state.as_ref());
        return Ok(Authority { term });
    }
    let state = state.expect("checked non-empty handoff");
    if state.ended {
        mark_wanted_caller(keep, room, hook_db.as_ref());
        bail!("This lead session ended. Take the lead first.");
    }
    let db = BridgeStore::open(&db_path)?;
    let name = state
        .info
        .as_ref()
        .map(|info| info.label.as_str())
        .unwrap_or_else(|| identity::harness(state.lead.provider));
    #[cfg(test)]
    if let Some((caller_room, caller_origin)) = CALLER_OVERRIDE.with(|c| c.borrow().clone()) {
        if !(caller_room == room && caller_origin.session == state.lead.session) {
            if caller_room == room && caller_origin.session != state.lead.session {
                mark_wanted_caller(keep, room, Some(&db));
            }
            bail!("{name} is the room lead.");
        }
        return Ok(Authority {
            term: effective_term(&db, room, &state),
        });
    }
    let scope::BindResult::Bound(caller) = scope::bind_mcp(&db) else {
        bail!("{name} is the room lead.")
    };
    let session = db
        .session_by_id(&caller.origin.session)?
        .context("Unenrolled lead session.")?;
    if !(caller.room == room
        && caller.origin.session == state.lead.session
        && caller_has_ancestor(&session))
    {
        if caller.room == room && caller.origin.session != state.lead.session {
            mark_wanted_caller(keep, room, Some(&db));
        }
        bail!("{name} is the room lead.");
    }
    let term = effective_term(&db, room, &state);
    Ok(Authority { term })
}

pub(super) fn verified_origin(keep: &Path, room: &str) -> Option<Origin> {
    #[cfg(test)]
    if let Some((caller_room, caller_origin)) = CALLER_OVERRIDE.with(|c| c.borrow().clone()) {
        return (caller_room == room).then_some(caller_origin);
    }
    let db = BridgeStore::open(&store::default_path(keep)).ok()?;
    let scope::BindResult::Bound(caller) = scope::bind_mcp(&db) else {
        return None;
    };
    let session = db.session_by_id(&caller.origin.session).ok()??;
    (caller.room == room && caller_has_ancestor(&session)).then_some(caller.origin)
}

/// Allow either the run's launcher or the current room lead to control a non-seat run.
pub(super) fn require_run_control(keep: &Path, run: &Run) -> Result<RunControl> {
    let state = record(keep, &run.room)?;
    let db_path = store::default_path(keep);
    let hook_db = db_path
        .exists()
        .then(|| BridgeStore::open_for_hook(&db_path).ok())
        .flatten();
    check_term_fence(hook_db.as_ref(), &run.room, state.as_ref())?;
    if !run.seat {
        let owner = launcher(keep, run);
        if verified_origin(keep, &run.room).is_some_and(|caller| caller.session == owner.session) {
            return Ok(RunControl {
                term: latest_room_term(hook_db.as_ref(), &run.room, state.as_ref()),
                is_launcher: true,
            });
        }
    }
    let auth = require_current(keep, &run.room)?;
    Ok(RunControl {
        term: auth.term,
        is_launcher: false,
    })
}

fn caller_has_ancestor(session: &super::store::SessionRecord) -> bool {
    scope::ancestor_chain(scope::current_ppid())
        .iter()
        .any(|p| {
            Some(p.pid) == session.agent_pid && Some(p.started_at_us) == session.agent_started_at
        })
}

pub(super) fn require_cwd(keep: &Path, cwd: &Path) -> Result<Authority> {
    if let Some((room, _)) = scope::resolve_room(
        cwd,
        std::time::Instant::now() + std::time::Duration::from_millis(150),
    ) {
        return require_current(keep, &room);
    }
    Ok(Authority { term: 0 })
}

fn new_record(lead: Origin, since: f64) -> RoomLead {
    RoomLead {
        lead,
        info: None,
        since,
        ended: false,
        pending: false,
        handoff: String::new(),
        closing_note: String::new(),
        launchers: BTreeMap::new(),
        announced: false,
        room: String::new(),
        available: BTreeMap::new(),
        checked_at: 0.,
        duties: BTreeMap::new(),
        labels: BTreeMap::new(),
        previous: Vec::new(),
        observers: BTreeMap::new(),
        automatic: false,
        force_hold: false,
        blocked_since: None,
        recovering: BTreeMap::new(),
        mode: None,
        driver: None,
        term: 0,
        lease_until: None,
        lease_source: None,
        election: None,
        wanted: BTreeMap::new(),
        pending_outcome: None,
    }
}

pub(super) fn register_run(keep: &Path, run: &Run) -> Result<()> {
    let _guard = room_lock(keep, &run.room, false)?;
    let existing = record(keep, &run.room)?;
    let is_new = existing.is_none();
    let mut room = match existing {
        Some(room) => room,
        None => legacy(&run_state::list(keep)?, &run.room)?
            .unwrap_or_else(|| new_record(run.lead.clone(), run.created)),
    };
    room.room.clone_from(&run.room);
    let db = BridgeStore::open(&store::default_path(keep))?;
    room.info = Some(identity::load_with_keep(keep, &db, None, &room.lead)?);
    if is_new {
        let policy = policy::Policy::load(keep)?;
        let facts = eligible::facts(keep, &db, &room.lead, None);
        let judgment = eligible::judge(&policy, &facts);
        ensure!(
            judgment.eligible && judgment.class == Some(eligible::Class::Lead),
            "{} cannot lead: {}",
            room.info.as_ref().map_or("Session", |i| i.label.as_str()),
            judgment.reason
        );
    }
    ensure!(
        !room.ended && room.lead.session == run.lead.session,
        "{} is the room lead.",
        room.info.as_ref().unwrap().label
    );
    save(keep, &run.room, &room)?;
    run_state::save(keep, run)
}

pub(super) fn in_progress(run: &Run) -> bool {
    match run.state.as_str() {
        "starting" | "waiting on lead" => true,
        "done" | "error" => false,
        _ => {
            run_state::alive(run)
                || run
                    .supervisor
                    .is_some_and(|(pid, start)| scope::is_agent_process_alive(pid, Some(start)))
        }
    }
}

pub(super) fn adopt_resume(keep: &Path, run: &mut Run) -> Result<()> {
    let _guard = room_lock(keep, &run.room, false)?;
    let ctl = require_run_control(keep, run)?;
    if ctl.is_launcher {
        let owner = launcher(keep, run);
        if let Some(mut state) = record(keep, &run.room)? {
            state
                .launchers
                .entry(run.id.clone())
                .or_insert_with(|| owner.clone());
            save(keep, &run.room, &state)?;
        }
        if let Some(worker) = &run.conversation {
            let db = BridgeStore::open(&store::default_path(keep))?;
            super::runs::set_roles(&db, &run.id, &owner, run.provider, worker)?;
        }
        return Ok(());
    }
    adopt_resumed_run_locked(keep, run)
}

fn adopt_resumed_run_locked(keep: &Path, run: &mut Run) -> Result<()> {
    let Some(mut state) = record(keep, &run.room)? else {
        return Ok(());
    };
    ensure!(!state.ended, "The room lead ended. Take the lead first.");
    state
        .launchers
        .entry(run.id.clone())
        .or_insert_with(|| run.lead.clone());
    run.lead = state.lead.clone();
    if let Some(worker) = &run.conversation {
        let db = BridgeStore::open(&store::default_path(keep))?;
        super::runs::set_roles(&db, &run.id, &state.lead, run.provider, worker)?;
    }
    save(keep, &run.room, &state)
}

fn legacy(runs: &[Run], room: &str) -> Result<Option<RoomLead>> {
    let live: Vec<_> = runs
        .iter()
        .filter(|r| r.room == room && in_progress(r))
        .collect();
    let last = live
        .last()
        .copied()
        .or_else(|| runs.iter().rev().find(|r| r.room == room));
    let Some(last) = last else { return Ok(None) };
    ensure!(
        live.iter().all(|r| r.lead.session == last.lead.session),
        "This room has live runs owned by different leads. Resolve their ownership first."
    );
    Ok(Some(new_record(last.lead.clone(), last.created)))
}

#[cfg(test)]
fn check_idle(db: &BridgeStore, room: &str, previous: &RoomLead, now: f64) -> Result<()> {
    check_idle_in(None, db, room, previous, now)
}

fn check_idle_in(
    keep: Option<&Path>,
    db: &BridgeStore,
    room: &str,
    previous: &RoomLead,
    now: f64,
) -> Result<()> {
    // NEWSESSION1: a gone lead is taken; a headless lead between turns is followed.
    let view = match keep {
        Some(k) => super::standing::of_record_in(k, db, room, previous, now)?,
        None => super::standing::of_record(db, room, previous, now)?,
    };
    match view.standing {
        Standing::Gone => return Ok(()),
        Standing::BetweenTurns => {
            if let Some(until) = previous.lease_until {
                let wait = ((until - now).max(0.) / 60.).ceil().max(1.) as u64;
                let mins = ((until - view.last_active).max(0.) / 60.).round().max(1.) as u64;
                let until_clock = crate::companion::recall::date(until, "%H:%M %Z");
                let source_part = previous
                    .lease_source
                    .as_deref()
                    .map(|s| format!("; {s}"))
                    .unwrap_or_default();
                let term_part = if view.term > 0 {
                    format!(", term {}", view.term)
                } else {
                    String::new()
                };
                let driver_part = view
                    .driver
                    .map(|d| format!(" (driven by {})", identity::harness(d.provider)))
                    .unwrap_or_default();
                bail!(
                    "{} is leading and is between turns{driver_part}, lease until {until_clock} ({mins} min after its last request{source_part}){term_part}. \
                     Follow it, or take the lead with --force. A plain take works once the lease ends (about {wait} min more).",
                    view.label,
                )
            }
            let wait = ((900. - (now - view.last_active).max(0.)) / 60.)
                .ceil()
                .max(1.) as u64;
            bail!(
                "{} is leading and is between turns{}. Follow it, or take the lead with --force. \
                 A plain take works once it has been quiet for 15 minutes (about {wait} min more).",
                view.label,
                view.driver
                    .map(|d| format!(" (driven by {})", identity::harness(d.provider)))
                    .unwrap_or_default()
            )
        }
        Standing::Live => {}
    }
    let age = (now - view.last_active).max(0.);
    ensure!(
        super::standing::session_idle_gone(view.last_active, now)
            && !super::standing::active_turns(db, room, now)?.contains(&previous.lead.session),
        "{} is leading and was active {} min ago.",
        identity::load(db, &previous.lead)?.label,
        (age / 60.) as u64
    );
    Ok(())
}

fn worker_session(runs: &[Run], session: &str, chain: &[scope::ProcInfo]) -> bool {
    runs.iter().any(|r| {
        !r.seat
            && (r.conversation.as_deref() == Some(session)
                || chain.iter().any(|p| {
                    (p.pid, p.started_at_us) == (r.pid, r.start)
                        || Some((p.pid, p.started_at_us)) == r.supervisor
                }))
    })
}

pub(crate) fn take(
    keep: &Path,
    projects: &Path,
    db: &BridgeStore,
    caller: &BoundCaller,
    chain: &[scope::ProcInfo],
    force: bool,
) -> Result<String> {
    let mut out = String::new();
    let _ = take_and_deliver(keep, projects, db, caller, chain, force, |text| {
        out = text.to_owned();
        true
    })?;
    Ok(out)
}

pub(crate) fn take_and_deliver(
    keep: &Path,
    projects: &Path,
    db: &BridgeStore,
    caller: &BoundCaller,
    chain: &[scope::ProcInfo],
    force: bool,
    deliver: impl FnOnce(&str) -> bool,
) -> Result<bool> {
    ensure!(scope::is_enabled(keep), "The bridge is disabled.");
    ensure!(
        std::env::var_os("CSR_BRIDGE_RUN").is_none(),
        "Only the owner's interactive session can take the lead."
    );
    let enrolled = db
        .session_by_id(&caller.origin.session)?
        .context("Enroll this session first.")?;
    let host = chain
        .iter()
        .find(|p| scope::provider_of_comm(&p.comm).is_some())
        .context("Take the lead from an enrolled agent session.")?;
    ensure!(
        scope::provider_of_comm(&host.comm) == Some(caller.origin.provider)
            && enrolled.agent_pid == Some(host.pid)
            && enrolled.agent_started_at == Some(host.started_at_us)
            && enrolled.left_at.is_none()
            && enrolled.room == caller.room,
        "The bridge could not verify this session's process."
    );
    let _take_lock = take_lock(keep, &caller.room, force)?;
    let guard = room_lock(keep, &caller.room, !force)?;
    let runs = run_state::list(keep)?;
    ensure!(
        !worker_session(&runs, &caller.origin.session, chain),
        "A worker session cannot take the lead."
    );
    // NEWSESSION1: a headless session (codex exec, agy -p, claude -p) takes only when told to.
    let taker =
        super::standing::caller_mode(db, caller.origin.provider, &caller.origin.session, host.pid)?;
    // S12 part 2b: model capability gate (rung >= 4); --force never bypasses the gate.
    let policy = policy::Policy::load(keep)?;
    let _ = identity::recover_claude_with_keep(db, Some(keep), Some(projects), &caller.origin);
    let taker_facts = eligible::facts(keep, db, &caller.origin, None);
    let taker_judgment = eligible::judge(&policy, &taker_facts);
    if !taker_judgment.eligible || taker_judgment.class != Some(eligible::Class::Lead) {
        let who = identity::load_with_keep(keep, db, Some(projects), &caller.origin)
            .map(|i| i.label)
            .unwrap_or_else(|_| label(caller.origin.provider, taker_facts.model.as_deref()));
        bail!("{who} cannot lead: {}", taker_judgment.reason);
    }
    let now = store::now_secs();
    let prior = match record(keep, &caller.room)? {
        Some(state) => Some(state),
        None => legacy(&runs, &caller.room)?,
    };
    // A headless lead taking its own record back (its next turn) needs no --force.
    ensure!(
        force
            || taker == store::Mode::Interactive
            || prior
                .as_ref()
                .is_some_and(|p| p.lead.session == caller.origin.session),
        "A headless session takes the lead only with --force."
    );
    if let Some(old) = &prior {
        let _ = identity::recover_claude_with_keep(db, Some(keep), Some(projects), &old.lead);
        if old.lead.session == caller.origin.session
            && old.lead.provider == caller.origin.provider
            && !old.ended
            && !old.handoff.is_empty()
        {
            let mut state = prior.expect("room just matched");
            if force {
                state.force_hold = true;
                state.blocked_since = None;
                state.checked_at = now;
                save(keep, &caller.room, &state)?;
            }
            if state.pending {
                store::touch_addressed_signal(keep, &caller.origin.session);
            }
            announce(keep, db, caller, &mut state, &runs)?;
            let output = state.handoff.clone();
            let term = state.term;
            drop(guard);
            sync_states(keep, &runs, &state)?;
            if !deliver(&output) {
                return Ok(false);
            }
            if state.pending {
                finalize_manual_pickup(keep, db, &caller.room, &caller.origin, term, now)?;
            } else {
                mark_briefed_if_present(db, &caller.origin.session, now);
            }
            return Ok(true);
        }
        if !force && old.lead.session != caller.origin.session {
            check_idle_in(Some(keep), db, &caller.room, old, now)?;
        }
    }
    drop(guard);
    let root = config::repo_root(Path::new(&caller.origin.worktree))?;
    let _ = identity::recover_claude_with_keep(db, Some(keep), Some(projects), &caller.origin);
    let cfg = config::load(keep, &root)?.config;
    let live: Vec<_> = runs
        .iter()
        .filter(|r| r.room == caller.room && in_progress(r))
        .collect();
    let old = prior.as_ref().map(|r| &r.lead);
    let mut labels = BTreeMap::new();
    for run in &live {
        labels.insert(
            run.provider.as_str().into(),
            label(run.provider, Some(&run.model)),
        );
    }
    for origin in old.into_iter().chain(std::iter::once(&caller.origin)) {
        labels.insert(
            origin.provider.as_str().into(),
            identity::load(db, origin)?.label,
        );
    }
    // An unknown meter refuses only while the old lead still stands (NEWSESSION1).
    let lead_gone = match &prior {
        Some(p) => {
            super::standing::of_record_in(keep, db, &caller.room, p, now)?.standing
                == Standing::Gone
        }
        None => true,
    };
    let quotas = report::quotas(&cfg, keep, Some(caller.origin.provider), &labels, lead_gone)?;
    let driver = match taker {
        store::Mode::Headless => {
            super::standing::driver_from_chain(db, &caller.room, &caller.origin.session, chain)?
        }
        store::Mode::Interactive => None,
    };
    let cands = candidates::gather(
        keep,
        db,
        &caller.room,
        Some(&cfg),
        &policy,
        &candidates::GatherOpts {
            now,
            automatic: false,
            include_incumbent: false,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .ok();
    let guard = room_lock(keep, &caller.room, !force)?;
    let runs = run_state::list(keep)?;
    let latest = match record(keep, &caller.room)? {
        Some(s) => Some(s),
        None => legacy(&runs, &caller.room)?,
    };
    let version = |s: &RoomLead| (s.lead.session.clone(), s.since.to_bits(), s.term);
    ensure!(
        prior.as_ref().map(version) == latest.as_ref().map(version),
        "Room leadership changed. Try again."
    );
    let next_term = next_room_term(keep, db, &caller.room, latest.as_ref())?;
    let election_outcome = cands.as_deref().map(|list| {
        (
            list,
            election::elect(list, &policy, election::seed(&caller.room, next_term)),
        )
    });
    let scores_json = election_outcome
        .as_ref()
        .and_then(|(_, outcome)| election::scores_json(outcome).ok());
    let mut runner_up: Option<String> = None;
    let mut note_line = String::new();
    if let Some((list, outcome)) = &election_outcome {
        runner_up = outcome
            .ranked
            .iter()
            .filter(|r| r.scores.is_some() && Some(r.index) != outcome.winner)
            .map(|r| r.label.clone())
            .next();
        if let Some(w_idx) = outcome.winner {
            let winner = &list[w_idx];
            let is_caller = winner
                .origin
                .as_ref()
                .is_some_and(|o| o.session == caller.origin.session);
            if !is_caller {
                if let Some(lane) = &winner.seat_lane {
                    note_line = format!(
                        "\nTaken, term {next_term}. Note: {} ranked first ({}). Hand over with `bridge run {lane} --brief <FILE> --worktree <W>`.",
                        winner.label, outcome.reason
                    );
                } else {
                    note_line = format!(
                        "\nTaken, term {next_term}. Note: {} ranked first ({}).",
                        winner.label, outcome.reason
                    );
                }
            }
        }
    }
    let old = latest.as_ref().map(|r| &r.lead);
    let old_name = old
        .map(|o| identity::load(db, o))
        .transpose()?
        .map(|i| i.label)
        .unwrap_or_else(|| "unassigned".into());
    let info = identity::load(db, &caller.origin)?;
    let reason_text = if force {
        "forced manual take".to_owned()
    } else if latest.is_none() {
        "initial take".to_owned()
    } else {
        "manual take (previous lead gone)".to_owned()
    };
    let message = format!(
        "Lead moved from {old_name} to {} at {}, term {next_term}: {reason_text}.",
        info.label,
        gates::time(&cfg.defaults.timezone)?
    );
    let gap_secs = match &latest {
        Some(old_rec) => {
            let old_view = super::standing::of_record_in(keep, db, &caller.room, old_rec, now)?;
            if old_view.standing == Standing::Gone {
                let acting_until = old_rec
                    .lease_until
                    .map_or(old_view.last_active, |u| u.max(old_view.last_active));
                Some((now - acting_until).max(0.0))
            } else {
                None
            }
        }
        None => None,
    };
    let transfer = Transfer {
        keep,
        projects,
        db,
        caller,
        runs: &runs,
        prior: latest,
    };
    let mode = TakeMode::Manual {
        force,
        taker,
        driver,
        meta: ElectionMeta {
            how: if force { "force" } else { "manual" },
            reason: reason_text,
            runner_up,
            scores_json,
            gap_secs,
        },
    };
    let state = transfer.record(now, labels, quotas, &message, mode)?;
    let output = format!("{}{note_line}", state.handoff);
    let term = state.term;
    drop(guard);
    sync_states(keep, &runs, &state)?;
    if !deliver(&output) {
        return Ok(false);
    }
    finalize_manual_pickup(keep, db, &caller.room, &caller.origin, term, now)?;
    Ok(true)
}

struct ElectionMeta {
    how: &'static str,
    reason: String,
    runner_up: Option<String>,
    scores_json: Option<String>,
    gap_secs: Option<f64>,
}

enum TakeMode {
    Manual {
        force: bool,
        taker: store::Mode,
        driver: Option<Origin>,
        meta: ElectionMeta,
    },
    Automatic {
        recovery_at: f64,
        meta: ElectionMeta,
    },
}

struct Transfer<'a> {
    keep: &'a Path,
    projects: &'a Path,
    db: &'a BridgeStore,
    caller: &'a BoundCaller,
    runs: &'a [Run],
    prior: Option<RoomLead>,
}

impl Transfer<'_> {
    fn record(
        self,
        now: f64,
        labels: BTreeMap<String, String>,
        quotas: report::Quotas,
        message: &str,
        mode: TakeMode,
    ) -> Result<RoomLead> {
        let Self {
            keep,
            projects,
            db,
            caller,
            runs,
            mut prior,
        } = self;
        let report = report::render(
            report::Trigger::TakeLead {
                notice: message,
                weekly: &quotas.summary,
                provider: caller.origin.provider,
            },
            &caller.room,
            keep,
            projects,
        )?;
        let term = next_room_term(keep, db, &caller.room, prior.as_ref())?;
        let mut state = new_record(caller.origin.clone(), now);
        state.room.clone_from(&caller.room);
        state.term = term;
        state.info = Some(identity::load_with_keep(
            keep,
            db,
            Some(projects),
            &caller.origin,
        )?);
        state.labels = labels;
        state.available = quotas.available;
        state.checked_at = now;
        if let Some(previous) = &prior {
            state.launchers.clone_from(&previous.launchers);
            state.previous.clone_from(&previous.previous);
            state.observers.clone_from(&previous.observers);
            state.recovering.clone_from(&previous.recovering);
            if !state.previous.contains(&previous.lead.session) {
                state.previous.push(previous.lead.session.clone());
            }
        }
        state.observers.remove(&caller.origin.session);
        state.recovering.remove(caller.origin.provider.as_str());
        for r in runs
            .iter()
            .filter(|r| r.room == caller.room && in_progress(r))
        {
            state
                .launchers
                .entry(r.id.clone())
                .or_insert_with(|| r.lead.clone());
        }
        state.handoff = report;
        let (lead_mode, meta) = match mode {
            TakeMode::Manual {
                force,
                taker,
                driver,
                meta,
            } => {
                state.pending = true;
                state.force_hold = force;
                state.mode = Some(taker);
                state.driver = driver;
                if let Some(old) = prior
                    .as_ref()
                    .filter(|s| !force && s.lead.session != caller.origin.session)
                {
                    check_idle_in(Some(keep), db, &caller.room, old, store::now_secs())?;
                }
                (taker, meta)
            }
            TakeMode::Automatic { recovery_at, meta } => {
                let previous = prior
                    .as_ref()
                    .context("Automatic handoff requires a room lead")?;
                let mut observer =
                    identity::load_with_keep(keep, db, Some(projects), &previous.lead)?;
                observer.role = "observer".into();
                state
                    .observers
                    .insert(observer.origin.session.clone(), observer);
                state
                    .recovering
                    .insert(previous.lead.provider.as_str().into(), recovery_at);
                state.automatic = true;
                state.pending = true;
                let taker_mode = super::standing::presence_mode(db, &caller.origin.session)?
                    .unwrap_or(store::Mode::Interactive);
                state.mode = Some(taker_mode);
                (taker_mode, meta)
            }
        };
        state.election = Some(ElectionSummary {
            at: now,
            reason: meta.reason.clone(),
            runner_up: meta.runner_up,
        });
        if let Some(prev) = prior
            .as_mut()
            .filter(|p| !p.announced && !p.handoff.is_empty())
        {
            let prev_caller = BoundCaller {
                room: caller.room.clone(),
                origin: prev.lead.clone(),
            };
            let _ = announce(keep, db, &prev_caller, prev, runs);
        }
        save(keep, &caller.room, &state)?;
        if state.pending {
            store::touch_addressed_signal(keep, &caller.origin.session);
        }
        let facts = eligible::facts(keep, db, &caller.origin, None);
        let term_row = super::store_lead::LeadTermRow {
            room: caller.room.clone(),
            term,
            session: caller.origin.session.clone(),
            provider: caller.origin.provider,
            model: facts.model,
            effort: facts.effort,
            mode: lead_mode,
            seat_lane: None,
            how: meta.how.to_owned(),
            reason: meta.reason,
            scores: meta.scores_json,
            at: now,
            gap_secs: meta.gap_secs,
            handoff_tokens: None,
            handoff_cache_read_tokens: None,
            runs_finished: 0,
            accept_secs: Vec::new(),
        };
        if let Err(err) = super::store_lead::log(db, &term_row) {
            tracing::debug!(error = %store::safe_err(&err), "bridge_lead_terms log skipped");
        }
        announce(keep, db, caller, &mut state, runs)?;
        Ok(state)
    }
}

fn sync_states(keep: &Path, runs: &[Run], room: &RoomLead) -> Result<()> {
    for r in runs
        .iter()
        .filter(|r| room.launchers.contains_key(&r.id) && in_progress(r))
    {
        // update re-reads the current routing under the per-run writer lock.
        // Never hold the room lock while waiting for a supervisor's state lock.
        run_state::update(keep, &r.id, |_| Ok(()))?;
    }
    Ok(())
}

pub(crate) fn publish_from_session(
    keep: &Path,
    db: &BridgeStore,
    mut req: PublishRequest,
) -> Result<store::PublishOutcome> {
    // Numbered questions belong to the run's CLI inbox/outbox protocol.
    // Session-authored metadata cannot acknowledge a supervisor's question.
    if let Some(data) = req.data.as_object_mut() {
        data.remove("question");
    }
    if !matches!(
        req.kind,
        ItemKind::Ask
            | ItemKind::Answer
            | ItemKind::WaitingOn
            | ItemKind::Blocker
            | ItemKind::Decision
    ) || !path(keep, &req.room).is_file()
    {
        return db.publish(req, Some(keep));
    }
    let _guard = room_lock(keep, &req.room, false)?;
    if let Some(state) = record(keep, &req.room)?.filter(|s| !s.handoff.is_empty()) {
        if req
            .to
            .as_ref()
            .is_none_or(|sid| sid == &state.lead.session || state.previous.contains(sid))
        {
            if let Some(run) = run_state::list(keep)?.into_iter().rev().find(|r| {
                r.room == req.room
                    && in_progress(r)
                    && state.launchers.contains_key(&r.id)
                    && r.conversation.as_deref() == Some(&req.origin.session)
            }) {
                req.to = Some(state.lead.session.clone());
                req.caused_by.get_or_insert_with(|| {
                    item::item_id(
                        &run.room,
                        &state.launchers[&run.id].session,
                        ItemKind::Task,
                        &run.task_key,
                    )
                });
            }
        }
    }
    db.publish(req, Some(keep))
}

#[cfg(test)]
thread_local! {
    static FAIL_ANNOUNCE_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
struct FailAnnounceGuard;

#[cfg(test)]
impl Drop for FailAnnounceGuard {
    fn drop(&mut self) {
        FAIL_ANNOUNCE_ONCE.with(|f| f.set(false));
    }
}

#[cfg(test)]
fn fail_announce_once_guard() -> FailAnnounceGuard {
    FAIL_ANNOUNCE_ONCE.with(|f| f.set(true));
    FailAnnounceGuard
}

fn announce(
    keep: &Path,
    db: &BridgeStore,
    caller: &BoundCaller,
    state: &mut RoomLead,
    runs: &[Run],
) -> Result<()> {
    if state.announced {
        return Ok(());
    }
    #[cfg(test)]
    if FAIL_ANNOUNCE_ONCE.with(|f| f.replace(false)) {
        bail!("injected announce failure");
    }
    let message = state
        .handoff
        .lines()
        .next()
        .context("missing handoff summary")?;
    let mut notify_sessions: Vec<String> = Vec::new();
    for run in runs
        .iter()
        .filter(|r| in_progress(r) && state.launchers.contains_key(&r.id))
    {
        if let Some(sid) = &run.conversation {
            if sid != &caller.origin.session && !notify_sessions.contains(sid) {
                notify_sessions.push(sid.clone());
            }
        }
    }
    let mut data = serde_json::Map::new();
    if state.automatic {
        data.insert("monitor".into(), serde_json::Value::Bool(true));
    }
    if !notify_sessions.is_empty() {
        data.insert("notify_sessions".into(), serde_json::json!(notify_sessions));
    }
    let notice = PublishRequest {
        room: caller.room.clone(),
        origin: caller.origin.clone(),
        kind: ItemKind::Decision,
        summary: message.into(),
        data: serde_json::Value::Object(data),
        to: None,
        body: None,
        enforce_body_cap: true,
        trust: Trust::Observed,
        event_key: format!("lead-moved:{}", state.since.to_bits()),
        caused_by: None,
        observed_at: state.since,
        ttl_secs: None,
    };
    let now = store::now_secs();
    db.publish_at(notice, Some(keep), None, now)?;
    for sid in &notify_sessions {
        store::touch_addressed_signal(keep, sid);
    }
    for run in runs
        .iter()
        .filter(|r| in_progress(r) && state.launchers.contains_key(&r.id))
    {
        let Some(sid) = &run.conversation else {
            continue;
        };
        super::runs::set_roles(db, &run.id, &caller.origin, run.provider, sid)?;
        let launcher = &state.launchers[&run.id];
        if launcher.session != caller.origin.session {
            super::runs::set_roles(db, &run.id, launcher, run.provider, sid)?;
        }
    }
    state.announced = true;
    save(keep, &caller.room, state)
}

enum InjectOutcome {
    NoPending,
    Delivered,
    Retry,
}

fn inject_inner(
    keep: &Path,
    room: &str,
    origin: &Origin,
    write: impl FnOnce(&str) -> bool,
) -> InjectOutcome {
    let peek = match peek_pending(keep, room, origin) {
        Ok(Some(v)) => v,
        Ok(None) => return InjectOutcome::NoPending,
        Err(e) => {
            eprintln!("bridge: skipping handoff injection: {e}");
            return InjectOutcome::NoPending;
        }
    };
    let _delivery_guard = match recipient_delivery_lock(keep, &origin.session) {
        Ok(Some(guard)) => guard,
        Ok(None) => return InjectOutcome::Retry,
        Err(e) => {
            eprintln!("bridge: locking handoff delivery: {e}");
            return InjectOutcome::Retry;
        }
    };
    let _ = peek;
    let (mut block, since, term) = match peek_pending(keep, room, origin) {
        Ok(Some(v)) => v,
        Ok(None) => return InjectOutcome::NoPending,
        Err(e) => {
            eprintln!("bridge: skipping handoff injection: {e}");
            return InjectOutcome::NoPending;
        }
    };
    let inbox = pending_updates(keep, room, origin, since, &mut block).unwrap_or_else(|e| {
        eprintln!("bridge: reading new handoff items: {e}");
        None
    });
    if !write(&block) {
        eprintln!("bridge: handoff delivery did not flush");
        return InjectOutcome::Retry;
    }
    match ack_pending(keep, room, origin, term) {
        Ok(true) => {}
        Ok(false) => {
            store::touch_addressed_signal(keep, &origin.session);
            return InjectOutcome::Retry;
        }
        Err(e) => {
            eprintln!("bridge: recording delivered handoff: {e}");
            store::touch_addressed_signal(keep, &origin.session);
            return InjectOutcome::Retry;
        }
    }
    let now = store::now_secs();
    if let Some((db, ids)) = inbox {
        if let Err(e) = db.mark_pushed(&origin.session, &ids, now) {
            eprintln!("bridge: recording delivered handoff updates: {e}");
        }
        if !db
            .has_pending_addressed(&origin.session, now)
            .unwrap_or(true)
        {
            store::clear_addressed_signal(keep, &origin.session);
        }
    } else if let Ok(db) = BridgeStore::open_for_hook(&store::default_path(keep)) {
        if !db
            .has_pending_addressed(&origin.session, now)
            .unwrap_or(true)
        {
            store::clear_addressed_signal(keep, &origin.session);
        }
    }
    InjectOutcome::Delivered
}

pub(crate) fn inject(
    keep: &Path,
    room: &str,
    origin: &Origin,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    matches!(
        inject_inner(keep, room, origin, write),
        InjectOutcome::Delivered
    )
}

/// Deliver a pending automatic lead handoff mid-turn (PostToolUse / PreInvocation > 0).
/// Returns `None` when no pending handoff applied, `Some(true)` when flushed and acked, `Some(false)` on retry needed.
pub(crate) fn inject_mid_turn(
    keep: &Path,
    db: &BridgeStore,
    sid: &str,
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> Option<bool> {
    let sess = db.session_by_id(sid).ok().flatten()?;
    let origin = Origin {
        provider: sess.provider,
        session: sess.session,
        worktree: sess.worktree,
    };
    match inject_inner(keep, &sess.room, &origin, write) {
        InjectOutcome::NoPending => None,
        InjectOutcome::Retry => Some(false),
        InjectOutcome::Delivered => {
            mark_briefed_if_present(db, sid, now);
            Some(true)
        }
    }
}

fn pending_updates(
    keep: &Path,
    room: &str,
    origin: &Origin,
    since: f64,
    block: &mut String,
) -> Result<Option<(BridgeStore, Vec<String>)>> {
    let db = BridgeStore::open_for_hook(&store::default_path(keep))?;
    let mut updates = String::new();
    let mut ids = Vec::new();
    for item in db.select_for_push(&origin.session, store::now_secs())? {
        if item.room == room
            && item.to.as_deref() == Some(&origin.session)
            && item.observed_at >= since
        {
            updates.push_str(&format!(
                "\n{}: {}",
                item.kind.as_str(),
                report::clean(&item.summary)
            ));
            ids.push(item.id);
        }
    }
    if ids.is_empty() {
        return Ok(None);
    }
    let tail = format!("\nNew bridge items:{updates}\n[[CSR:BRIDGE]]");
    let prior = block.strip_suffix("\n[[CSR:BRIDGE]]").unwrap_or(block);
    *block = format!(
        "{}{tail}",
        item::truncate_utf8(prior, 8192usize.saturating_sub(tail.len()))
    );
    Ok(Some((db, ids)))
}

fn is_pending_for(s: &RoomLead, origin: &Origin) -> bool {
    s.pending && !s.ended && s.lead.session == origin.session && s.lead.provider == origin.provider
}

fn peek_pending(keep: &Path, room: &str, origin: &Origin) -> Result<Option<(String, f64, u64)>> {
    Ok(record(keep, room)?
        .filter(|s| is_pending_for(s, origin))
        .map(|s| (s.handoff, s.since, s.term)))
}

fn ack_pending(keep: &Path, room: &str, origin: &Origin, term: u64) -> Result<bool> {
    let _guard = room_lock_fast(keep, room)?;
    let Some(mut state) =
        record(keep, room)?.filter(|s| is_pending_for(s, origin) && s.term == term)
    else {
        return Ok(false);
    };
    state.pending = false;
    state.pending_outcome = Some("picked_up".to_owned());
    save(keep, room, &state)?;
    Ok(true)
}

fn mark_briefed_if_present(db: &BridgeStore, sid: &str, now: f64) {
    if super::standing::presence_mode(db, sid)
        .ok()
        .flatten()
        .is_some()
    {
        let _ = db.mark_briefed(sid, now);
    }
}

fn finalize_manual_pickup(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    term: u64,
    now: f64,
) -> Result<()> {
    let _guard = room_lock(keep, room, false)?;
    let Some(mut state) =
        record(keep, room)?.filter(|s| is_pending_for(s, origin) && s.term == term)
    else {
        return Ok(());
    };
    state.pending = false;
    state.pending_outcome = Some("picked_up".to_owned());
    save(keep, room, &state)?;
    mark_briefed_if_present(db, &origin.session, now);
    if !db
        .has_pending_addressed(&origin.session, now)
        .unwrap_or(true)
    {
        store::clear_addressed_signal(keep, &origin.session);
    }
    Ok(())
}

pub(crate) fn ended(keep: &Path, room: &str, sid: &str) -> Result<()> {
    if !scope::is_enabled(keep) {
        return Ok(());
    }
    let _guard = room_lock(keep, room, true)?;
    let all = run_state::list(keep)?;
    let prior = match record(keep, room)? {
        Some(state) => Some(state),
        None => legacy(&all, room)?,
    };
    let Some(mut state) = prior.filter(|s| s.lead.session == sid && !s.ended) else {
        return Ok(());
    };
    let db = BridgeStore::open_for_hook(&store::default_path(keep))?;
    let live: Vec<_> = all
        .iter()
        .filter(|r| r.room == room && in_progress(r))
        .collect();
    state.info = Some(identity::load(&db, &state.lead)?);
    state.room = room.into();
    state.closing_note = format!(
        "{} ended.\n{}",
        state.info.as_ref().unwrap().label,
        report::threads(&db, &state.lead, &live)?
    );
    for duty in state.duties.values() {
        state.closing_note.push('\n');
        state.closing_note.push_str(duty);
    }
    let is_seat = seat::read(keep, room)
        .ok()
        .flatten()
        .is_some_and(|s| s.conversation.as_deref() == Some(sid));
    let mode = state
        .mode
        .or_else(|| super::standing::presence_mode(&db, sid).ok().flatten())
        .unwrap_or(if is_seat {
            store::Mode::Headless
        } else {
            match state.lead.provider {
                Provider::Claude => store::Mode::Interactive,
                Provider::Codex | Provider::Agy => store::Mode::Headless,
            }
        });
    state.ended = true;
    if mode == store::Mode::Headless {
        let policy = policy::Policy::load(keep).unwrap_or_default();
        let class = if state.lead.provider == Provider::Claude {
            lease::claude_cache_class(keep, sid)
        } else {
            lease::CacheClass::Unknown
        };
        let lease_len = lease::length(&policy, state.lead.provider, class);
        let last_active = super::standing::last_active_of(&db, room, &state).unwrap_or(state.since);
        state.mode = Some(store::Mode::Headless);
        state.lease_until = Some(last_active + lease_len.secs);
        state.lease_source = Some(lease_len.source.to_owned());
    } else {
        state.lease_until = None;
        state.lease_source = None;
        if state.pending {
            state.pending = false;
            state.pending_outcome = Some("cancelled_on_end".to_owned());
        }
    }
    save(keep, room, &state)
}

/// Reopen an ended headless lead record inside its lease (same term, same `since`).
pub(crate) fn renew(keep: &Path, room: &str, origin: &Origin, now: f64) -> Result<bool> {
    if !scope::is_enabled(keep) {
        return Ok(false);
    }
    let matches_ended = |s: &RoomLead| {
        s.ended && s.lead.session == origin.session && s.lead.provider == origin.provider
    };
    if !record(keep, room)?.as_ref().is_some_and(matches_ended) {
        return Ok(false);
    }
    let _guard = room_lock(keep, room, true)?;
    let Some(mut state) = record(keep, room)?.filter(matches_ended) else {
        return Ok(false);
    };
    if state.lease_until.is_some_and(|until| now >= until) {
        return Ok(false);
    }
    let db = BridgeStore::open_for_hook(&store::default_path(keep))?;
    let view = super::standing::of_record_in(keep, &db, room, &state, now)?;
    if view.mode != store::Mode::Headless || view.standing == Standing::Gone {
        return Ok(false);
    }
    state.ended = false;
    state.lease_until = None;
    state.lease_source = None;
    state.blocked_since = None;
    save(keep, room, &state)?;
    Ok(true)
}

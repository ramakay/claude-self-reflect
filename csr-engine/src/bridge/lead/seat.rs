//! Headless-lead seat state, pure wake rules, and lead transfer (S12 WP3).

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    path::Path,
};

use anyhow::{Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use super::super::{
    config, gates,
    item::{self, Origin},
    run_state::{self, Run},
    scope::BoundCaller,
    store::{self, BridgeStore, Mode},
};
use super::{
    announce, identity, label, legacy, new_record, observe_model, record, report, room_lock, save,
    sync_states, take_lock,
};
use crate::companion::private;

const MAX_WAKE_BYTES: usize = 4096;
const HOUR_SECS: f64 = 3600.0;

pub(crate) const SEAT_DISABLED_MSG: &str = concat!(
    "the headless lead seat is not available in ",
    env!("CARGO_PKG_VERSION"),
    "; remove the job line"
);

#[cfg(test)]
thread_local! {
    static SEAT_ENABLED_FOR_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Returns whether the headless lead seat is enabled (always `false` in 10.1.5 production builds).
pub(crate) fn seat_enabled() -> bool {
    #[cfg(test)]
    {
        SEAT_ENABLED_FOR_TEST.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

#[cfg(test)]
pub(crate) struct SeatEnabledGuard(bool);

#[cfg(test)]
impl SeatEnabledGuard {
    pub(crate) fn enable() -> Self {
        let prev = SEAT_ENABLED_FOR_TEST.with(|c| c.replace(true));
        Self(prev)
    }
}

#[cfg(test)]
impl Drop for SeatEnabledGuard {
    fn drop(&mut self) {
        SEAT_ENABLED_FOR_TEST.with(|c| c.set(self.0));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingAsk {
    pub item_id: String,
    pub asker: String,
    #[serde(default)]
    pub owner: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingSeatElection {
    pub how: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_up: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_secs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Seat {
    pub run: String,
    pub lane: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    pub term: u64,
    pub last_wake: f64,
    #[serde(default)]
    pub wakes: Vec<f64>,
    pub failures: u8,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    #[serde(default)]
    pub wake_attempt: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_asks: Vec<PendingAsk>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reported_runs: BTreeMap<String, String>,
    #[serde(default)]
    pub denied_notified_attempt: u32,
    #[serde(default)]
    pub needs_election: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_election: Option<PendingSeatElection>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SeatLimits {
    pub settle_secs: f64,
    pub min_gap_secs: f64,
    pub max_wakes_per_hour: usize,
    pub loop_input_tokens: u64,
}

impl Default for SeatLimits {
    fn default() -> Self {
        Self {
            settle_secs: 20.0,
            min_gap_secs: 60.0,
            max_wakes_per_hour: 20,
            loop_input_tokens: 600_000,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct LeadPolicyToml {
    #[serde(default)]
    seat: Option<SeatLimitsPatch>,
}

#[derive(Debug, Default, Deserialize)]
struct SeatLimitsPatch {
    settle_secs: Option<f64>,
    min_gap_secs: Option<f64>,
    max_wakes_per_hour: Option<usize>,
    loop_input_tokens: Option<u64>,
}

/// Read optional `[seat]` tuning from `<keep>/bridge-lead.toml`, falling back to defaults.
pub(crate) fn limits(keep: &Path) -> SeatLimits {
    let mut out = SeatLimits::default();
    let path = keep.join("bridge-lead.toml");
    let Ok(raw) = fs::read_to_string(path) else {
        return out;
    };
    let Ok(parsed) = toml::from_str::<LeadPolicyToml>(&raw) else {
        return out;
    };
    if let Some(patch) = parsed.seat {
        if let Some(v) = patch.settle_secs {
            out.settle_secs = v.max(0.0);
        }
        if let Some(v) = patch.min_gap_secs {
            out.min_gap_secs = v.max(0.0);
        }
        if let Some(v) = patch.max_wakes_per_hour {
            out.max_wakes_per_hour = v;
        }
        if let Some(v) = patch.loop_input_tokens {
            out.loop_input_tokens = v;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WakeReason {
    pub id: String,
    pub kind: String,
    pub sender: String,
    pub summary: String,
    pub observed_at: f64,
    pub owner_ask: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WakeDecision {
    NoReasons,
    Paused,
    Settling { wait_secs: f64 },
    Cooldown { wait_secs: f64 },
    HourlyCap,
    Wake,
}

/// Pure wake-gate decision enforcing settle window, cooldown, and hourly cap.
pub(crate) fn wake_due(
    reasons: &[WakeReason],
    seat: &Seat,
    limits: &SeatLimits,
    now: f64,
) -> WakeDecision {
    if seat.paused {
        return WakeDecision::Paused;
    }
    if reasons.is_empty() {
        return WakeDecision::NoReasons;
    }
    let newest = reasons
        .iter()
        .map(|r| r.observed_at)
        .fold(f64::NEG_INFINITY, f64::max);
    if newest.is_finite() && now < newest + limits.settle_secs {
        return WakeDecision::Settling {
            wait_secs: (newest + limits.settle_secs - now).max(0.0),
        };
    }
    if seat.last_wake > 0.0 && now < seat.last_wake + limits.min_gap_secs {
        return WakeDecision::Cooldown {
            wait_secs: (seat.last_wake + limits.min_gap_secs - now).max(0.0),
        };
    }
    let recent = seat
        .wakes
        .iter()
        .filter(|&&ts| ts <= now && now - ts < HOUR_SECS)
        .count();
    if recent >= limits.max_wakes_per_hour {
        return WakeDecision::HourlyCap;
    }
    WakeDecision::Wake
}

/// Format a wake prompt capped at 4 KiB while always preserving the closing footer and term.
pub(crate) fn wake_message(reasons: &[WakeReason], term: u64) -> String {
    let footer = format!(
        "Read bodies with `bridge pull`. Answer an owner ask with `bridge publish --kind answer --caused-by <id> --to <session>`. End your turn when nothing is left. The bridge wakes you on the next note. Term {term}."
    );
    let header = "Bridge wake items:\n";
    let trailer = format!("\n{footer}");
    let budget = MAX_WAKE_BYTES.saturating_sub(header.len() + trailer.len());

    let mut body = String::new();
    for reason in reasons {
        let single_line = reason
            .summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let owner_suffix = if reason.owner_ask.is_some() {
            " [owner ask]"
        } else {
            ""
        };
        let entry = format!(
            "- {} {} ({}){owner_suffix}: {single_line}\n",
            reason.kind, reason.sender, reason.id
        );
        if body.len() + entry.len() <= budget {
            body.push_str(&entry);
            continue;
        }
        if body.is_empty() && budget > 0 {
            let truncated = item::truncate_utf8(&entry, budget.saturating_sub(1));
            body.push_str(truncated);
            if !body.ends_with('\n') {
                body.push('\n');
            }
        }
        break;
    }
    format!("{header}{body}{footer}")
}

fn dir(keep: &Path) -> std::path::PathBuf {
    keep.join("bridge-seats")
}

fn key(room: &str) -> String {
    blake3::hash(room.as_bytes()).to_hex().to_string()
}

pub(crate) fn path(keep: &Path, room: &str) -> std::path::PathBuf {
    dir(keep).join(format!("{}.json", key(room)))
}

fn lock_path(keep: &Path, room: &str) -> std::path::PathBuf {
    dir(keep).join(format!("{}.lock", key(room)))
}

/// Acquire the per-room seat lock file exclusively.
pub(crate) fn seat_lock(keep: &Path, room: &str) -> Result<File> {
    let folder = dir(keep);
    private::ensure_dir(&folder, keep)?;
    let lock = run_state::lock(&lock_path(keep, room))?;
    lock.lock_exclusive()?;
    Ok(lock)
}

pub(crate) fn read(keep: &Path, room: &str) -> Result<Option<Seat>> {
    let p = path(keep, room);
    let bytes = match fs::read(&p) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("reading {}", p.display())),
    };
    let seat =
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", p.display()))?;
    Ok(Some(seat))
}

pub(crate) fn write(keep: &Path, room: &str, seat: &Seat) -> Result<()> {
    let folder = dir(keep);
    private::ensure_dir(&folder, keep)?;
    let text = serde_json::to_string_pretty(seat)?;
    private::write_atomic(&path(keep, room), &text, &folder)?;
    Ok(())
}

/// Compute the next lead term number from existing seat, lead record, and term table.
pub(crate) fn next_term(keep: &Path, room: &str) -> u64 {
    super::next_room_term_from_keep(keep, room)
}

/// Transfer room leadership to a newly started or recovered seat conversation.
pub(crate) fn take(keep: &Path, run: &Run, sid: &str, reason: &str) -> Result<u64> {
    let projects = super::super::claude_agents::projects_dir();
    take_with_projects(keep, projects.as_deref(), run, sid, reason)
}

pub(crate) fn take_with_projects(
    keep: &Path,
    projects: Option<&Path>,
    run: &Run,
    sid: &str,
    reason: &str,
) -> Result<u64> {
    anyhow::ensure!(seat_enabled(), "{SEAT_DISABLED_MSG}");
    let _take_guard = take_lock(keep, &run.room, true)?;
    let _room_guard = room_lock(keep, &run.room, false)?;
    let _seat_guard = seat_lock(keep, &run.room)?;

    let db = BridgeStore::open(&store::default_path(keep))?;
    super::super::independent::require_eligible(&db, sid)?;
    let now = store::now_secs();
    let origin = Origin {
        provider: run.provider,
        session: sid.to_string(),
        worktree: run.worktree.to_string_lossy().into_owned(),
    };
    let proc_id = (run.pid > 0).then_some((run.pid, run.start));
    store::explicit_join(&db, &run.room, &origin, proc_id, now)?;
    db.note_presence(sid, Mode::Headless, false, now)?;
    let _ = observe_model(&db, &origin, Some(&run.model));

    let runs = run_state::list(keep)?;
    let prior = match record(keep, &run.room)? {
        Some(s) => Some(s),
        None => legacy(&runs, &run.room)?,
    };
    let mut existing = read(keep, &run.room)?;
    let pending_election = existing
        .as_mut()
        .filter(|s| s.run == run.id)
        .and_then(|s| s.pending_election.take());
    let term = super::next_room_term(keep, &db, &run.room, prior.as_ref())?.max(run.lead_term);

    let (how, effective_reason, runner_up, scores_json, gap_secs) = match pending_election {
        Some(meta) => (
            meta.how,
            meta.reason,
            meta.runner_up,
            meta.scores_json,
            meta.gap_secs,
        ),
        None => {
            let gap = match &prior {
                Some(old_rec) => {
                    let old_view =
                        super::super::standing::of_record_in(keep, &db, &run.room, old_rec, now)?;
                    if old_view.standing == super::super::standing::Standing::Gone {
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
            ("seat".to_owned(), reason.to_owned(), None, None, gap)
        }
    };

    let mut labels = BTreeMap::new();
    for live in runs
        .iter()
        .filter(|r| !r.seat && r.room == run.room && super::in_progress(r))
    {
        labels.insert(
            live.provider.as_str().into(),
            label(live.provider, Some(&live.model)),
        );
    }
    let old_tag = prior
        .as_ref()
        .map(|p| super::session_tag(keep, p.lead.provider, &p.lead.session, None))
        .unwrap_or_else(|| "unassigned".into());
    if let Some(old) = prior.as_ref().map(|p| &p.lead) {
        if let Ok(info) = identity::load_with_keep(keep, &db, projects, old) {
            labels.insert(old.provider.as_str().into(), info.label);
        }
    }
    let seat_info = identity::load_with_keep(keep, &db, projects, &origin)?;
    labels.insert(origin.provider.as_str().into(), seat_info.label.clone());

    let root = config::repo_root(&run.worktree).unwrap_or_else(|_| run.worktree.clone());
    let cfg = config::load(keep, &root)?.config;
    let tz = &cfg.defaults.timezone;
    let at = gates::short_clock_at(tz, now);
    let new_tag = super::session_tag(keep, origin.provider, sid, None);
    let notice =
        format!("Lead moved from {old_tag} to {new_tag} at {at}, term {term}: {effective_reason}.");
    let winner_notice = format!(
        "You are now the lead of this room (term {term}, since {at}): {effective_reason}\n{notice}"
    );
    let quotas =
        report::quotas(&cfg, keep, Some(origin.provider), &labels, true).unwrap_or_else(|_| {
            report::Quotas {
                summary: "Quota: unknown".into(),
                available: BTreeMap::new(),
                left: BTreeMap::new(),
                headroom: BTreeMap::new(),
                resets: BTreeMap::new(),
            }
        });
    let handoff = projects
        .and_then(|p| {
            report::render(
                report::Trigger::TakeLead {
                    notice: &winner_notice,
                    weekly: &quotas.summary,
                    provider: origin.provider,
                },
                &run.room,
                keep,
                p,
            )
            .ok()
        })
        .unwrap_or_else(|| {
            format!(
                "{winner_notice}\n{}\nBrief: {}\n",
                quotas.summary,
                run.directory.join("brief.md").display()
            )
        });

    let mut state = new_record(origin.clone(), now);
    state.room.clone_from(&run.room);
    state.term = term;
    state.info = Some(seat_info);
    state.labels = labels;
    state.available = quotas.available;
    state.checked_at = now;
    state.election = Some(super::ElectionSummary {
        at: now,
        reason: effective_reason.clone(),
        runner_up,
    });
    let seat_ids: HashSet<String> = runs
        .iter()
        .filter(|r| r.seat)
        .map(|r| r.id.clone())
        .collect();
    if let Some(previous) = &prior {
        for (id, launcher) in &previous.launchers {
            if id != &run.id && !seat_ids.contains(id) {
                state.launchers.insert(id.clone(), launcher.clone());
            }
        }
        state.previous.clone_from(&previous.previous);
        if !state.previous.contains(&previous.lead.session) {
            state.previous.push(previous.lead.session.clone());
        }
        state.observers.clone_from(&previous.observers);
        state.recovering.clone_from(&previous.recovering);
        state.demoted_notices.clone_from(&previous.demoted_notices);
    }
    state.observers.remove(sid);
    state.recovering.remove(origin.provider.as_str());
    state
        .demoted_notices
        .retain(|n| !(n.provider == origin.provider && n.session == sid));
    let non_seat_runs: Vec<_> = runs.into_iter().filter(|r| !r.seat).collect();
    for r in non_seat_runs
        .iter()
        .filter(|r| r.room == run.room && super::in_progress(r))
    {
        state
            .launchers
            .entry(r.id.clone())
            .or_insert_with(|| r.lead.clone());
    }
    state.pending = true;
    state.handoff = handoff;
    let from_name = prior
        .as_ref()
        .map(|p| super::published_pane_name(keep, p.lead.provider, &p.lead.session))
        .unwrap_or_else(|| "unassigned".into());
    let from_session = prior
        .as_ref()
        .map(|p| p.lead.session.as_str())
        .unwrap_or("");
    let to_name = super::published_pane_name(keep, origin.provider, sid);
    if let Some(previous) = &prior {
        if previous.lead != origin && !db.is_independent(&previous.lead.session)? {
            state.demoted_notices.retain(|n| {
                !(n.provider == previous.lead.provider && n.session == previous.lead.session)
            });
            state.demoted_notices.push(super::DemotedNotice {
                provider: previous.lead.provider,
                session: previous.lead.session.clone(),
                term,
            });
        }
    }
    state.announcement = item::truncate_utf8(&notice, super::super::MAX_SUMMARY_BYTES).to_owned();
    state.announcement_data = Some(super::lead_move_data(
        &from_name,
        from_session,
        &to_name,
        sid,
        term,
    ));
    state.mode = Some(Mode::Headless);
    state.driver = None;
    save(keep, &run.room, &state)?;

    let facts = super::eligible::facts(keep, &db, &origin, Some(&run.model));
    let term_row = super::super::store_lead::LeadTermRow {
        room: run.room.clone(),
        term,
        session: sid.to_string(),
        provider: run.provider,
        model: facts.model,
        effort: facts.effort,
        mode: Mode::Headless,
        seat_lane: Some(run.lane.clone()),
        how,
        reason: effective_reason,
        scores: scores_json,
        at: now,
        gap_secs,
        handoff_tokens: None,
        handoff_cache_read_tokens: None,
        runs_finished: 0,
        accept_secs: Vec::new(),
    };
    if let Err(err) = super::super::store_lead::log(&db, &term_row) {
        tracing::debug!(error = %store::safe_err(&err), "bridge_lead_terms seat log skipped");
    }

    let caller = BoundCaller {
        room: run.room.clone(),
        origin,
    };
    let _ = announce(keep, &db, &caller, &mut state, &non_seat_runs);
    let _ = sync_states(keep, &non_seat_runs, &state);

    let seat = match existing {
        Some(mut s) => {
            s.run = run.id.clone();
            s.lane = run.lane.clone();
            s.conversation = Some(sid.to_string());
            s.term = term;
            s.failures = 0;
            s.paused = false;
            s.pause_reason = None;
            s.needs_election = false;
            s.pending_election = None;
            s
        }
        None => Seat {
            run: run.id.clone(),
            lane: run.lane.clone(),
            conversation: Some(sid.to_string()),
            term,
            last_wake: now,
            wakes: Vec::new(),
            failures: 0,
            paused: false,
            pause_reason: None,
            wake_attempt: run.attempt,
            pending_asks: Vec::new(),
            reported_runs: BTreeMap::new(),
            denied_notified_attempt: 0,
            needs_election: false,
            pending_election: None,
        },
    };
    write(keep, &run.room, &seat)?;
    Ok(term)
}

/// Re-enroll a resumed seat PID and reopen its lead record for a wake turn.
pub(crate) fn reopen_for_wake(keep: &Path, run: &Run, sid: &str) -> Result<()> {
    anyhow::ensure!(seat_enabled(), "{SEAT_DISABLED_MSG}");
    let _room_guard = room_lock(keep, &run.room, false)?;
    let db = BridgeStore::open(&store::default_path(keep))?;
    let now = store::now_secs();
    let origin = Origin {
        provider: run.provider,
        session: sid.to_string(),
        worktree: run.worktree.to_string_lossy().into_owned(),
    };
    let proc_id = (run.pid > 0).then_some((run.pid, run.start));
    store::explicit_join(&db, &run.room, &origin, proc_id, now)?;
    db.note_presence(sid, Mode::Headless, false, now)?;
    if let Some(mut state) = record(keep, &run.room)? {
        if state.lead.session == sid && state.ended {
            state.ended = false;
            state.blocked_since = None;
            save(keep, &run.room, &state)?;
        }
    }
    Ok(())
}

/// Return true when `sid` is the currently active (non-ended) room lead.
pub(crate) fn is_current_lead(keep: &Path, room: &str, sid: &str) -> Result<bool> {
    Ok(record(keep, room)?.is_some_and(|rec| rec.lead.session == sid && !rec.ended))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeatMatch {
    Yes,
    No,
    Unknown,
}

#[cfg(test)]
std::thread_local! {
    static SEAT_MATCH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REGISTRY_STATE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_seat_match_counters() {
    SEAT_MATCH_CALLS.with(|c| c.set(0));
    REGISTRY_STATE_READS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn seat_match_calls() -> usize {
    SEAT_MATCH_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn registry_state_reads() -> usize {
    REGISTRY_STATE_READS.with(std::cell::Cell::get)
}

/// Check whether `sid` is a persisted seat conversation (via room seat state or `run_state`),
/// preserving `SeatMatch::Unknown` when any seat or run-registry read/parse fails.
pub(crate) fn seat_conversation_match(keep: &Path, room: &str, sid: &str) -> SeatMatch {
    #[cfg(test)]
    SEAT_MATCH_CALLS.with(|c| c.set(c.get() + 1));
    let mut unknown = false;
    // A seat run can only exist where seat code wrote a *.json file under bridge-seats/.
    // Skip the global run-registry walk whenever no seat file exists for any room.
    let folder = dir(keep);
    let mut has_seat_file = false;
    match fs::read_dir(&folder) {
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    unknown = true;
                    continue;
                };
                if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                    has_seat_file = true;
                    break;
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return SeatMatch::No,
        Err(_) => return SeatMatch::Unknown,
    }
    if !has_seat_file {
        return if unknown {
            SeatMatch::Unknown
        } else {
            SeatMatch::No
        };
    }
    match read(keep, room) {
        Ok(Some(s)) if s.conversation.as_deref() == Some(sid) => return SeatMatch::Yes,
        Ok(_) => {}
        Err(_) => unknown = true,
    }
    let base = super::super::run_state::registry(keep);
    match fs::read_dir(&base) {
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    unknown = true;
                    continue;
                };
                let Ok(ft) = entry.file_type() else {
                    unknown = true;
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let state_path = entry.path().join("state.json");
                match state_path.try_exists() {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => {
                        unknown = true;
                        continue;
                    }
                }
                let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                    unknown = true;
                    continue;
                };
                #[cfg(test)]
                REGISTRY_STATE_READS.with(|c| c.set(c.get() + 1));
                match super::super::run_state::read(keep, &id) {
                    Ok(run) if run.seat && run.conversation.as_deref() == Some(sid) => {
                        return SeatMatch::Yes;
                    }
                    Ok(_) => {}
                    Err(_) => unknown = true,
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => unknown = true,
    }
    if unknown {
        SeatMatch::Unknown
    } else {
        SeatMatch::No
    }
}

/// Same tri-state check as `seat_conversation_match`, reusing a run list already loaded.
pub(crate) fn seat_conversation_match_in_runs(
    keep: &Path,
    room: &str,
    sid: &str,
    runs: &[Run],
) -> SeatMatch {
    if runs
        .iter()
        .any(|r| r.seat && r.conversation.as_deref() == Some(sid))
    {
        return SeatMatch::Yes;
    }
    match read(keep, room) {
        Ok(Some(s)) if s.conversation.as_deref() == Some(sid) => SeatMatch::Yes,
        Ok(_) => SeatMatch::No,
        Err(_) => SeatMatch::Unknown,
    }
}

/// Resolve `"lead"` target to the room's current lead session ID.
pub(crate) fn resolve_lead_target(keep: &Path, room: &str) -> Result<String> {
    let rec = record(keep, room)?.context("no lead recorded for this room")?;
    anyhow::ensure!(
        !super::super::independent::at_path(keep, &rec.lead.session)?,
        "The room lead is now independent."
    );
    Ok(rec.lead.session)
}

/// Clear manual/cap/failure pause state on a room's seat (`bridge lead wake`).
pub(crate) fn unpause(keep: &Path, room: &str) -> Result<Option<Seat>> {
    let _seat_guard = seat_lock(keep, room)?;
    let Some(mut seat) = read(keep, room)? else {
        return Ok(None);
    };
    seat.paused = false;
    seat.pause_reason = None;
    seat.failures = 0;
    seat.needs_election = false;
    seat.wakes.clear();
    write(keep, room, &seat)?;
    Ok(Some(seat))
}

/// Clear a denied/failure pause when `bridge grant` runs against the seat's run id.
pub(crate) fn clear_pause_for_run(keep: &Path, room: &str, run_id: &str) -> Result<()> {
    let _seat_guard = seat_lock(keep, room)?;
    let Some(mut seat) = read(keep, room)? else {
        return Ok(());
    };
    if seat.run == run_id {
        seat.paused = false;
        seat.pause_reason = None;
        seat.failures = 0;
        seat.needs_election = false;
        write(keep, room, &seat)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "seat_tests.rs"]
mod tests;

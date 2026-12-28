//! Machine-wide reader receipts. Keys are opaque and the payload is routing metadata only.
use super::routing::{Family, Lane, Quota};
use crate::{
    bridge::HeldFlock,
    companion::{paths::Paths, private},
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

const FILE: &str = "neon/routing.json";
const MAX_EVENTS: usize = 512;
const MAX_SESSIONS: usize = 2048;
const GAP: f64 = 180.;
const RETRY_PROVIDER_AFTER: f64 = 300.;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct History {
    pub(super) sessions: BTreeMap<String, Session>,
    events: Vec<Transition>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Session {
    pub(super) room: String,
    pub(super) session: String,
    pub(super) lane: Option<Lane>,
    pub(super) lead: Option<Family>,
    pub(super) checked: f64,
    pub(super) reason: String,
    pub(super) last_start: Option<f64>,
    #[serde(default)]
    pub(super) failed: BTreeMap<Lane, f64>,
}

#[derive(Serialize, Deserialize)]
struct Transition {
    at: f64,
    room: String,
    session: String,
    from: Option<Lane>,
    to: Option<Lane>,
    from_family: Option<Family>,
    to_family: Option<Family>,
    lead_family: Option<Family>,
    reason: String,
    quota: Vec<Quota>,
}

pub(super) fn opaque(kind: &str, id: &str) -> String {
    let digest = blake3::derive_key(kind, id.as_bytes());
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn load(paths: &Paths) -> io::Result<History> {
    match std::fs::read(paths.keep.join(FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(History::default()),
        Err(e) => Err(e),
    }
}

pub(super) fn status(paths: &Paths) -> serde_json::Value {
    load(paths).map_or_else(
        |_| serde_json::json!({"error": "reader history unavailable"}),
        |history| serde_json::json!({"sessions": history.sessions, "transitions": history.events}),
    )
}

pub(super) fn lock(paths: &Paths, session: &str) -> io::Result<HeldFlock> {
    let file = private::open_private(
        &paths.keep.join("neon/route-locks").join(session),
        true,
        &paths.keep,
    )?;
    file.try_lock_exclusive()?;
    Ok(HeldFlock::new(file))
}

/// Updating the current route and appending its receipt are a single atomic write. The caller
/// holds a separate per-session lock through model execution.
pub(super) fn record(
    paths: &Paths,
    key: String,
    mut selection: Session,
    quota: Vec<Quota>,
    started: bool,
) -> io::Result<bool> {
    let lock = private::open_private(&paths.keep.join("neon/routing.lock"), true, &paths.keep)?;
    lock.lock_exclusive()?;
    let mut history = load(paths)?;
    let previous = history.sessions.get(&key);
    selection.failed = previous.map_or_else(BTreeMap::new, |old| old.failed.clone());
    selection
        .failed
        .retain(|_, until| *until > selection.checked);
    selection.last_start = history
        .sessions
        .values()
        .filter(|row| row.session == selection.session)
        .filter_map(|row| row.last_start)
        .max_by(f64::total_cmp);
    if previous.is_some_and(|old| old.checked > selection.checked)
        || started && cooling(selection.last_start, selection.checked)
    {
        return Ok(false);
    }
    if started {
        selection.last_start = Some(selection.checked);
    }
    let from = previous.map_or(Some(Lane::Neon), |old| old.lane);
    if from != selection.lane {
        history.events.push(Transition {
            at: selection.checked,
            room: selection.room.clone(),
            session: selection.session.clone(),
            from,
            to: selection.lane,
            from_family: from.map(Lane::family),
            to_family: selection.lane.map(Lane::family),
            lead_family: selection.lead,
            reason: selection.reason.clone(),
            quota,
        });
        if history.events.len() > MAX_EVENTS {
            history.events.remove(0);
        }
    }
    history.sessions.insert(key, selection);
    if history.sessions.len() > MAX_SESSIONS {
        if let Some((key, _)) = history
            .sessions
            .iter()
            .min_by(|(_, a), (_, b)| a.checked.total_cmp(&b.checked))
        {
            let key = key.clone();
            history.sessions.remove(&key);
        }
    }
    save(paths, &history)?;
    Ok(true)
}

pub(super) fn failed(paths: &Paths, key: &str, lane: Lane, now: f64) -> io::Result<()> {
    let lock = private::open_private(&paths.keep.join("neon/routing.lock"), true, &paths.keep)?;
    lock.lock_exclusive()?;
    let mut history = load(paths)?;
    if let Some(row) = history
        .sessions
        .get_mut(key)
        .filter(|row| row.lane == Some(lane))
    {
        row.failed.insert(lane, now + RETRY_PROVIDER_AFTER);
        save(paths, &history)?;
    }
    Ok(())
}

fn save(paths: &Paths, history: &History) -> io::Result<()> {
    private::write_atomic(
        &paths.keep.join(FILE),
        &serde_json::to_string(history)?,
        &paths.keep,
    )
}

pub(super) fn cooling(last: Option<f64>, now: f64) -> bool {
    last.is_some_and(|at| now - at < GAP)
}

pub(super) fn session_cooling(paths: &Paths, sid: &str, now: f64) -> io::Result<bool> {
    let session = opaque("csr dreamer session", sid);
    Ok(load(paths)?
        .sessions
        .values()
        .any(|row| row.session == session && cooling(row.last_start, now)))
}

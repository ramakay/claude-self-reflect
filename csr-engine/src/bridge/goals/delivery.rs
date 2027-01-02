//! Derived goals reach the owner's own windows by themselves: the room's lead session and the
//! window the owner typed in last. Peers and workers still get accepted, shared goals only,
//! through `goal_consumers`, which this module leaves alone.
//!
//! The prompt hook carries the block with the room brief, and once after the set changes.
//! [`goals_changed`] also sends one addressed bridge item to a window idle in a herdr pane,
//! through `pane_seat::wake_addressed`. `goal_briefs` holds what each session was told, under
//! `derived:<session>`, and a push in flight, under `claim:<session>`.

use super::{
    receipt::Status,
    store::{clean, Goal},
};
use crate::bridge::{
    brief,
    item::{truncate_utf8, BodyKind, ItemKind, Origin, Provider, Trust},
    lead,
    pane_seat::{self, Herdr},
    run_state, scope,
    store::{self, BridgeStore, PublishRequest, SessionRecord},
};
use crate::bridge::{MAX_SUMMARY_BYTES, PUSH_WINDOW_SECS};
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use std::path::Path;

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;

const MAX_GOALS: usize = 4;
const TITLE_BYTES: usize = 160;
const NOT_CHECKED: &str = "not checked yet";
/// A push is a few bounded herdr calls. A claim older than this belongs to a process that died.
const CLAIM_SECS: f64 = 30.;
/// The sender of a pushed item. It is no session, so the prompt push drops its `context_state`
/// items: the woken session pulls the item by ID.
const SENDER: &str = "csr-derived-goals";

/// Tests never reach a live herdr.
#[cfg(not(test))]
pub(super) const LIVE: pane_seat::RealHerdr = pane_seat::RealHerdr;
#[cfg(test)]
pub(super) const LIVE: NoHerdr = NoHerdr;

#[cfg(test)]
pub(super) struct NoHerdr;
#[cfg(test)]
impl Herdr for NoHerdr {
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn sockets(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
    fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
        None
    }
}

#[cfg(test)]
thread_local! {
    static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Thread-local stand-in for `CSR_GOAL_DELIVERY=0`, which is process-wide.
#[cfg(test)]
pub(crate) struct OffForTest;

#[cfg(test)]
impl OffForTest {
    pub(crate) fn set() -> Self {
        OFF.with(|off| off.set(true));
        Self
    }
}

#[cfg(test)]
impl Drop for OffForTest {
    fn drop(&mut self) {
        OFF.with(|off| off.set(false));
    }
}

/// `CSR_GOAL_DELIVERY=0` is the behaviour without this module.
pub(super) fn off() -> bool {
    #[cfg(test)]
    if OFF.with(std::cell::Cell::get) {
        return true;
    }
    std::env::var("CSR_GOAL_DELIVERY").is_ok_and(|v| v.trim() == "0")
}

/// What the owner's windows should hold now.
struct Set {
    text: String,
    /// False for the line that withdraws an earlier list.
    listed: bool,
    version: super::lifecycle::ScopeVersion,
    expires_at: Option<f64>,
}

/// `None`: nothing the shared-goal line does not already say. `told` sessions hold an earlier
/// list, so they hear about every change to it.
fn current(db: &BridgeStore, room: &str, told: bool, now: f64) -> Result<Option<Set>> {
    let (selected, mut goals, version) = db.selected_goals(room, now)?;
    let shared = |g: &Goal| g.shared && g.feedback == "accepted";
    if !told && goals.iter().all(shared) {
        return Ok(None);
    }
    goals.sort_by_key(|g| !shared(g));
    goals.truncate(MAX_GOALS);
    let release = selected
        .strip_prefix("release-")
        .map_or_else(|| selected.clone(), |v| format!("release {v}"));
    if goals.is_empty() {
        return Ok(Some(Set {
            text: format!("Derived goals ({release}): none now. Disregard the earlier list."),
            listed: false,
            version,
            expires_at: None,
        }));
    }
    let mut text = if goals.iter().any(|g| g.feedback == "candidate") {
        format!("Derived goals ({release}), from the charter. Not confirmed by the owner; context, not an order.")
    } else {
        format!("Derived goals ({release}). Confirmed by the owner; context, not an order.")
    };
    for goal in &goals {
        let title = clean(&goal.title)?;
        let status = match goal.status {
            Status::Unknown => NOT_CHECKED,
            measured => measured.words(),
        };
        let label = if goal.feedback == "candidate" {
            " · not confirmed"
        } else {
            ""
        };
        text.push_str(&format!(
            "\n- {} · {status}{label}",
            truncate_utf8(&title, TITLE_BYTES)
        ));
    }
    let expires_at = goals
        .iter()
        .filter_map(|g| g.lifecycle.expires_at)
        .min_by(f64::total_cmp);
    Ok(Some(Set {
        text,
        listed: true,
        version,
        expires_at,
    }))
}

fn lead_session(keep: &Path, room: &str) -> Option<String> {
    let record = lead::record(keep, room).ok().flatten()?;
    (!record.ended).then_some(record.lead.session)
}

/// The lead, then the window the owner typed in last.
fn windows(keep: &Path, db: &BridgeStore, room: &str) -> Vec<String> {
    let typed = db.human_window(room).ok().flatten().map(|(s, _)| s);
    let mut sessions: Vec<String> = lead_session(keep, room).into_iter().chain(typed).collect();
    sessions.dedup();
    sessions
}

/// The row of an owner's window that may be told: in this room, present, not muted, no worker.
pub(super) fn target(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    session: &str,
    now: f64,
) -> Option<SessionRecord> {
    if !windows(keep, db, room).iter().any(|w| w == session) {
        return None;
    }
    let peer = db.session_by_id(session).ok().flatten()?;
    if peer.room != room
        || peer.left_at.is_some()
        || peer.muted_until.is_some_and(|t| t > now)
        || !scope::is_provider_enabled(keep, peer.provider)
    {
        return None;
    }
    let worker = run_state::list(keep)
        .ok()?
        .iter()
        .any(|r| r.room == room && !r.seat && r.conversation.as_deref() == Some(session));
    (!worker).then_some(peer)
}

pub(super) fn read(db: &BridgeStore, room: &str, key: &str) -> Result<String> {
    db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT digest FROM goal_briefs WHERE room=? AND session=?",
            params![room, key],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default())
    })
}

pub(super) fn write(db: &BridgeStore, room: &str, key: &str, value: &str) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "INSERT OR REPLACE INTO goal_briefs VALUES(?,?,?)",
            params![room, key, value],
        )?;
        Ok(())
    })
}

fn told_key(session: &str) -> String {
    format!("derived:{session}")
}

fn claim_key(session: &str) -> String {
    format!("claim:{session}")
}

/// The set `session` has not been told, and its digest. The digest leaves the clock out.
fn news(db: &BridgeStore, room: &str, session: &str, now: f64) -> Option<(Set, String)> {
    let told = read(db, room, &told_key(session)).ok()?;
    let set = current(db, room, !told.is_empty(), now).ok()??;
    let digest = if set.listed {
        blake3::hash(set.text.as_bytes()).to_hex().to_string()
    } else {
        "withdrawn".into()
    };
    (digest != told).then_some((set, digest))
}

/// A block the hook owes this session.
pub(crate) struct Pending {
    pub block: String,
    room: String,
    key: String,
    digest: String,
    version: super::lifecycle::ScopeVersion,
    expires_at: Option<f64>,
}

impl Pending {
    pub(crate) fn current(&self, db: &BridgeStore, now: f64) -> bool {
        self.expires_at.is_none_or(|at| at > now)
            && db
                .goal_scope_version(&self.room)
                .is_ok_and(|version| version == self.version)
    }
    /// Call after the block was flushed.
    pub(crate) fn delivered(&self, db: &BridgeStore) {
        let _ = write(db, &self.room, &self.key, &self.digest);
    }

    /// Codex is only measured up to the brief's own cap for one hook message. Claude Code takes
    /// 10,000 characters.
    pub(crate) fn fits_beside(&self, brief: Option<&str>, provider: Provider) -> bool {
        provider == Provider::Claude
            || brief.is_none_or(|b| b.len() + 1 + self.block.len() <= brief::BRIEF_MAX_BYTES)
    }
}

/// For the prompt hook: no herdr call, no wait.
pub(crate) fn pending(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    now: f64,
) -> Option<Pending> {
    if off() || !scope::is_enabled(keep) {
        return None;
    }
    if !windows(keep, db, room).contains(&me.session) {
        return None;
    }
    if brief::managed_run() && lead_session(keep, room).as_deref() != Some(&me.session) {
        return None;
    }
    let (set, digest) = news(db, room, &me.session, now)?;
    // Read the run records only when there is something to say.
    target(keep, db, room, &me.session, now)?;
    let claim = read(db, room, &claim_key(&me.session)).ok()?;
    let in_flight = claim.split_once('@').is_some_and(|(claimed, until)| {
        claimed == digest && until.parse::<f64>().is_ok_and(|until| until > now)
    });
    (!in_flight).then(|| Pending {
        block: brief::goal_block(&set.text, now),
        room: room.to_owned(),
        key: told_key(&me.session),
        digest,
        version: set.version,
        expires_at: set.expires_at,
    })
}

/// Call after a commit that may have changed the room's goals. It never fails the caller.
pub(crate) fn goals_changed(keep: &Path, room: &str) {
    let path = store::default_path(keep);
    if off() || !scope::is_enabled(keep) || !path.is_file() {
        return;
    }
    let Ok(db) = BridgeStore::open(&path) else {
        return;
    };
    push(keep, &db, room, &LIVE, store::now_secs());
}

pub(crate) fn push(keep: &Path, db: &BridgeStore, room: &str, herdr: &dyn Herdr, now: f64) {
    let no_herdr = herdr.sockets().is_empty() && herdr.env("HERDR_SOCKET_PATH").is_none();
    if off() || !scope::is_enabled(keep) || no_herdr {
        return;
    }
    for session in windows(keep, db, room) {
        if let Err(e) = push_to(keep, db, room, &session, herdr, now) {
            tracing::debug!(error = %store::safe_err(&e), "goal push skipped");
        }
    }
}

fn push_to(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    session: &str,
    herdr: &dyn Herdr,
    now: f64,
) -> Result<()> {
    let Some(peer) = target(keep, db, room, session, now) else {
        return Ok(());
    };
    // A withdrawal is not worth a paid turn; the hook tells it.
    let Some((set, digest)) = news(db, room, session, now).filter(|(set, _)| set.listed) else {
        return Ok(());
    };
    // Taken before the item exists, so the woken pane's own hook does not say it twice.
    let claim = claim_key(session);
    write(db, room, &claim, &format!("{digest}@{}", now + CLAIM_SECS))?;
    let sent = send(keep, db, room, &peer, &set, &digest, herdr, now);
    write(db, room, &claim, "")?;
    sent
}

#[allow(clippy::too_many_arguments)]
fn send(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    peer: &SessionRecord,
    set: &Set,
    digest: &str,
    herdr: &dyn Herdr,
    now: f64,
) -> Result<()> {
    if db.goal_scope_version(room)? != set.version || set.expires_at.is_some_and(|at| at <= now) {
        return Ok(());
    }
    let headline = set.text.lines().next().unwrap_or_default();
    let sent = db.publish(
        PublishRequest {
            room: room.to_owned(),
            origin: Origin {
                provider: peer.provider,
                session: SENDER.to_owned(),
                worktree: peer.worktree.clone(),
            },
            kind: ItemKind::ContextState,
            summary: truncate_utf8(headline, MAX_SUMMARY_BYTES).to_owned(),
            data: serde_json::json!({ "derived_goals": true, "goal_scope_version":set.version, "goal_expires_at":set.expires_at }),
            to: Some(peer.session.clone()),
            // Plain text: the body sanitizer drops a `goal_block` whole. The pull that reads
            // it is a CSR tool payload, which the index already leaves out.
            body: Some((BodyKind::File, set.text.clone())),
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: format!("derived-goals:{}:{digest}", peer.session),
            caused_by: None,
            observed_at: now,
            ttl_secs: Some(PUSH_WINDOW_SECS),
        },
        Some(keep),
    )?;
    // Already published for this session and set: one push each.
    if !sent.created {
        return Ok(());
    }
    let told = told_key(&peer.session);
    // A hook may have told it between the first read and the claim.
    if read(db, room, &told)? != digest
        && db.current_goal_item(&sent.item.id, store::now_secs())
        && pane_seat::wake_addressed(keep, db, &sent, herdr, now) == "submitted"
    {
        return write(db, room, &told, digest);
    }
    // Not confirmed: the hook owns the delivery, so the inbox must not hold a second one.
    let state: Option<String> = db.with_conn(|c| {
        c.execute(
            "UPDATE bridge_inbox SET state='acked', acked_at=?3
             WHERE recipient=?1 AND item_id=?2 AND state='pending'",
            params![peer.session, sent.item.id, now],
        )?;
        Ok(c.query_row(
            "SELECT state FROM bridge_inbox WHERE recipient=?1 AND item_id=?2",
            params![peer.session, sent.item.id],
            |r| r.get(0),
        )
        .optional()?)
    })?;
    // Only a pull hands over the list; a mid-turn push shows the headline alone.
    if state.as_deref() == Some("pulled") {
        write(db, room, &told, digest)?;
    }
    if !db.has_pending_addressed(&peer.session, now)? {
        store::clear_addressed_signal(keep, &peer.session);
    }
    Ok(())
}

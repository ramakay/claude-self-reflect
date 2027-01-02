use super::goals::{lifecycle, receipt::Status};
use crate::bridge::{
    item::{truncate_utf8, Provider},
    run_state::Run,
    scope,
    store::{self, BridgeStore},
};
use rusqlite::{params, OptionalExtension};
use std::path::Path;

#[cfg(test)]
#[path = "goals/consumer_tests.rs"]
mod tests;

pub(crate) struct Focus {
    pub title: String,
    pub needs_check: bool,
    reference: lifecycle::GoalRef,
    epoch: i64,
    expires_at: Option<f64>,
}

impl Focus {
    fn line(&self) -> String {
        let title = truncate_utf8(&self.title, 160);
        let next = if self.needs_check {
            " · missing verifier check"
        } else {
            ""
        };
        format!("Shared goal · {title}{next}")
    }
}

/// No source material, private criterion, prompt or receipt goes into a worker brief.
fn focus(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    session: &str,
    provider: Provider,
    now: f64,
) -> anyhow::Result<Option<Focus>> {
    if !scope::is_provider_enabled(keep, provider) {
        return Ok(None);
    }
    db.with_conn(|c| {
        let tx = c.transaction()?;
        let selected = lifecycle::selected(&tx, room)?;
        let id = tx
            .query_row(
                &format!(
                    "SELECT id FROM goals WHERE room=:room AND {}
             AND shared=1 AND feedback='accepted'
             AND EXISTS (SELECT 1 FROM bridge_sessions WHERE room=:room AND session=:session
             AND left_at IS NULL AND (muted_until IS NULL OR muted_until<=:now))
             ORDER BY (scope=:selected) DESC,id DESC LIMIT 1",
                    lifecycle::ACTIVE_SCOPE
                ),
                rusqlite::named_params! {":room":room, ":selected":selected, ":project":true,
                ":session":session, ":now":now},
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        let goal = super::goals::store::get(&tx, room, id)?;
        let focus = Focus {
            title: super::goals::store::clean(&goal.title)?,
            needs_check: goal.status == Status::Unknown,
            reference: lifecycle::GoalRef {
                room: room.into(),
                id,
                revision: goal.revision,
            },
            epoch: lifecycle::epoch(&tx, room)?,
            expires_at: goal.lifecycle.expires_at,
        };
        tx.commit()?;
        Ok(Some(focus))
    })
}

pub(crate) fn brief_line(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    session: &str,
    provider: Provider,
    now: f64,
) -> Option<String> {
    focus(keep, db, room, session, provider, now)
        .ok()
        .flatten()
        .map(|g| g.line())
}

fn markers(run: &Run) -> (String, String) {
    (
        format!("\n\n<!-- csr:shared-goal {} -->\n", run.id),
        format!("\n<!-- /csr:shared-goal {} -->\n", run.id),
    )
}

/// Remove only the block belonging to the run whose saved brief we are reading.
pub(super) fn owner_brief(run: &Run, mut text: String) -> String {
    let (start, end) = markers(run);
    while let Some(from) = text.rfind(&start) {
        let body = from + start.len();
        if let Some(to) = text[body..].find(&end) {
            text.replace_range(from..body + to + end.len(), "");
        } else if text[body..].ends_with(end.trim_end_matches('\n')) {
            text.truncate(from);
        } else {
            break;
        }
    }
    text
}

pub(crate) fn managed(keep: &Path, run: &Run, text: &str) -> String {
    let text = owner_brief(run, text.to_owned());
    let current = || {
        let db = BridgeStore::open_read_only_for_hook(&store::default_path(keep)).ok()?;
        let now = store::now_secs();
        let line = brief_line(keep, &db, &run.room, &run.lead.session, run.provider, now)?;
        if let Some(sid) = &run.conversation {
            brief_line(keep, &db, &run.room, sid, run.provider, now)?;
        }
        Some(super::brief::goal_block(&line, now))
    };
    match current() {
        Some(block) => {
            let (start, end) = markers(run);
            format!("{text}{start}{block}{end}")
        }
        None => text,
    }
}

/// Refresh previously managed blocks on an explicit owner change. Each file is independently
/// replaceable; an unavailable or busy run is retried at its next managed prompt.
pub(crate) fn refresh_managed_briefs(keep: &Path, db: &BridgeStore, room: &str) {
    let Ok(runs) = super::run_state::list(keep) else {
        return;
    };
    for run in runs
        .iter()
        .filter(|run| run.room == room && super::lead::in_progress(run))
    {
        if let Err(error) = refresh_saved(keep, db, run) {
            tracing::debug!(error=%store::safe_err(&error), "managed goal brief refresh skipped");
        }
    }
}

fn refresh_saved(keep: &Path, db: &BridgeStore, run: &Run) -> anyhow::Result<()> {
    let path = run.directory.join("brief.md");
    if !run
        .directory
        .ends_with(Path::new(".csr/bridge-runs").join(&run.id))
        || path.canonicalize().ok().as_ref() != Some(&path)
    {
        return Ok(());
    }
    let lock =
        super::run_state::lock(&super::run_state::control(keep, &run.id)?.join("state.lock"))?;
    if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
        return Ok(());
    }
    let run = super::run_state::read(keep, &run.id)?;
    if run.directory.join("brief.md") != path {
        return Ok(());
    }
    let text = std::fs::read_to_string(&path)?;
    let owner = owner_brief(&run, text.clone());
    if owner == text {
        return Ok(());
    }
    let updated = managed(keep, &run, &owner);
    let (start, _) = markers(&run);
    let old_line = text.rsplit_once(&start).and_then(|(_, block)| {
        block
            .lines()
            .find(|line| line.starts_with("Shared goal · "))
    });
    let new_line = updated.rsplit_once(&start).and_then(|(_, block)| {
        block
            .lines()
            .find(|line| line.starts_with("Shared goal · "))
    });
    if old_line == new_line {
        return Ok(());
    }
    // A worker may have started from the old saved brief before its first prompt receipt.
    if let (Some(sid), Some(line)) = (&run.conversation, old_line) {
        let digest = blake3::hash(line.as_bytes()).to_hex().to_string();
        db.with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO goal_briefs VALUES(?,?,?)",
                params![run.room, sid, digest],
            )?;
            Ok(())
        })?;
    }
    if std::fs::read_to_string(&path)? == text {
        crate::companion::private::write_atomic(&path, &updated, &run.directory)?;
    }
    Ok(())
}

pub(crate) fn dream_check(
    keep: &Path,
    cwd: &Path,
    session: &str,
    now: f64,
) -> Option<lifecycle::GoalCheck> {
    if !scope::is_provider_enabled(keep, Provider::Claude) {
        return None;
    }
    let db = BridgeStore::open_read_only_for_hook(&store::default_path(keep)).ok()?;
    let (room, _) = scope::resolve_room_in(
        keep,
        cwd,
        std::time::Instant::now() + std::time::Duration::from_millis(250),
    )?;
    focus(keep, &db, &room, session, Provider::Claude, now)
        .ok()
        .flatten()
        .filter(|g| g.needs_check)
        .map(|g| lifecycle::GoalCheck {
            goal: g.reference,
            title: g.title,
        })
}

#[cfg(test)]
fn dream_title(keep: &Path, cwd: &Path, session: &str, now: f64) -> Option<String> {
    dream_check(keep, cwd, session, now).map(|g| g.title)
}

/// A managed worker already has its launch brief. At a later prompt it can receive a changed goal.
pub(crate) fn deliver_change(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &crate::bridge::item::Origin,
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    if !scope::is_provider_enabled(keep, me.provider) {
        return false;
    }
    let Some(peer) = db.session_by_id(&me.session).ok().flatten() else {
        return false;
    };
    if peer.room != room || peer.left_at.is_some() || peer.muted_until.is_some_and(|t| t > now) {
        return false;
    }
    if let Some(run) =
        super::run_state::env_run_id().and_then(|id| super::run_state::read(keep, &id).ok())
    {
        if run.room == room && run.conversation.as_deref() == Some(me.session.as_str()) {
            let _ = refresh_saved(keep, db, &run);
        }
    }
    let Ok(goal) = focus(keep, db, room, &me.session, me.provider, now) else {
        return false;
    };
    let text = goal.as_ref().map(Focus::line);
    let current = text
        .as_ref()
        .map(|s| blake3::hash(s.as_bytes()).to_hex().to_string())
        .unwrap_or_default();
    let Ok(last) = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT digest FROM goal_briefs WHERE room=? AND session=?",
            params![room, me.session],
            |r| r.get::<_, String>(0),
        )
        .optional()?)
    }) else {
        return false;
    };
    if current == last.as_deref().unwrap_or("") {
        return false;
    }
    // Re-read the focus after checking the ledger. A closure or scope change wins over this send.
    let unchanged = match focus(keep, db, room, &me.session, me.provider, now) {
        Ok(None) => goal.is_none(),
        Ok(Some(current)) => goal.as_ref().is_some_and(|before| {
            before.reference == current.reference
                && before.epoch == current.epoch
                && before.needs_check == current.needs_check
                && current
                    .expires_at
                    .is_none_or(|at| at > now.max(store::now_secs()))
        }),
        Err(_) => false,
    };
    if !unchanged {
        return false;
    }
    let wording = text.as_deref().unwrap_or("No current shared goal");
    if !write(&super::brief::goal_block(wording, now)) {
        return false;
    }
    remember(db, room, &me.session, text.as_deref().unwrap_or(""));
    true
}

pub(crate) fn remember(db: &BridgeStore, room: &str, session: &str, line: &str) {
    let digest = if line.is_empty() {
        String::new()
    } else {
        blake3::hash(line.as_bytes()).to_hex().to_string()
    };
    let _ = db.with_conn(|c| {
        c.execute(
            "INSERT OR REPLACE INTO goal_briefs VALUES(?,?,?)",
            params![room, session, digest],
        )?;
        Ok(())
    });
}

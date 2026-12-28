use super::goals::{derive::charter::selected_scope, receipt::Status};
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
    let selected = selected_scope(keep, room);
    let id = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT id FROM goals WHERE room=?1 AND (scope=?2 OR scope='project')
             AND shared=1 AND feedback='accepted'
             AND EXISTS (SELECT 1 FROM bridge_sessions WHERE room=?1 AND session=?3
             AND left_at IS NULL AND (muted_until IS NULL OR muted_until<=?4))
             ORDER BY (scope=?2) DESC,id DESC LIMIT 1",
            params![room, selected, session, now],
            |r| r.get::<_, i64>(0),
        )
        .optional()?)
    })?;
    let Some(id) = id else { return Ok(None) };
    let goal = db.goal(room, id)?;
    if !goal.shared
        || goal.feedback != "accepted"
        || (goal.scope != selected && goal.scope != "project")
    {
        return Ok(None);
    }
    Ok(Some(Focus {
        title: super::goals::store::clean(&goal.title)?,
        needs_check: goal.status == Status::Unknown,
    }))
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
    if let Some(from) = text.rfind(&start) {
        let body = from + start.len();
        if let Some(to) = text[body..].find(&end) {
            text.replace_range(from..body + to + end.len(), "");
        } else if text[body..].ends_with(end.trim_end_matches('\n')) {
            text.truncate(from);
        }
    }
    text
}

pub(crate) fn managed(keep: &Path, run: &Run, text: &str) -> String {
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
        None => text.to_owned(),
    }
}

pub(crate) fn dream_title(keep: &Path, cwd: &Path, session: &str, now: f64) -> Option<String> {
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
        .map(|g| g.title)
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
    let Ok(goal) = focus(keep, db, room, &me.session, me.provider, now) else {
        return false;
    };
    let text = goal.map(|g| g.line());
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

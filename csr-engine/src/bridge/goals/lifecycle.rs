//! Owner-controlled goal lifecycle and room scope. Feedback and verifier receipts are independent.
use super::store::{clean, Goal, STALE};
use crate::bridge::store::{now_secs, BridgeStore};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path};

/// The same predicate is used before ordering or limiting every current goal list.
/// Bind `:selected`, `:project` (include project goals), and `:now`.
pub(crate) const ACTIVE_SCOPE: &str = "lifecycle='active' AND
    (expires_at IS NULL OR expires_at>:now) AND (scope=:selected OR (:project AND scope='project'))";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Lifecycle {
    pub state: String,
    pub expires_at: Option<f64>,
    pub successor: Option<i64>,
    pub reason: String,
    pub evidence: String,
    pub actor: String,
    pub changed_at: Option<f64>,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            state: "active".into(),
            expires_at: None,
            successor: None,
            reason: String::new(),
            evidence: String::new(),
            actor: String::new(),
            changed_at: None,
        }
    }
}

impl Lifecycle {
    pub fn active_at(&self, now: f64) -> bool {
        self.state == "active" && self.expires_at.is_none_or(|at| at > now)
    }
}

/// A local verifier suggestion points to a specific revision, never the text of a goal alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalRef {
    pub room: String,
    pub id: i64,
    pub revision: i64,
}

pub struct GoalCheck {
    pub goal: GoalRef,
    pub title: String,
}

/// Only changes in the selected scope can invalidate a derived-list delivery in flight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeVersion {
    pub scope: String,
    pub selection_revision: i64,
    pub goals_revision: i64,
}

fn check_current(c: &Connection, room: &str, reference: &GoalRef, now: f64) -> Result<bool> {
    if reference.room != room {
        return Ok(false);
    }
    let selected = selected(c, room)?;
    let active: bool = c.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM goals WHERE room=:room
        AND id=:id AND revision=:revision AND shared=1 AND feedback='accepted' AND {ACTIVE_SCOPE})"
        ),
        rusqlite::named_params! {":room":room, ":id":reference.id, ":revision":reference.revision,
        ":selected":selected, ":project":true, ":now":now},
        |r| r.get(0),
    )?;
    Ok(active
        && super::store::get(c, room, reference.id)?.status == super::receipt::Status::Unknown)
}

/// Old locally generated verifier suggestions lack IDs. They cannot be revalidated by title.
pub(crate) fn legacy_check(line: &str, text: &str) -> bool {
    line.starts_with("Which verifier check would settle “") && text.starts_with("The shared goal “")
}

pub(crate) fn current_item(
    c: &Connection,
    item: &crate::bridge::item::BridgeItem,
    now: f64,
    history: bool,
) -> bool {
    use crate::bridge::item::{ItemKind, Trust};
    if item.kind == ItemKind::ContextState
        && item.origin.session == "csr-derived-goals"
        && item.trust == Trust::Observed
    {
        return serde_json::from_value::<ScopeVersion>(item.data["goal_scope_version"].clone())
            .is_ok_and(|rev| scope_version(c, &item.room).is_ok_and(|current| rev == current))
            && item.data["goal_expires_at"]
                .as_f64()
                .is_none_or(|at| at > now);
    }
    if item.origin.session == crate::bridge::duck_verdict::SENDER && item.trust == Trust::Observed {
        if let Some(reference) = item.data.get("goal_ref").filter(|v| !v.is_null()) {
            return serde_json::from_value::<GoalRef>(reference.clone()).is_ok_and(|reference| {
                check_current(c, &item.room, &reference, now).unwrap_or(false)
            });
        }
        let dream = &item.data["untrusted_dream"];
        return !legacy_check(
            dream["question"].as_str().unwrap_or_default(),
            dream["why"].as_str().unwrap_or_default(),
        );
    }
    if history || item.kind != ItemKind::Decision || item.data.get("goal").is_none() {
        return true;
    }
    let Ok(selected) = selected(c, &item.room) else {
        return false;
    };
    c.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM goals WHERE room=:room AND shared=1
        AND feedback='accepted' AND {ACTIVE_SCOPE} AND id IN (SELECT goal_id FROM goal_sources
        WHERE room=:room AND alias=:alias))"
        ),
        rusqlite::named_params! {":room":item.room,
        ":selected":selected, ":project":true, ":now":now, ":alias":format!("bridge:{}",item.id)},
        |r| r.get(0),
    )
    .unwrap_or(false)
}

impl BridgeStore {
    #[cfg(any(feature = "rune-native", test))]
    pub(crate) fn goal_check_current(&self, room: &str, reference: &GoalRef, now: f64) -> bool {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            let current = check_current(&tx, room, reference, now)?;
            tx.commit()?;
            Ok(current)
        })
        .unwrap_or(false)
    }

    pub(crate) fn goal_scope_version(&self, room: &str) -> Result<ScopeVersion> {
        self.with_conn(|c| scope_version(c, room))
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;

pub(crate) fn migrate(conn: &mut Connection, keep: &Path) -> Result<()> {
    let done = "SELECT EXISTS(SELECT 1 FROM goal_lifecycle_migration WHERE version=1)";
    if conn.query_row(done, [], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.query_row(done, [], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    tx.execute_batch(
        "ALTER TABLE goals ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'active';
        ALTER TABLE goals ADD COLUMN expires_at REAL;
        ALTER TABLE goals ADD COLUMN successor INTEGER REFERENCES goals(id);
        ALTER TABLE goals ADD COLUMN closure_reason TEXT NOT NULL DEFAULT '';
        ALTER TABLE goals ADD COLUMN closure_evidence TEXT NOT NULL DEFAULT '';
        ALTER TABLE goals ADD COLUMN lifecycle_actor TEXT NOT NULL DEFAULT '';
        ALTER TABLE goals ADD COLUMN lifecycle_at REAL;",
    )?;
    // File names were hashes of room IDs. Import even selectors with no charter rows.
    match std::fs::read_dir(keep.join("goal-releases")) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let key = entry.file_name();
                let Some(key) = key.to_str() else { continue };
                if key.len() != 64
                    || !key.bytes().all(|b| b.is_ascii_hexdigit())
                    || !entry.file_type().is_ok_and(|kind| kind.is_file())
                {
                    continue;
                }
                let mut version = String::new();
                let Ok(file) = std::fs::File::open(entry.path()) else {
                    continue;
                };
                if file.take(41).read_to_string(&mut version).is_err() {
                    continue;
                }
                if super::derive::charter::valid_release(&version) {
                    tx.execute(
                        "INSERT OR IGNORE INTO goal_scopes VALUES(?1,?2,1)",
                        params![key, format!("release-{version}")],
                    )?;
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    tx.execute("INSERT INTO goal_lifecycle_migration VALUES(1)", [])?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn selected(conn: &Connection, room: &str) -> Result<String> {
    let key = blake3::hash(room.as_bytes()).to_hex().to_string();
    Ok(conn
        .query_row(
            "SELECT scope FROM goal_scopes WHERE room_key=?",
            [key],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "project".into()))
}

pub(crate) fn scope_version(conn: &Connection, room: &str) -> Result<ScopeVersion> {
    let key = blake3::hash(room.as_bytes()).to_hex().to_string();
    let (scope, selection_revision, goals_revision) = conn.query_row(
        "WITH selection(scope,revision) AS (SELECT COALESCE((SELECT scope FROM goal_scopes WHERE room_key=?1),'project'),
          COALESCE((SELECT revision FROM goal_scopes WHERE room_key=?1),0))
         SELECT scope,revision,COALESCE((SELECT revision FROM goal_scope_epochs e WHERE e.room=?2
          AND e.scope=selection.scope),0) FROM selection", params![key,room],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    Ok(ScopeVersion {
        scope,
        selection_revision,
        goals_revision,
    })
}

pub(crate) fn select(tx: &Transaction<'_>, room: &str, scope: &str) -> Result<()> {
    let key = blake3::hash(room.as_bytes()).to_hex().to_string();
    if tx.execute(
        "INSERT INTO goal_scopes VALUES(?1,?2,1) ON CONFLICT(room_key)
        DO UPDATE SET scope=excluded.scope,revision=revision+1 WHERE scope!=excluded.scope",
        params![key, scope],
    )? != 0
    {
        tx.execute(
            "INSERT INTO goal_epochs VALUES(?1,1) ON CONFLICT(room)
            DO UPDATE SET revision=revision+1",
            [room],
        )?;
        retire_pushes(tx, room, now_secs(), true, None)?;
    }
    Ok(())
}

pub(crate) fn epoch(conn: &Connection, room: &str) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT revision FROM goal_epochs WHERE room=?",
            [room],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn retire_pushes(
    tx: &Transaction<'_>,
    room: &str,
    now: f64,
    derived: bool,
    goal: Option<i64>,
) -> Result<()> {
    if derived {
        tx.execute("UPDATE bridge_inbox SET state='acked',acked_at=?2 WHERE state='pending'
            AND item_id IN (SELECT id FROM bridge_items WHERE room=?1 AND origin_session='csr-derived-goals'
            AND kind='context_state')", params![room, now])?;
        // Keep the last delivered digests so the next eligible contact can withdraw an old list.
        tx.execute(
            "UPDATE goal_briefs SET digest='' WHERE room=? AND session LIKE 'claim:%'",
            [room],
        )?;
    }
    // Related verifier suggestions can already be queued. Their source items remain as history.
    let selected = selected(tx, room)?;
    tx.execute(
        "UPDATE bridge_inbox SET state='acked',acked_at=?2 WHERE state='pending'
        AND item_id IN (SELECT i.id FROM bridge_items i JOIN goals g
          ON g.id=json_extract(i.data,'$.goal_ref.id') AND g.room=i.room
          WHERE i.room=?1 AND i.origin_session='csr-duck-review' AND
          ((?3 IS NOT NULL AND g.id=?3) OR (g.scope!='project' AND g.scope!=?4)))",
        params![room, now, goal, selected],
    )?;
    tx.execute(
        "UPDATE bridge_inbox SET state='acked',acked_at=?2 WHERE state='pending'
        AND item_id IN (SELECT i.id FROM bridge_items i JOIN goal_sources s ON s.room=i.room
          AND s.alias='bridge:'||i.id JOIN goals g ON g.id=s.goal_id
          WHERE i.room=?1 AND json_type(i.data,'$.goal')='object' AND
          ((?3 IS NOT NULL AND g.id=?3 AND (g.lifecycle!='active' OR g.expires_at<=?2))
           OR (g.scope!='project' AND g.scope!=?4)))",
        params![room, now, goal, selected],
    )?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Close,
    Archive,
    Supersede,
    Reopen,
    SetExpiry,
}

pub struct Change<'a> {
    pub action: Action,
    pub reason: &'a str,
    pub evidence: &'a str,
    pub successor: Option<i64>,
    pub expires_at: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub room: String,
    pub id: i64,
    pub revision: i64,
    pub epoch: i64,
    pub before: Lifecycle,
    pub after: Lifecycle,
}

fn plan(
    conn: &Connection,
    room: &str,
    goal: &Goal,
    change: &Change<'_>,
    now: f64,
) -> Result<Preview> {
    ensure!(goal.feedback != "rejected", "goal was rejected");
    ensure!(
        !change.reason.trim().is_empty(),
        "provide a lifecycle reason"
    );
    ensure!(
        (change.action == Action::Supersede) == change.successor.is_some(),
        "successor required only for supersede"
    );
    ensure!(
        change.action == Action::SetExpiry || change.expires_at.is_none(),
        "expiry belongs to set-expiry"
    );
    let mut after = goal.lifecycle.clone();
    match change.action {
        Action::Reopen => {
            ensure!(!after.active_at(now), "goal is already active");
            after.state = "active".into();
            after.expires_at = None;
            after.successor = None;
        }
        Action::SetExpiry => {
            ensure!(
                after.active_at(now),
                "reopen the goal before changing expiry"
            );
            ensure!(
                change
                    .expires_at
                    .is_none_or(|at| at.is_finite() && at > now),
                "expiry must be in the future"
            );
            after.expires_at = change.expires_at;
        }
        action => {
            ensure!(after.active_at(now), "goal is no longer active");
            after.state = match action {
                Action::Close => "closed",
                Action::Archive => "archived",
                Action::Supersede => "superseded",
                _ => unreachable!(),
            }
            .into();
            after.successor = change.successor;
            if let Some(successor) = change.successor {
                let target = super::store::get(conn, room, successor)?;
                ensure!(
                    target.feedback != "rejected" && target.lifecycle.active_at(now),
                    "successor is inactive"
                );
                let cyclic: bool = conn.query_row("WITH RECURSIVE chain(id) AS (
                    SELECT ?1 UNION SELECT successor FROM goals JOIN chain ON goals.id=chain.id
                    WHERE room=?2 AND successor IS NOT NULL) SELECT EXISTS(SELECT 1 FROM chain WHERE id=?3)",
                    params![successor, room, goal.id], |r| r.get(0))?;
                ensure!(!cyclic, "goal successor cycle");
            }
        }
    }
    after.reason = clean(change.reason)?;
    after.evidence = if change.evidence.is_empty() {
        String::new()
    } else {
        clean(change.evidence)?
    };
    after.actor = "Owner".into();
    after.changed_at = Some(now);
    Ok(Preview {
        room: room.into(),
        id: goal.id,
        revision: goal.revision,
        epoch: epoch(conn, room)?,
        before: goal.lifecycle.clone(),
        after,
    })
}

impl BridgeStore {
    pub fn selected_goal_scope(&self, room: &str) -> Result<String> {
        self.with_conn(|c| selected(c, room))
    }

    pub fn preview_goal_lifecycle(
        &self,
        room: &str,
        id: i64,
        change: &Change<'_>,
    ) -> Result<Preview> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            let preview = plan(
                &tx,
                room,
                &super::store::get(&tx, room, id)?,
                change,
                now_secs(),
            )?;
            tx.commit()?;
            Ok(preview)
        })
    }

    pub fn change_goal_lifecycle(
        &self,
        room: &str,
        id: i64,
        revision: i64,
        expected_epoch: i64,
        change: &Change<'_>,
    ) -> Result<Goal> {
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let goal = super::store::get(&tx, room, id)?;
            ensure!(goal.revision == revision && epoch(&tx, room)? == expected_epoch, STALE);
            let now = now_secs();
            let preview = plan(&tx, room, &goal, change, now)?;
            let a = &preview.after;
            tx.execute("UPDATE goals SET lifecycle=?1,expires_at=?2,successor=?3,closure_reason=?4,
                closure_evidence=?5,lifecycle_actor=?6,lifecycle_at=?7,revision=revision+1 WHERE id=?8",
                params![a.state, a.expires_at, a.successor, a.reason, a.evidence, a.actor, now, id])?;
            tx.execute("INSERT INTO goal_lifecycle_history VALUES(?1,?2,?3,?4)",
                params![id, revision+1, now, serde_json::to_string(&preview)?])?;
            let affects_derived = goal.scope == selected(&tx, room)?;
            retire_pushes(&tx, room, now, affects_derived, Some(id))?;
            let result = super::store::get(&tx, room, id)?;
            tx.commit()?;
            Ok(result)
        })
    }

    pub fn goal_lifecycle_history(&self, room: &str, id: i64) -> Result<Vec<serde_json::Value>> {
        self.with_conn(|c| {
            let mut q = c.prepare(
                "SELECT event FROM goal_lifecycle_history JOIN goals ON goals.id=goal_id
                WHERE goals.room=? AND goal_id=? ORDER BY goal_lifecycle_history.revision",
            )?;
            let rows = q.query_map(params![room, id], |r| r.get::<_, String>(0))?;
            rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
        })
    }
}

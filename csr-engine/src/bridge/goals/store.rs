use super::receipt::Status;
use crate::bridge::{sanitize::sanitize_summary, store::BridgeStore};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS goals(
 id INTEGER PRIMARY KEY, room TEXT NOT NULL, scope TEXT NOT NULL, title TEXT NOT NULL,
 actor TEXT NOT NULL, origin TEXT NOT NULL, shared INTEGER NOT NULL, feedback TEXT NOT NULL,
 criterion TEXT NOT NULL, check_rev INTEGER NOT NULL DEFAULT 1, revision INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS goals_scope ON goals(room,scope,id);
CREATE TABLE IF NOT EXISTS goal_sources(
 room TEXT NOT NULL, scope TEXT NOT NULL, alias TEXT NOT NULL, goal_id INTEGER NOT NULL REFERENCES goals(id),
 PRIMARY KEY(room,scope,alias)
);
CREATE TABLE IF NOT EXISTS goal_receipts(
 goal_id INTEGER NOT NULL REFERENCES goals(id), check_rev INTEGER NOT NULL, tip TEXT NOT NULL,
 run_id TEXT NOT NULL, observation TEXT NOT NULL, PRIMARY KEY(goal_id,check_rev,tip,run_id)
);
CREATE TABLE IF NOT EXISTS goal_replay_errors(
 goal_id INTEGER NOT NULL REFERENCES goals(id), check_rev INTEGER NOT NULL, tip TEXT NOT NULL,
 reason TEXT NOT NULL, PRIMARY KEY(goal_id,check_rev,tip));
CREATE TABLE IF NOT EXISTS goal_epochs(room TEXT PRIMARY KEY, revision INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS goal_lifecycle_migration(version INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS goal_scopes(room_key TEXT PRIMARY KEY,scope TEXT NOT NULL,revision INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS goal_scope_epochs(room TEXT NOT NULL,scope TEXT NOT NULL,revision INTEGER NOT NULL,
 PRIMARY KEY(room,scope));
CREATE TABLE IF NOT EXISTS goal_lifecycle_history(goal_id INTEGER NOT NULL REFERENCES goals(id),
 revision INTEGER NOT NULL,at REAL NOT NULL,event TEXT NOT NULL,PRIMARY KEY(goal_id,revision));
CREATE TRIGGER IF NOT EXISTS goal_added AFTER INSERT ON goals BEGIN
 INSERT INTO goal_epochs VALUES(NEW.room,1) ON CONFLICT(room) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_changed AFTER UPDATE ON goals BEGIN
 INSERT INTO goal_epochs VALUES(NEW.room,1) ON CONFLICT(room) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_measured AFTER INSERT ON goal_receipts BEGIN
 INSERT INTO goal_epochs SELECT room,1 FROM goals WHERE id=NEW.goal_id
 ON CONFLICT(room) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_replay_failed AFTER INSERT ON goal_replay_errors BEGIN
 INSERT INTO goal_epochs SELECT room,1 FROM goals WHERE id=NEW.goal_id
 ON CONFLICT(room) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_scope_added AFTER INSERT ON goals BEGIN
 INSERT INTO goal_scope_epochs VALUES(NEW.room,NEW.scope,1)
 ON CONFLICT(room,scope) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_scope_changed AFTER UPDATE ON goals BEGIN
 INSERT INTO goal_scope_epochs VALUES(NEW.room,NEW.scope,1)
 ON CONFLICT(room,scope) DO UPDATE SET revision=revision+1;
 INSERT INTO goal_scope_epochs SELECT OLD.room,OLD.scope,1 WHERE OLD.scope!=NEW.scope
 ON CONFLICT(room,scope) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_scope_measured AFTER INSERT ON goal_receipts BEGIN
 INSERT INTO goal_scope_epochs SELECT room,scope,1 FROM goals WHERE id=NEW.goal_id
 ON CONFLICT(room,scope) DO UPDATE SET revision=revision+1; END;
CREATE TRIGGER IF NOT EXISTS goal_scope_replay_failed AFTER INSERT ON goal_replay_errors BEGIN
 INSERT INTO goal_scope_epochs SELECT room,scope,1 FROM goals WHERE id=NEW.goal_id
 ON CONFLICT(room,scope) DO UPDATE SET revision=revision+1; END;";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Goal {
    pub id: i64,
    pub scope: String,
    pub title: String,
    pub actor: String,
    pub origin: String,
    pub shared: bool,
    pub feedback: String,
    pub criterion: String,
    pub check_rev: i64,
    pub revision: i64,
    pub lifecycle: super::lifecycle::Lifecycle,
    pub status: Status,
    pub reason: String,
    pub observation: Option<super::measurement::Observation>,
}

pub struct Proposal<'a> {
    pub scope: &'a str,
    pub title: &'a str,
    pub actor: &'a str,
    pub origin: &'a str,
    pub alias: &'a str,
    pub shared: bool,
    pub candidate: bool,
    pub criterion: &'a str,
}

pub fn valid_scope(scope: &str) -> bool {
    (1..=96).contains(&scope.len())
        && scope
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn clean(text: &str) -> Result<String> {
    ensure!(!text.chars().any(char::is_control), "use one line");
    Ok(sanitize_summary(text)?.0)
}

pub(crate) fn propose(tx: &Transaction<'_>, room: &str, p: &Proposal<'_>) -> Result<i64> {
    ensure!(valid_scope(p.scope), "invalid goal scope");
    let title = clean(p.title)?;
    let existing: Option<i64> = tx
        .query_row(
            "SELECT goal_id FROM goal_sources WHERE room=? AND scope=? AND alias=?",
            params![room, p.scope, p.alias],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        let lifecycle = get(tx, room, id)?.lifecycle;
        if !lifecycle.active_at(crate::bridge::store::now_secs()) {
            ensure!(
                p.actor == "Charter" && p.candidate,
                "goal is retired; reopen it explicitly"
            );
            return Ok(id);
        }
        if p.actor == "Owner" && !p.candidate {
            tx.execute(
                "UPDATE goals SET title=?,feedback='accepted',shared=MAX(shared,?),revision=revision+1
                 WHERE id=? AND scope=? AND feedback!='rejected' AND
                   (feedback='candidate' OR (shared=0 AND ? AND title=?))",
                params![title, p.shared, id, p.scope, p.shared, title],
            )?;
        } else if p.actor == "Charter" && p.candidate {
            tx.execute(
                "UPDATE goals SET title=?1,revision=revision+1
                 WHERE id=?2 AND feedback='candidate' AND title!=?1",
                params![title, id],
            )?;
        }
        return Ok(id);
    }
    // Charter aliases are version-local. Other aliases name source material across scopes.
    if p.actor != "Charter" {
        let retired: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM goal_sources s JOIN goals g
             ON g.id=s.goal_id WHERE s.room=?1 AND s.alias=?2 AND
             (g.lifecycle!='active' OR g.expires_at<=?3))",
            params![room, p.alias, crate::bridge::store::now_secs()],
            |r| r.get(0),
        )?;
        ensure!(!retired, "goal source is retired; reopen it explicitly");
    }
    let criterion = if p.criterion.is_empty() {
        String::new()
    } else {
        clean(p.criterion)?
    };
    let feedback = if p.candidate { "candidate" } else { "accepted" };
    tx.execute(
        "INSERT INTO goals(room,scope,title,actor,origin,shared,feedback,criterion)
         VALUES(?,?,?,?,?,?,?,?)",
        params![room, p.scope, title, p.actor, p.origin, p.shared, feedback, criterion],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO goal_sources VALUES(?,?,?,?)",
        params![room, p.scope, p.alias, id],
    )?;
    Ok(id)
}

const SELECT: &str = "SELECT id,scope,title,actor,origin,shared,feedback,criterion,check_rev,revision,
    lifecycle,expires_at,successor,closure_reason,closure_evidence,lifecycle_actor,lifecycle_at FROM goals";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Goal> {
    Ok(Goal {
        id: r.get(0)?,
        scope: r.get(1)?,
        title: r.get(2)?,
        actor: r.get(3)?,
        origin: r.get(4)?,
        shared: r.get(5)?,
        feedback: r.get(6)?,
        criterion: r.get(7)?,
        check_rev: r.get(8)?,
        revision: r.get(9)?,
        lifecycle: super::lifecycle::Lifecycle {
            state: r.get(10)?,
            expires_at: r.get(11)?,
            successor: r.get(12)?,
            reason: r.get(13)?,
            evidence: r.get(14)?,
            actor: r.get(15)?,
            changed_at: r.get(16)?,
        },
        status: Status::Unknown,
        reason: NO_RECEIPT.into(),
        observation: None,
    })
}

pub(crate) fn get(c: &Connection, room: &str, id: i64) -> Result<Goal> {
    let goal = c.query_row(
        &format!("{SELECT} WHERE room=? AND id=?"),
        params![room, id],
        row,
    )?;
    measured(c, goal)
}

fn measured(c: &Connection, mut goal: Goal) -> Result<Goal> {
    let tip = (env!("CSR_BUILD_GIT_DIRTY") == "false").then_some(env!("CSR_BUILD_GIT_SHA"));
    super::measurement::evaluate(c, &mut goal, tip)?;
    Ok(goal)
}

/// Why a goal that no check ran for has no verdict.
pub const NO_RECEIPT: &str = "No matching verifier receipt";
/// What `goal_feedback` says when the goal moved on from the revision it was asked to change.
pub const STALE: &str = "goal changed; reload it";

#[derive(Clone, Copy)]
pub enum Feedback<'a> {
    Confirm,
    Share,
    /// Take a yes back: a candidate again, and no longer shared with the room.
    Reopen,
    Reject,
    Correct {
        title: Option<&'a str>,
        criterion: Option<&'a str>,
        scope: Option<&'a str>,
    },
}

impl BridgeStore {
    pub fn goal_epoch(&self, room: &str) -> Result<i64> {
        self.with_conn(|c| super::lifecycle::epoch(c, room))
    }

    pub(crate) fn goal_view_revision(&self, room: &str, now: f64) -> Result<(i64, i64)> {
        self.with_conn(|c| {
            let expired = c.query_row(
                "SELECT COUNT(*) FROM goals WHERE room=? AND lifecycle='active'
                AND expires_at<=?",
                params![room, now],
                |r| r.get(0),
            )?;
            Ok((super::lifecycle::epoch(c, room)?, expired))
        })
    }
    pub fn goal_sources(&self, room: &str, scope: &str) -> Result<Vec<(String, String)>> {
        self.with_conn(|c| {
            let mut q = c.prepare(
                "WITH sources(alias,title,at) AS (
                   SELECT 'bridge:'||id,summary,observed_at FROM bridge_items
                   WHERE room=?1 AND kind IN ('task','decision','ask')
                   UNION ALL
                   SELECT 'practice:'||name,'Use '||name,MAX(at) FROM (
                     SELECT tc.name,t.session,tc.call_id,MAX(tc.started_at) AS at
                     FROM bridge_turn_tool_calls tc JOIN bridge_turns t ON tc.turn_id=t.id
                     WHERE t.room=?1 AND tc.finished=1 GROUP BY tc.name,t.session,tc.call_id)
                   GROUP BY name HAVING COUNT(*)>=2)
                 SELECT alias,title FROM sources WHERE NOT EXISTS (
                   SELECT 1 FROM goal_sources gs WHERE gs.room=?1 AND gs.scope=?2 AND gs.alias=sources.alias)
                 ORDER BY at DESC LIMIT 64")?;
            let rows = q.query_map(params![room,scope],|r|Ok((r.get(0)?,r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
    pub fn propose_goal(&self, room: &str, proposal: &Proposal<'_>) -> Result<Goal> {
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let id = propose(&tx, room, proposal)?;
            let goal = get(&tx, room, id)?;
            tx.commit()?;
            Ok(goal)
        })
    }

    pub fn goals(&self, room: &str, scope: &str, shared_only: bool) -> Result<Vec<Goal>> {
        self.with_conn(|c| {
            scoped(
                c,
                room,
                scope,
                shared_only,
                crate::bridge::store::now_secs(),
            )
        })
    }

    /// Snapshot the selected scope and list together, including its revision for delivery checks.
    pub fn selected_goals(
        &self,
        room: &str,
        now: f64,
    ) -> Result<(String, Vec<Goal>, super::lifecycle::ScopeVersion)> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            let version = super::lifecycle::scope_version(&tx, room)?;
            let items = scoped(&tx, room, &version.scope, false, now)?;
            tx.commit()?;
            Ok((version.scope.clone(), items, version))
        })
    }

    pub fn goal(&self, room: &str, id: i64) -> Result<Goal> {
        self.with_conn(|c| get(c, room, id))
    }

    /// `goal_feedback` for a goal that may have moved on since it was read: then it is read again
    /// and tried once more. `holds`: the store already says what was asked for.
    pub fn goal_feedback_again(
        &self,
        room: &str,
        (id, revision): (i64, i64),
        feedback: Feedback<'_>,
        holds: impl Fn(&Goal) -> bool,
    ) -> Result<Goal> {
        let said = self.goal_feedback(room, id, revision, feedback);
        let Err(why) = said else { return said };
        let lifecycle_changed = self.with_conn(|c| Ok(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM goal_lifecycle_history h JOIN goals g ON g.id=h.goal_id
              WHERE g.room=?1 AND g.id=?2 AND h.revision>?3)", params![room,id,revision], |r| r.get::<_,bool>(0))?))?;
        if lifecycle_changed {
            return Err(why);
        }
        let now = self.goal(room, id)?;
        if now.lifecycle.active_at(crate::bridge::store::now_secs()) && holds(&now) {
            return Ok(now);
        }
        if why.to_string() != STALE {
            return Err(why);
        }
        self.goal_feedback(room, id, now.revision, feedback)
    }

    pub fn goal_feedback(
        &self,
        room: &str,
        id: i64,
        revision: i64,
        feedback: Feedback<'_>,
    ) -> Result<Goal> {
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let goal = get(&tx, room, id)?;
            ensure!(goal.revision == revision, STALE);
            ensure!(goal.lifecycle.active_at(crate::bridge::store::now_secs()), "goal is no longer active");
            ensure!(goal.feedback != "rejected", "goal was rejected");
            let reopen = matches!(feedback, Feedback::Reopen);
            ensure!(!reopen || goal.feedback == "accepted", "goal is not accepted");
            let mut scope = goal.scope.as_str();
            let mut criterion = goal.criterion.clone();
            let mut title = goal.title.clone();
            let shared = !reopen && (goal.shared || matches!(feedback, Feedback::Share));
            let state = match feedback {
                Feedback::Confirm | Feedback::Share => "accepted",
                Feedback::Reopen => "candidate",
                Feedback::Reject => "rejected",
                Feedback::Correct {title: wording, criterion: check, scope: new_scope} => {
                    if let Some(s) = new_scope {
                        ensure!(valid_scope(s), "invalid goal scope");
                        scope = s;
                        if scope != goal.scope {
                            // Leave aliases in the old scope so replay cannot resurrect the candidate.
                            tx.execute("INSERT INTO goal_sources SELECT room,?,alias,goal_id FROM goal_sources s
                                WHERE goal_id=? AND scope=? AND NOT EXISTS (
                                  SELECT 1 FROM goal_sources d WHERE d.room=s.room AND d.scope=?1
                                  AND d.alias=s.alias AND d.goal_id=s.goal_id)",
                                params![scope,id,goal.scope]).context("goal source already in scope")?;
                        }
                    }
                    if let Some(s) = wording { title = clean(s)?; }
                    if let Some(s) = check { criterion = clean(s)?; }
                    "accepted"
                }
            };
            tx.execute("UPDATE goals SET scope=?,title=?,criterion=?,feedback=?,shared=?,revision=revision+1,
                check_rev=check_rev+? WHERE id=?",params![scope,title,criterion,state,shared,criterion!=goal.criterion || scope!=goal.scope,id])?;
            let goal = get(&tx, room, id)?;
            tx.commit()?;
            Ok(goal)
        })
    }
}

fn scoped(
    c: &Connection,
    room: &str,
    scope: &str,
    shared_only: bool,
    now: f64,
) -> Result<Vec<Goal>> {
    let mut q = c.prepare(&format!(
        "{SELECT} WHERE room=:room AND {} AND feedback!='rejected' AND shared>=:shared
         ORDER BY (criterion!='') DESC,id LIMIT 128",
        super::lifecycle::ACTIVE_SCOPE
    ))?;
    let items: Vec<Goal> = q
        .query_map(
            rusqlite::named_params! {":room":room, ":selected":scope,
            ":project":false, ":now":now, ":shared":shared_only},
            row,
        )?
        .collect::<rusqlite::Result<_>>()?;
    items.into_iter().map(|goal| measured(c, goal)).collect()
}

//! `bridge_agents`: one child row per subagent, keyed `(parent_session, agent_id)`.
//!
//! Additive: one `CREATE TABLE IF NOT EXISTS` at open, no `ALTER`, no foreign key and no
//! trigger, so an old binary never meets it. Writes touch only this table, never
//! `bridge_sessions`, the inbox or the run tables. The 2 s scan reads first and writes only
//! on a change, so an unchanged child takes no write lock on the live database.

use std::{collections::HashMap, path::Path};

use anyhow::{bail, Context};
use rusqlite::{params, OpenFlags, OptionalExtension};

use super::{scope, BridgeStore, Connection, Result, HOOK_BUSY};
use crate::bridge::agents::{
    clean_text, valid_id, AgentKey, AgentRecord, KEEP_DONE_SECS, MAX_DESCRIPTION_BYTES,
    MAX_FIELD_BYTES, SCAN_WINDOW_SECS, STALE_SECS, TOUCH_SECS,
};
use crate::bridge::item::Provider;

/// Rows with no change for 7 days are deleted when a new child is inserted.
const PRUNE_SECS: f64 = 7.0 * 86_400.0;

/// Rows older than this cannot be visible: a child is done at the latest `STALE_SECS` after
/// its last write, and stays visible `KEEP_DONE_SECS` after that.
const VISIBLE_SECS: f64 = SCAN_WINDOW_SECS;

pub(super) const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS bridge_agents (
    parent_session TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    room TEXT NOT NULL,
    parent_agent TEXT,
    depth INTEGER NOT NULL DEFAULT 1,
    agent_type TEXT,
    description TEXT,
    model TEXT,
    shape TEXT,
    record_path TEXT,
    started_at REAL NOT NULL,
    last_seen REAL NOT NULL,
    finished_at REAL,
    last_note TEXT,
    PRIMARY KEY (parent_session, agent_id)
);
CREATE INDEX IF NOT EXISTS idx_bridge_agents_room ON bridge_agents(room, last_seen);
";

const COLUMNS: &str = "a.parent_session, a.agent_id, a.provider, a.room, a.parent_agent, \
    a.depth, a.agent_type, a.description, a.model, a.shape, a.record_path, a.started_at, \
    a.last_seen, a.finished_at, a.last_note";

impl BridgeStore {
    /// Insert or refresh a child row. Needs a live parent row (`left_at IS NULL`, live PID
    /// when it has one) in the record's room; without one it writes nothing. Returns true
    /// only when a row was written: a new child, a finish, a reopen (no finish and a
    /// `last_seen` newer than the stored `last_seen` and `finished_at`), a changed field, or a
    /// `last_seen` that moved by `TOUCH_SECS` or more. A field the record lacks keeps its
    /// stored value. `last_seen` never moves back; `started_at` keeps the first value.
    pub fn upsert_agent(&self, rec: &AgentRecord) -> Result<bool> {
        check_key(&rec.key)?;
        let rec = cleaned(rec);
        self.with_conn(|conn| {
            if live_parent(conn, &rec.key.parent_session, &rec.room)?.is_none() {
                return Ok(false);
            }
            match load_agent(conn, &rec.key)? {
                None => {
                    let wrote = write_agent(conn, &rec, true)?;
                    if wrote {
                        conn.execute(
                            "DELETE FROM bridge_agents
                             WHERE MAX(last_seen, COALESCE(finished_at, 0)) < ?1",
                            params![rec.last_seen - PRUNE_SECS],
                        )?;
                    }
                    Ok(wrote)
                }
                Some(Some(old)) => match merge(&old, &rec) {
                    Some(next) => write_agent(conn, &next, false),
                    None => Ok(false),
                },
                Some(None) => Ok(false),
            }
        })
    }

    /// Mark a child finished at `at` with an optional sanitized note. True when it changed:
    /// a finished row keeps its first finish.
    pub fn finish_agent(&self, key: &AgentKey, at: f64, note: Option<&str>) -> Result<bool> {
        check_key(key)?;
        let note = clean_text(note, MAX_FIELD_BYTES);
        self.with_conn(|conn| {
            Ok(conn.execute(
                "UPDATE bridge_agents
                 SET finished_at = ?3, last_seen = MAX(last_seen, ?3),
                     last_note = COALESCE(?4, last_note)
                 WHERE parent_session = ?1 AND agent_id = ?2 AND finished_at IS NULL",
                params![key.parent_session, key.agent_id, at, note],
            )? != 0)
        })
    }

    /// Live children and children done in the last 30 minutes. `None`: every room (`ps`).
    /// A child reads as done when its parent left, was reaped, has a dead PID or has no row,
    /// or after `STALE_SECS` with no write; the derived time is in `finished_at`. Reading
    /// never writes. Newest `last_seen` first.
    pub fn room_agents(&self, room: Option<&str>, now: f64) -> Result<Vec<AgentRecord>> {
        self.with_conn(|conn| query_agents(conn, room, now))
    }

    /// Apply the scan to raw stored records before deriving visibility, without saving rows.
    pub fn merge_scanned_agents(
        &self,
        scanned: Vec<AgentRecord>,
        now: f64,
    ) -> Result<Vec<AgentRecord>> {
        if scanned.is_empty() {
            return self.room_agents(None, now);
        }
        self.with_conn(|conn| {
            let stored = read_agent_rows(conn, None, now)?;
            let has_table = stored.is_some();
            let mut stored = stored.unwrap_or_default();
            let mut index: HashMap<_, _> = stored
                .iter()
                .enumerate()
                .map(|(i, (rec, _))| (rec.key.clone(), i))
                .collect();
            for raw in scanned {
                if check_key(&raw.key).is_err() {
                    continue;
                }
                let rec = cleaned(&raw);
                let Some(parent) = live_parent(conn, &rec.key.parent_session, &rec.room)? else {
                    continue;
                };
                if let Some(&idx) = index.get(&rec.key) {
                    if let Some(next) = merge(&stored[idx].0, &rec) {
                        stored[idx] = (next, Some(parent));
                    }
                    continue;
                }
                // A scan can revive a row too old for the visibility query's time window.
                let next = if has_table {
                    match load_agent(conn, &rec.key)? {
                        Some(Some(old)) => merge(&old, &rec).unwrap_or(old),
                        Some(None) => continue,
                        None => rec,
                    }
                } else {
                    rec
                };
                index.insert(next.key.clone(), stored.len());
                stored.push((next, Some(parent)));
            }
            stored.sort_by(|(a, _), (b, _)| {
                b.last_seen
                    .total_cmp(&a.last_seen)
                    .then_with(|| a.key.parent_session.cmp(&b.key.parent_session))
                    .then_with(|| a.key.agent_id.cmp(&b.key.agent_id))
            });
            Ok(visible_agents(stored, now))
        })
    }

    /// `(session, room)` of every `provider` session that has not left, in `room` or all
    /// rooms: the parents a scan may find children under. Read-only.
    pub(crate) fn live_parents(
        &self,
        provider: Provider,
        room: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT session, room FROM bridge_sessions
                 WHERE provider = ?1 AND left_at IS NULL AND (?2 IS NULL OR room = ?2)
                 ORDER BY session",
            )?;
            let rows = stmt
                .query_map(params![provider.as_str(), room], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }
}

/// Read-only `room_agents` for one room: no migration, no reap. A database without the
/// table, or no database file, reads as empty.
pub(crate) fn read_room_agents(db: &Path, room: &str, now: f64) -> Result<Vec<AgentRecord>> {
    if !db.exists() {
        return Ok(Vec::new());
    }
    // Canonicalize the parent so macOS's /var alias does not trip SQLITE_OPEN_NOFOLLOW.
    let parent = db
        .parent()
        .context("bridge.db has no parent")?
        .canonicalize()?;
    let name = db.file_name().context("bridge.db has no file name")?;
    let conn = Connection::open_with_flags(
        parent.join(name),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(HOOK_BUSY)?;
    let has_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bridge_agents')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(Vec::new());
    }
    query_agents(&conn, Some(room), now)
}

/// `(visible child count, newest change time bits)` for `room_fingerprint`.
pub(super) fn room_agent_sig(conn: &Connection, room: &str, now: f64) -> Result<(i64, u64)> {
    let (count, newest): (i64, f64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(MAX(MAX(last_seen, COALESCE(finished_at, 0.0))), 0.0)
         FROM bridge_agents
         WHERE room = ?1 AND MAX(last_seen, COALESCE(finished_at, 0.0)) >= ?2",
        params![room, now - VISIBLE_SECS],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((count, newest.to_bits()))
}

fn check_key(key: &AgentKey) -> Result<()> {
    if !valid_id(&key.parent_session) || !valid_id(&key.agent_id) {
        bail!("invalid subagent key");
    }
    Ok(())
}

/// The record as it may be stored: text fields sanitized, unknown shapes and ids dropped.
fn cleaned(rec: &AgentRecord) -> AgentRecord {
    let mut out = rec.clone();
    out.parent_agent = rec.parent_agent.clone().filter(|id| valid_id(id));
    out.agent_type = clean_text(rec.agent_type.as_deref(), MAX_FIELD_BYTES);
    out.description = clean_text(rec.description.as_deref(), MAX_DESCRIPTION_BYTES);
    out.model = clean_text(rec.model.as_deref(), MAX_FIELD_BYTES);
    out.last_note = clean_text(rec.last_note.as_deref(), MAX_FIELD_BYTES);
    out.shape = rec
        .shape
        .clone()
        .filter(|s| matches!(s.as_str(), "background" | "foreground"));
    out.record_path = rec
        .record_path
        .clone()
        .filter(|p| p.len() <= 4096 && !p.chars().any(char::is_control));
    out
}

fn live_parent(conn: &Connection, parent: &str, room: &str) -> Result<Option<ParentRow>> {
    let row: Option<ParentRow> = conn
        .query_row(
            "SELECT left_at, agent_pid, agent_started_at, last_seen FROM bridge_sessions
             WHERE session = ?1 AND room = ?2 AND left_at IS NULL",
            params![parent, room],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    Ok(row.filter(|&(_, pid, started, _)| pid.is_none_or(|pid| pid_alive(pid, started))))
}

fn pid_alive(pid: i64, started_at: Option<i64>) -> bool {
    u32::try_from(pid)
        .ok()
        .is_some_and(|pid| scope::is_agent_process_alive(pid, started_at))
}

/// The inner option is empty for a stored row whose provider is unknown.
fn load_agent(conn: &Connection, key: &AgentKey) -> Result<Option<Option<AgentRecord>>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM bridge_agents a WHERE a.parent_session = ?1 AND a.agent_id = ?2"
    );
    Ok(conn
        .query_row(
            &sql,
            params![key.parent_session, key.agent_id],
            row_to_agent,
        )
        .optional()?)
}

/// The row after applying `new` to `old`, or `None` when nothing material changed.
fn merge(old: &AgentRecord, new: &AgentRecord) -> Option<AgentRecord> {
    let mut next = old.clone();
    let mut changed = false;
    match (old.finished_at, new.finished_at) {
        // A finish older than the row's last write is stale: a hook event reopened the
        // child after the meta file said `finished` (a resume, until probe P3 says more).
        (None, Some(at)) if at >= old.last_seen => {
            next.finished_at = Some(at);
            changed = true;
        }
        (Some(done), None) if new.last_seen > old.last_seen.max(done) => {
            next.finished_at = None;
            changed = true;
        }
        _ => {}
    }
    if new.last_seen > old.last_seen {
        next.last_seen = new.last_seen;
        changed |= new.last_seen - old.last_seen >= TOUCH_SECS;
    }
    for (slot, value) in [
        (&mut next.parent_agent, &new.parent_agent),
        (&mut next.agent_type, &new.agent_type),
        (&mut next.description, &new.description),
        (&mut next.model, &new.model),
        (&mut next.shape, &new.shape),
        (&mut next.record_path, &new.record_path),
        (&mut next.last_note, &new.last_note),
    ] {
        if value.is_some() && *slot != *value {
            slot.clone_from(value);
            changed = true;
        }
    }
    if new.depth != old.depth {
        next.depth = new.depth;
        changed = true;
    }
    changed.then_some(next)
}

/// Insert a new row (`insert`, never over an existing one) or update every mutable column.
fn write_agent(conn: &Connection, rec: &AgentRecord, insert: bool) -> Result<bool> {
    let sql = if insert {
        "INSERT INTO bridge_agents (parent_session, agent_id, provider, room, parent_agent, depth,
             agent_type, description, model, shape, record_path, started_at, last_seen,
             finished_at, last_note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT(parent_session, agent_id) DO NOTHING"
    } else {
        "UPDATE bridge_agents
         SET provider = ?3, room = ?4, parent_agent = ?5, depth = ?6, agent_type = ?7,
             description = ?8, model = ?9, shape = ?10, record_path = ?11, started_at = ?12,
             last_seen = ?13, finished_at = ?14, last_note = ?15
         WHERE parent_session = ?1 AND agent_id = ?2"
    };
    Ok(conn.execute(
        sql,
        params![
            rec.key.parent_session,
            rec.key.agent_id,
            rec.provider.as_str(),
            rec.room,
            rec.parent_agent,
            i64::from(rec.depth),
            rec.agent_type,
            rec.description,
            rec.model,
            rec.shape,
            rec.record_path,
            rec.started_at,
            rec.last_seen,
            rec.finished_at,
            rec.last_note,
        ],
    )? != 0)
}

/// One row, or `None` for a provider this binary does not know (skipped, never an error).
fn row_to_agent(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<AgentRecord>> {
    let Some(provider) = Provider::parse(&row.get::<_, String>(2)?) else {
        return Ok(None);
    };
    Ok(Some(AgentRecord {
        key: AgentKey {
            parent_session: row.get(0)?,
            agent_id: row.get(1)?,
        },
        provider,
        room: row.get(3)?,
        parent_agent: row.get(4)?,
        depth: u32::try_from(row.get::<_, i64>(5)?).unwrap_or(1),
        agent_type: row.get(6)?,
        description: row.get(7)?,
        model: row.get(8)?,
        shape: row.get(9)?,
        record_path: row.get(10)?,
        started_at: row.get(11)?,
        last_seen: row.get(12)?,
        finished_at: row.get(13)?,
        last_note: row.get(14)?,
    }))
}

/// The parent fields `room_agents` needs: `(left_at, agent_pid, agent_started_at, last_seen)`.
type ParentRow = (Option<f64>, Option<i64>, Option<i64>, f64);
type AgentRow = (AgentRecord, Option<ParentRow>);

/// The shared read behind `room_agents` and `read_room_agents`, so their rules cannot drift.
fn query_agents(conn: &Connection, room: Option<&str>, now: f64) -> Result<Vec<AgentRecord>> {
    let rows = read_agent_rows(conn, room, now)?.unwrap_or_default();
    Ok(visible_agents(rows, now))
}

/// Raw visibility candidates. `None` means the optional table is absent.
fn read_agent_rows(
    conn: &Connection,
    room: Option<&str>,
    now: f64,
) -> Result<Option<Vec<AgentRow>>> {
    let has_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bridge_agents')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {COLUMNS}, s.session IS NOT NULL, s.left_at, s.agent_pid, s.agent_started_at,
                s.last_seen
         FROM bridge_agents a
         LEFT JOIN bridge_sessions s ON s.session = a.parent_session
         WHERE (?1 IS NULL OR a.room = ?1)
           AND MAX(a.last_seen, COALESCE(a.finished_at, 0.0)) >= ?2
         ORDER BY a.last_seen DESC, a.parent_session, a.agent_id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params![room, now - VISIBLE_SECS], |row| {
            let parent: Option<ParentRow> = if row.get::<_, bool>(15)? {
                Some((row.get(16)?, row.get(17)?, row.get(18)?, row.get(19)?))
            } else {
                None
            };
            Ok(row_to_agent(row)?.map(|rec| (rec, parent)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(rows.into_iter().flatten().collect()))
}

fn visible_agents(rows: Vec<AgentRow>, now: f64) -> Vec<AgentRecord> {
    rows.into_iter()
        .filter_map(|(mut rec, parent)| {
            if rec.finished_at.is_none() {
                rec.finished_at = derived_done(&rec, parent, now);
            }
            rec.finished_at
                .is_none_or(|at| now - at <= KEEP_DONE_SECS)
                .then_some(rec)
        })
        .collect()
}

/// When an unfinished child reads as done: its parent has no row, left, was reaped or has a
/// dead PID, or it had no write for `STALE_SECS`. Never later than `last_seen + STALE_SECS`.
fn derived_done(rec: &AgentRecord, parent: Option<ParentRow>, now: f64) -> Option<f64> {
    let stale_at = rec.last_seen + STALE_SECS;
    let gone_at = match parent {
        None => Some(rec.last_seen),
        Some((Some(left_at), ..)) => Some(left_at.max(rec.last_seen)),
        Some((None, Some(pid), started, seen)) if !pid_alive(pid, started) => {
            Some(seen.max(rec.last_seen))
        }
        Some(_) => None,
    };
    match gone_at {
        Some(at) => Some(at.min(stale_at)),
        None => (now >= stale_at).then_some(stale_at),
    }
}

#[cfg(test)]
#[path = "store_agents_tests.rs"]
mod tests;

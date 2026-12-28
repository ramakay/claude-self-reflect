//! `bridge_presence`: one row per session, for the room brief (NEWSESSION1, 10.1.3).
//!
//! - `mode`: whether a person drives the session (`interactive`) or a script does (`headless`).
//! - `briefed_at`: when the session got its one room brief. One brief per session id.
//! - `human_at`: the newest apparent interactive prompt. It locates the owner's likely window
//!   for delivery; seat elections use only separately verified input.
//!
//! The independent marker and its presence triggers are additive. The triggers also clear
//! prompt stamps written by older binaries that do not consult the marker during elections.
//! Readers that must not create it use [`read_presence`], which answers empty with no table.
use super::{BridgeStore, Connection, OptionalExtension, Result, HOOK_BUSY};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(super) const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS bridge_presence (
    session TEXT PRIMARY KEY,
    mode TEXT NOT NULL,
    briefed_at REAL,
    human_at REAL
);
-- The old human_at column contains interactive-prompt guesses from previous
-- releases. A new verified stamp is required before it may move the lead.
CREATE TABLE IF NOT EXISTS bridge_verified_human (
    session TEXT PRIMARY KEY,
    at REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS goal_briefs(
 room TEXT NOT NULL, session TEXT NOT NULL, digest TEXT NOT NULL, PRIMARY KEY(room,session));
CREATE TABLE IF NOT EXISTS bridge_independent_sessions (session TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS bridge_claude_window_modes (
    room TEXT NOT NULL,
    pid INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    independent INTEGER NOT NULL,
    PRIMARY KEY (room, pid)
);
CREATE INDEX IF NOT EXISTS bridge_claude_independent_rooms
ON bridge_claude_window_modes (room) WHERE independent = 1;
CREATE TRIGGER IF NOT EXISTS bridge_independent_clear
AFTER INSERT ON bridge_independent_sessions BEGIN
    UPDATE bridge_presence SET human_at = NULL WHERE session = NEW.session;
END;
CREATE TRIGGER IF NOT EXISTS bridge_independent_clear_verified
AFTER INSERT ON bridge_independent_sessions BEGIN
    DELETE FROM bridge_verified_human WHERE session = NEW.session;
END;
CREATE TRIGGER IF NOT EXISTS bridge_independent_no_new_human
AFTER INSERT ON bridge_presence
WHEN NEW.human_at IS NOT NULL AND EXISTS (
    SELECT 1 FROM bridge_independent_sessions WHERE session = NEW.session
) BEGIN
    UPDATE bridge_presence SET human_at = NULL WHERE session = NEW.session;
END;
CREATE TRIGGER IF NOT EXISTS bridge_independent_no_updated_human
AFTER UPDATE OF human_at ON bridge_presence
WHEN NEW.human_at IS NOT NULL AND EXISTS (
    SELECT 1 FROM bridge_independent_sessions WHERE session = NEW.session
) BEGIN
    UPDATE bridge_presence SET human_at = NULL WHERE session = NEW.session;
END;
"#;

fn has_independent_table(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'bridge_independent_sessions'
                       AND type = 'table')",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn is_independent_conn(conn: &Connection, session: &str) -> Result<bool> {
    Ok(has_independent_table(conn)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bridge_independent_sessions WHERE session = ?1)",
            [session],
            |row| row.get::<_, bool>(0),
        )?)
}

pub(in crate::bridge) fn set_independent_conn(
    conn: &Connection,
    session: &str,
    value: bool,
) -> Result<()> {
    if value {
        conn.execute(
            "INSERT OR IGNORE INTO bridge_independent_sessions (session) VALUES (?1)",
            [session],
        )?;
    } else {
        conn.execute(
            "DELETE FROM bridge_independent_sessions WHERE session = ?1",
            [session],
        )?;
    }
    Ok(())
}

/// Who drives a session: a person at a terminal, or a script (`codex exec`, `agy -p`,
/// `claude -p`). Only an interactive session takes the lead or counts as the owner's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Interactive,
    Headless,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Headless => "headless",
        }
    }

    /// An unknown word reads as headless: it never takes and never counts as the owner.
    pub fn parse(s: &str) -> Self {
        if s == "interactive" {
            Self::Interactive
        } else {
            Self::Headless
        }
    }
}

/// One `bridge_presence` row, joined to its room.
#[allow(dead_code)] // For S2's "you are here" and the CLI; no engine reader yet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Presence {
    pub session: String,
    pub mode: Mode,
    pub briefed_at: Option<f64>,
    pub human_at: Option<f64>,
}

impl BridgeStore {
    // Used only when a Claude hook has no process identity to disambiguate windows.
    pub(in crate::bridge) fn has_independent_claude_window(&self, room: &str) -> Result<bool> {
        self.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_claude_window_modes
                               WHERE room = ?1 AND independent = 1)",
                [room],
                |row| row.get(0),
            )?)
        })
    }

    pub(in crate::bridge) fn claude_window_mode(
        &self,
        room: &str,
        (pid, started_at): (u32, i64),
    ) -> Result<Option<bool>> {
        self.with_conn(|conn| {
            if self.read_only
                && !conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master
                      WHERE name = 'bridge_claude_window_modes' AND type = 'table')",
                    [],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Ok(None);
            }
            Ok(conn
                .query_row(
                    "SELECT independent FROM bridge_claude_window_modes
                     WHERE room = ?1 AND pid = ?2 AND started_at = ?3",
                    params![room, pid, started_at],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    pub(in crate::bridge) fn is_independent(&self, session: &str) -> Result<bool> {
        self.with_conn(|conn| is_independent_conn(conn, session))
    }

    pub(in crate::bridge) fn independent_in_room(
        &self,
        room: &str,
    ) -> Result<std::collections::HashSet<String>> {
        self.with_conn(|conn| {
            if !has_independent_table(conn)? {
                return Ok(Default::default());
            }
            let mut stmt = conn.prepare(
                "SELECT i.session FROM bridge_independent_sessions i
                 JOIN bridge_sessions s ON s.session = i.session WHERE s.room = ?1",
            )?;
            let sessions = stmt.query_map([room], |row| row.get(0))?;
            Ok(sessions.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Record a hook now. An apparent interactive prompt stamps `human_at` for delivery.
    /// This is not evidence of physical input. `briefed_at` is never touched here.
    pub fn note_presence(
        &self,
        session: &str,
        mode: Mode,
        human_prompt: bool,
        now: f64,
    ) -> Result<()> {
        let human = (human_prompt && mode == Mode::Interactive).then_some(now);
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_presence (session, mode, briefed_at, human_at)
                 VALUES (?1, ?2, NULL, CASE WHEN NOT EXISTS (
                    SELECT 1 FROM bridge_independent_sessions WHERE session = ?1
                 ) THEN ?3 END)
                 ON CONFLICT(session) DO UPDATE SET
                    mode = excluded.mode,
                    human_at = COALESCE(excluded.human_at, bridge_presence.human_at)",
                params![session, mode.as_str(), human],
            )?;
            Ok(())
        })
    }

    /// Explicit evidence seam for election fixtures. No current vendor hook authenticates keys.
    #[cfg(test)]
    pub(crate) fn note_verified_human(
        &self,
        session: &str,
        mode: Mode,
        human: bool,
        now: f64,
    ) -> Result<()> {
        self.note_presence(session, mode, human, now)?;
        if human && mode == Mode::Interactive {
            self.with_conn(|conn| {
                conn.execute(
                    "INSERT INTO bridge_verified_human(session, at)
                     SELECT session, human_at FROM bridge_presence WHERE session=?1 AND human_at=?2
                     ON CONFLICT(session) DO UPDATE SET at=excluded.at",
                    params![session, now],
                )?;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Whether `session` already got its room brief.
    pub fn briefed(&self, session: &str) -> Result<bool> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT briefed_at IS NOT NULL FROM bridge_presence WHERE session = ?1",
                    [session],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false))
        })
    }

    /// Stamp the brief as delivered. Call it only after the hook flushed the block. A row made
    /// here reads as headless until `note_presence` names the mode.
    pub fn mark_briefed(&self, session: &str, now: f64) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_presence (session, mode, briefed_at, human_at)
                 VALUES (?1, 'headless', ?2, NULL)
                 ON CONFLICT(session) DO UPDATE SET briefed_at = excluded.briefed_at",
                params![session, now],
            )?;
            Ok(())
        })
    }

    /// The owner's window: the session in `room` with the newest `human_at`, and when. A session
    /// that left the room does not count.
    pub fn human_window(&self, room: &str) -> Result<Option<(String, f64)>> {
        self.with_conn(|conn| Ok(conn.query_row(
            "SELECT p.session, p.human_at FROM bridge_presence p
             JOIN bridge_sessions s ON s.session=p.session
             WHERE s.room=?1 AND s.left_at IS NULL AND p.mode='interactive' AND p.human_at IS NOT NULL
             ORDER BY p.human_at DESC LIMIT 1", [room], |r| Ok((r.get(0)?, r.get(1)?))
        ).optional()?))
    }

    pub(crate) fn verified_human_window(&self, room: &str) -> Result<Option<(String, f64)>> {
        self.with_conn(|conn| verified_human_window_conn(conn, room))
    }
}

fn verified_human_window_conn(conn: &Connection, room: &str) -> Result<Option<(String, f64)>> {
    let has_verified: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='bridge_verified_human')",
        [], |row| row.get(0),
    )?;
    if !has_verified {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT p.session, v.at FROM bridge_presence p
             JOIN bridge_verified_human v ON v.session=p.session
             JOIN bridge_sessions s ON s.session = p.session
             WHERE s.room = ?1 AND s.left_at IS NULL AND p.human_at IS NOT NULL
               AND p.mode = 'interactive'
             ORDER BY v.at DESC LIMIT 1",
            [room],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )
        .optional()?)
}

/// Read every presence row of `room` without creating or migrating anything. A database with
/// no `bridge_presence` table (an older binary made it) answers empty.
#[allow(dead_code)] // For S2's "you are here" and the CLI; no engine reader yet.
pub(crate) fn read_presence(db: &Path, room: &str) -> Result<Vec<Presence>> {
    let conn = crate::bridge::reader::Reader::open(db)?;
    conn.busy_timeout(HOOK_BUSY)?;
    read_presence_conn(&conn, room)
}

/// Read every presence row of `room` using an existing connection without creating or migrating anything.
pub(crate) fn read_presence_conn(conn: &Connection, room: &str) -> Result<Vec<Presence>> {
    let has_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bridge_presence')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT p.session, p.mode, p.briefed_at, p.human_at FROM bridge_presence p
         JOIN bridge_sessions s ON s.session = p.session
         WHERE s.room = ?1
         ORDER BY p.session",
    )?;
    let rows = stmt
        .query_map([room], |r| {
            Ok(Presence {
                session: r.get(0)?,
                mode: Mode::parse(&r.get::<_, String>(1)?),
                briefed_at: r.get(2)?,
                human_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
#[path = "store_presence_tests.rs"]
mod tests;

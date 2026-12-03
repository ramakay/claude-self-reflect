//! `bridge_presence`: one row per session, for the room brief (NEWSESSION1, 10.1.3).
//!
//! - `mode`: whether a person drives the session (`interactive`) or a script does (`headless`).
//! - `briefed_at`: when the session got its one room brief. One brief per session id.
//! - `human_at`: the newest prompt a person typed in the session. The newest stamp in a room is
//!   the owner's window ("you are here").
//!
//! Additive only: `CREATE TABLE IF NOT EXISTS`, no `ALTER`. An older binary ignores the table.
//! Readers that must not create it use [`read_presence`], which answers empty with no table.
use super::{BridgeStore, Connection, OptionalExtension, Result, HOOK_BUSY};
use anyhow::Context;
use rusqlite::{params, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(super) const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS bridge_presence (
    session TEXT PRIMARY KEY,
    mode TEXT NOT NULL,
    briefed_at REAL,
    human_at REAL
);
"#;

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
    /// Record that `session` ran a hook now. A prompt a person typed (`human_prompt` in an
    /// interactive session) stamps `human_at`. `briefed_at` is never touched here.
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
                 VALUES (?1, ?2, NULL, ?3)
                 ON CONFLICT(session) DO UPDATE SET
                    mode = excluded.mode,
                    human_at = COALESCE(excluded.human_at, bridge_presence.human_at)",
                params![session, mode.as_str(), human],
            )?;
            Ok(())
        })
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
        self.with_conn(|conn| human_window_conn(conn, room))
    }
}

fn human_window_conn(conn: &Connection, room: &str) -> Result<Option<(String, f64)>> {
    Ok(conn
        .query_row(
            "SELECT p.session, p.human_at FROM bridge_presence p
             JOIN bridge_sessions s ON s.session = p.session
             WHERE s.room = ?1 AND s.left_at IS NULL AND p.human_at IS NOT NULL
               AND p.mode = 'interactive'
             ORDER BY p.human_at DESC LIMIT 1",
            [room],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )
        .optional()?)
}

/// Read every presence row of `room` without creating or migrating anything. A database with
/// no `bridge_presence` table (an older binary made it) answers empty.
#[allow(dead_code)] // For S2's "you are here" and the CLI; no engine reader yet.
pub(crate) fn read_presence(db: &Path, room: &str) -> Result<Vec<Presence>> {
    // Canonicalize the parent so macOS's /var alias does not trip SQLITE_OPEN_NOFOLLOW.
    let parent = db
        .parent()
        .context("bridge.db has no parent")?
        .canonicalize()?;
    let conn = Connection::open_with_flags(
        parent.join(super::DB_FILE),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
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

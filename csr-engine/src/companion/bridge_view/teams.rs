//! Teams on the Bridge page (T1.3). A team is one open bridge task, the session that assigned
//! it (its lead) and the sessions bound to it. The page groups node blocks under the task's
//! title; a node bound to no open task sits under `Other`. A subagent follows its parent
//! session, so it is in its lead's team by construction.
//!
//! Source: `bridge_runs`, `bridge_run_items` and `bridge_participants` in `bridge.db`, read-only
//! and off the draw path. A task is open until a session other than its sender answers or
//! ends a turn on it, and for at most `OPEN_WINDOW_SECS` after it was sent.

use std::path::Path;

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use super::{BridgeNode, BridgeSnapshot};

/// Teams drawn on the page.
const MAX_TEAMS: usize = 4;
/// A task older than this is not an open team, however quiet its thread.
const OPEN_WINDOW_SECS: f64 = 12. * 3600.;
/// The task title is cut to this many characters.
const TITLE_CHARS: usize = 56;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeTeam {
    /// The first task item's summary.
    pub title: String,
    /// The session that assigned the task.
    pub lead: String,
    /// Every session bound to the task, the lead included.
    pub members: Vec<String>,
}

/// The room's open teams, newest task first. A missing database or table reads as no teams.
pub(crate) fn load(db: &Path, room: &str, now: f64) -> Vec<BridgeTeam> {
    read(db, room, now).unwrap_or_default()
}

fn read(db: &Path, room: &str, now: f64) -> rusqlite::Result<Vec<BridgeTeam>> {
    if !db.exists() {
        return Ok(Vec::new());
    }
    // Canonicalize the parent so macOS's /var alias does not trip SQLITE_OPEN_NOFOLLOW.
    let (Some(parent), Some(name)) = (
        db.parent().and_then(|p| p.canonicalize().ok()),
        db.file_name(),
    ) else {
        return Ok(Vec::new());
    };
    let conn = Connection::open_with_flags(
        parent.join(name),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(crate::bridge::store::HOOK_BUSY)?;
    let mut tasks = conn.prepare(
        "SELECT r.run, t.summary, t.sender
         FROM bridge_runs r
         JOIN bridge_run_items t ON t.run = r.run AND t.kind = 'task'
         WHERE r.room = ?1 AND t.at >= ?2
           AND t.seq = (SELECT MIN(seq) FROM bridge_run_items WHERE run = r.run AND kind = 'task')
           AND NOT EXISTS (SELECT 1 FROM bridge_run_items d
                           WHERE d.run = r.run AND d.kind IN ('answer', 'turn')
                             AND d.seq > t.seq AND d.sender <> t.sender)
         ORDER BY t.at DESC LIMIT ?3",
    )?;
    let rows = tasks
        .query_map(
            params![room, now - OPEN_WINDOW_SECS, MAX_TEAMS as i64],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut members = conn.prepare(
        "SELECT DISTINCT session FROM bridge_participants WHERE run = ?1 ORDER BY first_seen, session",
    )?;
    let mut teams = Vec::new();
    for (run, summary, lead) in rows {
        let mut sessions = members
            .query_map([&run], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !sessions.contains(&lead) {
            sessions.insert(0, lead.clone());
        }
        teams.push(BridgeTeam {
            title: cut(&summary),
            lead,
            members: sessions,
        });
    }
    Ok(teams)
}

fn cut(summary: &str) -> String {
    let one_line = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= TITLE_CHARS {
        return one_line;
    }
    let head: String = one_line.chars().take(TITLE_CHARS - 1).collect();
    format!("{}…", head.trim_end())
}

fn bare(session: &str) -> &str {
    crate::companion::paths::vendor_session(session).map_or(session, |(_, id)| id)
}

/// The index of the team a node belongs to: the first team holding one of its sessions.
pub(crate) fn team_of(b: &BridgeSnapshot, node: &BridgeNode) -> Option<usize> {
    b.card.teams.iter().position(|team| {
        node.sessions
            .iter()
            .any(|s| team.members.iter().any(|m| bare(m) == bare(s)))
    })
}

/// `Build the pane · led by Claude Code (Opus)`: the team's title and its lead's name.
pub(crate) fn heading(b: &BridgeSnapshot, team: usize) -> String {
    let team = &b.card.teams[team];
    let lead = b
        .card
        .nodes
        .iter()
        .find(|n| n.sessions.iter().any(|s| bare(s) == bare(&team.lead)))
        .map(|n| {
            if n.name.is_empty() {
                n.harness.clone()
            } else {
                n.name.clone()
            }
        })
        .unwrap_or_else(|| team.lead.chars().take(8).collect());
    format!("{} · led by {lead}", team.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milestone_t1_3_titles_are_one_line_and_cut() {
        assert_eq!(cut("Build   the\npane"), "Build the pane");
        let long = "x".repeat(200);
        let title = cut(&long);
        assert_eq!(title.chars().count(), TITLE_CHARS);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn milestone_t1_3_no_database_reads_as_no_teams() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(&dir.path().join("bridge.db"), "r_x", 0.).is_empty());
    }
}

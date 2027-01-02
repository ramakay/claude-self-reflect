//! Durable per-session Codex pane bindings (`bridge_codex_pane_bindings`).
//!
//! A Codex TUI on the shared app-server daemon runs hooks without a tty or
//! `HERDR_*` environment variables. To bind session S to a herdr pane without
//! guessing from working directories, CSR uses a whitelist: it binds S only when
//! herdr itself reports a single pane across all sockets whose `agent` is codex
//! and whose `agent_session` has `agent` codex, `source` `"herdr:codex"`,
//! `kind` `"id"`, and `value == S`. Both `prompt-submit` and `stop` call this
//! binder (on a new session's first turn, herdr usually reports `agent_session`
//! only after turn start, so `stop` captures it).
//!
//! On the herdr wake path, `wake_addressed` matches ONLY: same socket, `pane_id`,
//! `terminal_id`, `agent_session` (including `source == "herdr:codex"` and
//! `value == S`), idle and unfocused state, no second pane reporting S
//! (`ambiguous_target`), a second read (`agent get`), and a fresh re-read of
//! the binding row before sending. `cwd` and `terminal_title` are still stored
//! in `bridge_codex_pane_bindings` for diagnosis only and decide nothing at
//! bind or wake time.
//!
//! Known limits:
//! - (a) Herdr's Codex hook reports the session id only when it runs with the
//!   pane's environment; a Codex whose hooks run in a daemon without it is never
//!   bound, so its bound-pane wake is refused (fail closed).
//! - (b) A new Codex session has no binding until herdr has reported its id,
//!   usually by the end of its first turn.
//! - (c) A Codex session running outside herdr (e.g. Warp, iTerm, Terminal) is
//!   never bound.
//! - (d) The kill switch `CSR_NO_CODEX_PANE_BINDING=1` is read from the process
//!   environment, so a daemon-hosted Codex hook sees it only after the daemon
//!   restarts with that variable set.
//!
//! If herdr itself ever reported a wrong session id on a pane, that pane would
//! receive only the fixed pointer prompt (`CSR bridge item <id> is pending. Pull
//! it by ID.` or `Pull it by ID and answer the sender.`), with no item body and no tool grant.

use super::store::BridgeStore;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::PathBuf;

pub(crate) const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS bridge_codex_pane_bindings (
    session TEXT PRIMARY KEY,
    socket TEXT NOT NULL,
    pane_id TEXT NOT NULL,
    terminal_id TEXT NOT NULL,
    terminal_title TEXT NOT NULL,
    cwd TEXT NOT NULL,
    bound_at REAL NOT NULL,
    UNIQUE (socket, pane_id)
);
"#;

/// Durable record mapping a Codex session to the herdr pane it ran a turn in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CodexPaneBinding {
    pub session: String,
    pub socket: PathBuf,
    pub pane_id: String,
    pub terminal_id: String,
    pub terminal_title: String,
    pub cwd: String,
    pub bound_at: f64,
}

/// Create `bridge_codex_pane_bindings` if it does not yet exist.
pub(crate) fn ensure_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

fn has_table(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bridge_codex_pane_bindings')",
        [],
        |row| row.get(0),
    )?)
}

/// Bind `binding.session` to `(binding.socket, binding.pane_id)`.
///
/// One pane has at most one binding: a newer binding removes any older session
/// bound to the same `(socket, pane_id)`, while an older out-of-order hook
/// (`binding.bound_at < existing.bound_at`) is ignored.
pub(crate) fn bind(db: &BridgeStore, binding: &CodexPaneBinding) -> Result<bool> {
    let socket = binding.socket.to_string_lossy();
    db.with_conn(|conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(String, f64)> = tx
            .query_row(
                "SELECT session, bound_at FROM bridge_codex_pane_bindings
                 WHERE socket = ?1 AND pane_id = ?2",
                params![socket.as_ref(), binding.pane_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((other_session, other_bound_at)) = existing {
            if other_session != binding.session && other_bound_at > binding.bound_at {
                tx.commit()?;
                return Ok(false);
            }
        }
        tx.execute(
            "DELETE FROM bridge_codex_pane_bindings
             WHERE socket = ?1 AND pane_id = ?2 AND session != ?3",
            params![socket.as_ref(), binding.pane_id, binding.session],
        )?;
        tx.execute(
            "INSERT INTO bridge_codex_pane_bindings (
                 session, socket, pane_id, terminal_id, terminal_title, cwd, bound_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(session) DO UPDATE SET
                 socket = excluded.socket,
                 pane_id = excluded.pane_id,
                 terminal_id = excluded.terminal_id,
                 terminal_title = excluded.terminal_title,
                 cwd = excluded.cwd,
                 bound_at = excluded.bound_at",
            params![
                binding.session,
                socket.as_ref(),
                binding.pane_id,
                binding.terminal_id,
                binding.terminal_title,
                binding.cwd,
                binding.bound_at,
            ],
        )?;
        tx.commit()?;
        Ok(true)
    })
}

/// Fetch the current pane binding for `session`, if any.
pub(crate) fn get(db: &BridgeStore, session: &str) -> Result<Option<CodexPaneBinding>> {
    db.with_conn(|conn| {
        if !has_table(conn)? {
            return Ok(None);
        }
        Ok(conn
            .query_row(
                "SELECT session, socket, pane_id, terminal_id, terminal_title, cwd, bound_at
                 FROM bridge_codex_pane_bindings WHERE session = ?1",
                [session],
                |row| {
                    Ok(CodexPaneBinding {
                        session: row.get(0)?,
                        socket: PathBuf::from(row.get::<_, String>(1)?),
                        pane_id: row.get(2)?,
                        terminal_id: row.get(3)?,
                        terminal_title: row.get(4)?,
                        cwd: row.get(5)?,
                        bound_at: row.get(6)?,
                    })
                },
            )
            .optional()?)
    })
}

/// Remove any pane binding held by `session` using an open SQLite connection/transaction.
/// Respects `CSR_NO_CODEX_PANE_BINDING=1` (no delete).
pub(crate) fn unbind_conn(conn: &Connection, session: &str) -> Result<()> {
    if std::env::var("CSR_NO_CODEX_PANE_BINDING").as_deref() == Ok("1") {
        return Ok(());
    }
    if has_table(conn)? {
        conn.execute(
            "DELETE FROM bridge_codex_pane_bindings WHERE session = ?1",
            [session],
        )?;
    }
    Ok(())
}

fn is_title_spinner_glyph(ch: char) -> bool {
    ('\u{2800}'..='\u{28FF}').contains(&ch)
        || matches!(
            ch,
            '✳' | '✶'
                | '✢'
                | '✽'
                | '✻'
                | '·'
                | '•'
                | '●'
                | '○'
                | '✓'
                | '✔'
                | '⏳'
                | '⌛'
                | '▶'
                | '▸'
        )
}

fn strip_ansi_and_controls(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Strip ANSI/OSC escapes, control characters, and leading TUI status/braille
/// spinner prefixes from a herdr `terminal_title` so a working-turn title matches
/// the subsequent idle title.
pub(crate) fn strip_terminal_title(raw: &str) -> String {
    let clean = strip_ansi_and_controls(raw);
    let mut rest = clean.trim();
    while let Some(first) = rest.chars().next() {
        if !is_title_spinner_glyph(first) {
            break;
        }
        let after = &rest[first.len_utf8()..];
        if !after.is_empty() && !after.starts_with(char::is_whitespace) {
            break;
        }
        rest = after.trim_start();
    }
    rest.trim().to_owned()
}

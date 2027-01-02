use super::{
    clear_addressed_signal, clear_enrolled_marker, replay, scope, touch_addressed_signal,
    touch_enrolled_marker, BridgeStore, Origin, SessionRecord,
};
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

/// Explicit join helper (`csr-engine companion bridge join`).
pub fn explicit_join(
    store: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
) -> Result<()> {
    explicit_join_with_mode(store, room, origin, agent, now, None)
}

pub(in crate::bridge) fn explicit_join_with_mode(
    store: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
    independent: Option<bool>,
) -> Result<()> {
    if origin.session.trim().is_empty() {
        return Err(anyhow!("session id cannot be empty"));
    }
    let enrolled = store.upsert_session_with_binding(
        &SessionRecord {
            session: origin.session.clone(),
            provider: origin.provider,
            room: room.to_string(),
            worktree: origin.worktree.clone(),
            agent_pid: agent.map(|(pid, _)| pid),
            agent_started_at: agent.map(|(_, started)| started),
            last_seen: now,
            muted_until: None,
            left_at: None,
        },
        true,
        false,
        None,
        independent,
    )?;
    anyhow::ensure!(enrolled, "The bridge could not enroll this session.");
    Ok(())
}

pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bridge_session_opt_outs (session TEXT PRIMARY KEY)",
    )?;
    const HAS_PARENT_ROOT: &str =
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_sessions') WHERE name='parent_root')";
    if !conn.query_row(HAS_PARENT_ROOT, [], |row| row.get::<_, bool>(0))? {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(HAS_PARENT_ROOT, [], |row| row.get::<_, bool>(0))? {
            tx.execute_batch("ALTER TABLE bridge_sessions ADD COLUMN parent_root TEXT")?;
        }
        tx.commit()?;
    }
    // A heartbeat cannot establish when an already enrolled session joined. Older rows keep NULL.
    const HAS_JOINED_AT: &str =
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_sessions') WHERE name='joined_at')";
    if !conn.query_row(HAS_JOINED_AT, [], |row| row.get::<_, bool>(0))? {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(HAS_JOINED_AT, [], |row| row.get::<_, bool>(0))? {
            tx.execute_batch("ALTER TABLE bridge_sessions ADD COLUMN joined_at REAL")?;
        }
        tx.commit()?;
    }
    Ok(())
}

impl BridgeStore {
    /// Persist an explicit leave even if the session has never enrolled.
    pub fn mark_session_left(&self, session: &str, now: f64) -> Result<()> {
        anyhow::ensure!(!session.trim().is_empty(), "session id cannot be empty");
        let bare = session
            .split_once(':')
            .filter(|(prefix, id)| {
                super::super::item::Provider::parse(prefix).is_some() && !id.trim().is_empty()
            })
            .map(|(_, id)| id);
        let ids = std::iter::once(session).chain(bare);
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for session in ids.clone() {
                tx.execute(
                    "UPDATE bridge_sessions SET left_at = ?2, reaped = 0 WHERE session = ?1",
                    params![session, now],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO bridge_session_opt_outs (session) VALUES (?1)",
                    [session],
                )?;
                tx.execute(
                    "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                     WHERE recipient = ?1 AND state != 'acked'",
                    params![session, now],
                )?;
                replay::discard(&tx, session, now)?;
                tx.execute(
                    "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                     WHERE state = 'pending'
                       AND item_id IN (
                           SELECT id FROM bridge_items WHERE origin_session = ?1 AND kind = 'context_state'
                       )",
                    params![session, now],
                )?;
                super::super::pane_binding::unbind_conn(&tx, session)?;
            }
            tx.commit()?;
            Ok(())
        })?;
        if let Some(keep) = self.path.parent() {
            for session in ids {
                clear_addressed_signal(keep, session);
                clear_enrolled_marker(keep, session);
            }
        }
        Ok(())
    }

    pub(in crate::bridge) fn opted_out_before_enrollment(&self, session: &str) -> bool {
        // Read-only lookup can open older schemas that predate opt-outs.
        self.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM bridge_session_opt_outs WHERE session = ?1)",
                [session],
                |row| row.get(0),
            )?)
        })
        .unwrap_or(false)
    }

    /// Return whether this join enrolled or refreshed the session.
    pub fn upsert_session(&self, rec: &SessionRecord, explicit_join: bool) -> Result<bool> {
        self.upsert_session_with_binding(rec, explicit_join, false, None, None)
    }

    /// Claim from the verified root Codex MCP request path. A shared process can
    /// outlive SessionEnd, so fresh evidence can also reopen its exact root row.
    pub(in crate::bridge) fn claim_mcp_session(&self, rec: &SessionRecord) -> Result<bool> {
        self.upsert_session_with_binding(rec, false, true, None, None)
    }

    pub(super) fn upsert_session_with_binding(
        &self,
        rec: &SessionRecord,
        explicit_join: bool,
        mcp_claim: bool,
        parent_root: Option<&str>,
        independent: Option<bool>,
    ) -> Result<bool> {
        let live = rec
            .agent_pid
            .is_some_and(|pid| scope::is_agent_process_alive(pid, rec.agent_started_at));
        if mcp_claim && !live {
            return Ok(false);
        }
        let upsert = |conn: &Connection| -> Result<bool> {
            Ok(conn.execute(
                "INSERT INTO bridge_sessions
                    (session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at, parent_root, joined_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?12, ?7
                 WHERE ?9 OR NOT EXISTS (SELECT 1 FROM bridge_session_opt_outs WHERE session = ?1)
                 ON CONFLICT(session) DO UPDATE SET
                    provider = excluded.provider,
                    room = excluded.room,
                    worktree = excluded.worktree,
                    joined_at = CASE WHEN bridge_sessions.left_at IS NOT NULL OR bridge_sessions.room != excluded.room
                                    THEN excluded.joined_at ELSE bridge_sessions.joined_at END,
                    parent_root = excluded.parent_root,
                    agent_pid = COALESCE(excluded.agent_pid, bridge_sessions.agent_pid),
                    agent_started_at = COALESCE(excluded.agent_started_at, bridge_sessions.agent_started_at),
                    last_seen = excluded.last_seen, left_at = NULL, reaped = 0
                 WHERE (bridge_sessions.provider = excluded.provider OR NOT EXISTS
                     (SELECT 1 FROM bridge_independent_sessions WHERE session = ?1))
                   AND CASE WHEN ?11 THEN
                     bridge_sessions.provider = excluded.provider AND (
                         (bridge_sessions.left_at IS NULL AND (bridge_sessions.agent_pid IS NULL OR (bridge_sessions.agent_pid = excluded.agent_pid AND bridge_sessions.agent_started_at = excluded.agent_started_at)))
                         OR (bridge_sessions.reaped = 1 AND (bridge_sessions.agent_pid IS NOT excluded.agent_pid OR bridge_sessions.agent_started_at IS NOT excluded.agent_started_at))
                         OR (bridge_sessions.provider = 'codex' AND bridge_sessions.reaped = 1
                             AND bridge_sessions.agent_pid = excluded.agent_pid
                             AND bridge_sessions.agent_started_at = excluded.agent_started_at
                             AND bridge_sessions.room = excluded.room
                             AND bridge_sessions.worktree = excluded.worktree
                             AND bridge_sessions.parent_root IS NULL
                             AND excluded.last_seen > bridge_sessions.last_seen
                             AND excluded.last_seen > bridge_sessions.left_at)
                     )
                 ELSE ?9 OR bridge_sessions.left_at IS NULL OR (bridge_sessions.reaped AND ?10 AND (excluded.agent_pid IS NOT bridge_sessions.agent_pid OR excluded.agent_started_at IS NOT bridge_sessions.agent_started_at))
                 END",
                params![
                    rec.session, rec.provider.as_str(), rec.room, rec.worktree,
                    rec.agent_pid.map(i64::from), rec.agent_started_at, rec.last_seen,
                    rec.muted_until, explicit_join, live, mcp_claim, parent_root,
                ],
            )? != 0)
        };
        let (changed, replayed) = self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if independent.is_some() {
                let conflicting_binding = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_sessions
                                   WHERE session = ?1 AND (provider != ?2 OR room != ?3))",
                    params![rec.session, rec.provider.as_str(), rec.room],
                    |row| row.get::<_, bool>(0),
                )?;
                anyhow::ensure!(
                    !conflicting_binding,
                    "Session belongs to a different provider or room."
                );
            }
            if independent == Some(true) && !explicit_join {
                let previous: Option<(Option<u32>, Option<i64>)> = tx.query_row(
                    "SELECT agent_pid, agent_started_at FROM bridge_sessions WHERE session = ?1",
                    [&rec.session],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                ).optional()?;
                anyhow::ensure!(
                    !previous.and_then(|(pid, started)| pid.zip(started)).is_some_and(|bound| {
                        Some(bound) != rec.agent_pid.zip(rec.agent_started_at)
                            && scope::is_agent_process_alive(bound.0, Some(bound.1))
                    }),
                    "The hook session is bound to a different live bridge host."
                );
            }
            let prior = replay::before_return(&tx, &rec.session, rec.last_seen)?;
            let changed = upsert(&tx)?;
            if let Some(value) = independent.filter(|_| changed) {
                super::set_independent_conn(&tx, &rec.session, value)?;
                if rec.provider == super::super::item::Provider::Claude {
                    if let Some((pid, started_at)) = rec.agent_pid.zip(rec.agent_started_at) {
                        tx.execute(
                            "INSERT INTO bridge_claude_window_modes (room, pid, started_at, independent)
                             VALUES (?1, ?2, ?3, ?4)
                             ON CONFLICT(room, pid) DO UPDATE SET
                                started_at = excluded.started_at, independent = excluded.independent",
                            params![rec.room, pid, started_at, value],
                        )?;
                    }
                }
            }
            let replayed = changed
                && replay::restore(
                    &tx,
                    prior.as_ref(),
                    &rec.session,
                    rec.provider.as_str(),
                    &rec.room,
                    rec.last_seen,
                )?;
            if explicit_join {
                tx.execute(
                    "DELETE FROM bridge_session_opt_outs WHERE session = ?1",
                    [&rec.session],
                )?;
            }
            tx.commit()?;
            Ok((changed, replayed))
        })?;
        self.signal_replay(&rec.session, replayed);
        if changed {
            if let Some(keep) = self.path.parent() {
                touch_enrolled_marker(keep, &rec.session);
            }
        }
        Ok(changed)
    }

    pub(in crate::bridge) fn signal_replay(&self, session: &str, replayed: bool) {
        if replayed {
            if let Some(keep) = self.path.parent() {
                touch_addressed_signal(keep, session);
            }
        }
    }

    /// Only hook enrollment through a parent sets this on a session row.
    pub(in crate::bridge) fn inherited_room_root(
        &self,
        row: &SessionRecord,
    ) -> Result<Option<String>> {
        self.with_conn(|conn| {
            let root = conn
                .query_row(
                    "SELECT parent_root FROM bridge_sessions
                     WHERE session = ?1 AND room = ?2 AND worktree = ?3 AND left_at IS NULL
                       AND agent_pid IS ?4 AND agent_started_at IS ?5",
                    params![
                        row.session,
                        row.room,
                        row.worktree,
                        row.agent_pid.map(i64::from),
                        row.agent_started_at
                    ],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?;
            Ok(root.flatten())
        })
    }
}

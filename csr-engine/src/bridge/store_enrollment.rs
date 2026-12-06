use super::{scope, touch_enrolled_marker, BridgeStore, SessionRecord};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
    const HAS_PARENT_ROOT: &str =
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_sessions') WHERE name='parent_root')";
    if !conn.query_row(HAS_PARENT_ROOT, [], |row| row.get::<_, bool>(0))? {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(HAS_PARENT_ROOT, [], |row| row.get::<_, bool>(0))? {
            tx.execute_batch("ALTER TABLE bridge_sessions ADD COLUMN parent_root TEXT")?;
        }
        tx.commit()?;
    }
    Ok(())
}

impl BridgeStore {
    /// Return whether this join enrolled or refreshed the session.
    pub fn upsert_session(&self, rec: &SessionRecord, explicit_join: bool) -> Result<bool> {
        self.upsert_session_with_binding(rec, explicit_join, false, None)
    }

    /// An MCP first call may claim a fresh, PID-less, or reaped-by-other-PID row.
    pub(in crate::bridge) fn claim_mcp_session(&self, rec: &SessionRecord) -> Result<bool> {
        self.upsert_session_with_binding(rec, false, true, None)
    }

    pub(super) fn upsert_session_with_binding(
        &self,
        rec: &SessionRecord,
        explicit_join: bool,
        mcp_claim: bool,
        parent_root: Option<&str>,
    ) -> Result<bool> {
        let live = rec
            .agent_pid
            .is_some_and(|pid| scope::is_agent_process_alive(pid, rec.agent_started_at));
        if mcp_claim && !live {
            return Ok(false);
        }
        let changed = self.with_conn(|conn| {
            Ok(conn.execute(
                "INSERT INTO bridge_sessions
                    (session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at, parent_root)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?12)
                 ON CONFLICT(session) DO UPDATE SET
                    provider = excluded.provider,
                    room = excluded.room,
                    worktree = excluded.worktree,
                    parent_root = excluded.parent_root,
                    agent_pid = COALESCE(excluded.agent_pid, bridge_sessions.agent_pid),
                    agent_started_at = COALESCE(excluded.agent_started_at, bridge_sessions.agent_started_at),
                    last_seen = excluded.last_seen, left_at = NULL, reaped = 0
                 WHERE CASE WHEN ?11 THEN
                     bridge_sessions.provider = excluded.provider AND (
                         (bridge_sessions.left_at IS NULL AND (bridge_sessions.agent_pid IS NULL OR (bridge_sessions.agent_pid = excluded.agent_pid AND bridge_sessions.agent_started_at = excluded.agent_started_at)))
                         OR (bridge_sessions.reaped = 1 AND (bridge_sessions.agent_pid IS NOT excluded.agent_pid OR bridge_sessions.agent_started_at IS NOT excluded.agent_started_at))
                     )
                 ELSE ?9 OR bridge_sessions.left_at IS NULL OR (bridge_sessions.reaped AND ?10 AND (excluded.agent_pid IS NOT bridge_sessions.agent_pid OR excluded.agent_started_at IS NOT bridge_sessions.agent_started_at))
                 END",
                params![
                    rec.session, rec.provider.as_str(), rec.room, rec.worktree,
                    rec.agent_pid.map(i64::from), rec.agent_started_at, rec.last_seen,
                    rec.muted_until, explicit_join, live, mcp_claim, parent_root,
                ],
            )? != 0)
        })?;
        if changed {
            if let Some(keep) = self.path.parent() {
                touch_enrolled_marker(keep, &rec.session);
            }
        }
        Ok(changed)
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

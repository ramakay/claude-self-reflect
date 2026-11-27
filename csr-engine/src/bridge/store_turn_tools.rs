use rusqlite::params;

use super::{sanitize_summary, BridgeStore, OptionalExtension, Result};

pub(super) const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS bridge_turn_tool_calls (
    id INTEGER PRIMARY KEY,
    turn_id INTEGER NOT NULL REFERENCES bridge_turns(id) ON DELETE CASCADE,
    call_id TEXT NOT NULL,
    name TEXT NOT NULL,
    started_at REAL NOT NULL,
    finished INTEGER NOT NULL DEFAULT 0,
    UNIQUE(turn_id, call_id)
);
";

impl BridgeStore {
    /// Observe a request (with a tool name) or the result of that request (without a name).
    /// Completed call IDs stay with the turn so replay cannot reopen them.
    pub(crate) fn record_codex_tool(
        &self,
        room: &str,
        session: &str,
        key: Option<&str>,
        call_id: &str,
        name: Option<&str>,
        at: f64,
    ) -> Result<()> {
        let name = match name {
            Some(name) => Some(sanitize_summary(name)?.0),
            None => None,
        };
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let turn_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM bridge_turns
                     WHERE room = ?1 AND session = ?2 AND provider = 'codex'
                       AND ended_at IS NULL AND started_at <= ?4
                       AND (?3 IS NULL OR key = ?3)
                     ORDER BY started_at DESC, id DESC LIMIT 1",
                    params![room, session, key, at],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(turn_id) = turn_id {
                let changed = if let Some(name) = name {
                    tx.execute(
                        "INSERT INTO bridge_turn_tool_calls (turn_id, call_id, name, started_at)
                         VALUES (?1, ?2, ?3, ?4) ON CONFLICT(turn_id, call_id) DO NOTHING",
                        params![turn_id, call_id, name, at],
                    )?
                } else {
                    tx.execute(
                        "UPDATE bridge_turn_tool_calls SET finished = 1
                         WHERE turn_id = ?1 AND call_id = ?2 AND finished = 0",
                        params![turn_id, call_id],
                    )?
                };
                if changed > 0 {
                    let running: Option<String> = tx
                        .query_row(
                            "SELECT name FROM bridge_turn_tool_calls
                             WHERE turn_id = ?1 AND finished = 0
                             ORDER BY started_at DESC, id DESC LIMIT 1",
                            [turn_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    tx.execute(
                        "UPDATE bridge_turns
                         SET running_tool = ?2, updated_at = MAX(updated_at, ?3),
                             revision = revision + 1
                         WHERE id = ?1 AND running_tool IS NOT ?2",
                        params![turn_id, running, at],
                    )?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }
}

//! The status-intent pool read: the newest report chunks of given sessions.
//!
//! A status question ("current state of X, what is left") asks for the newest
//! report on X. The first stage ranks by relevance, so the newest report of a
//! matched session can sit outside the candidate window. This reads it straight
//! from the table: one indexed query, only for status questions.

use anyhow::Result;
use rusqlite::Connection;

/// At most `per_session` newest chunks of each session in `conversation_ids`
/// whose stored author is the user or the assistant (tool output never is a
/// report) and which carry at least `min_hits` of the lower-cased `stems`.
/// The subject filter is in the query because the newest chunks of a long
/// session are usually about something else. Rows come back grouped by
/// session, newest first: `(chunk_id, conversation_id, timestamp)`. Empty
/// input, or an empty stem list, reads nothing.
pub fn newest_report_chunks(
    conn: &Connection,
    conversation_ids: &[String],
    per_session: usize,
    stems: &[String],
    min_hits: usize,
) -> Result<Vec<(String, String, String)>> {
    if conversation_ids.is_empty() || per_session == 0 || stems.is_empty() {
        return Ok(Vec::new());
    }
    let sessions = vec!["?"; conversation_ids.len()].join(",");
    let hits = stems
        .iter()
        .map(|_| "(instr(lower(c.content), ?) > 0)")
        .collect::<Vec<_>>()
        .join(" + ");
    let sql = format!(
        "SELECT id, conversation_id, timestamp FROM (
             SELECT c.id AS id, c.conversation_id AS conversation_id,
                    c.timestamp AS timestamp,
                    ROW_NUMBER() OVER (
                        PARTITION BY c.conversation_id
                        ORDER BY c.timestamp DESC, c.seq DESC, c.id DESC
                    ) AS rank
               FROM chunks c
               JOIN chunk_provenance p ON p.chunk_id = c.id
              WHERE c.conversation_id IN ({sessions})
                AND p.author IN ('user', 'assistant')
                AND ({hits}) >= ?
         )
         WHERE rank <= ?
         ORDER BY conversation_id, timestamp DESC, id DESC"
    );
    let mut params: Vec<rusqlite::types::Value> = conversation_ids
        .iter()
        .map(|id| rusqlite::types::Value::Text(id.clone()))
        .collect();
    params.extend(
        stems
            .iter()
            .map(|stem| rusqlite::types::Value::Text(stem.to_lowercase())),
    );
    params.push(rusqlite::types::Value::Integer(
        i64::try_from(min_hits).unwrap_or(i64::MAX),
    ));
    params.push(rusqlite::types::Value::Integer(
        i64::try_from(per_session).unwrap_or(i64::MAX),
    ));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

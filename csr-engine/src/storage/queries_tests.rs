use super::*;
use crate::storage::migrations;

fn mem() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    migrations::run(&conn).unwrap();
    conn
}

fn test_chunk(id: &str, content: &str) -> ConversationChunk {
    ConversationChunk {
        id: id.into(),
        conversation_id: "conv-fts".into(),
        project_name: "project-fts".into(),
        timestamp: "2026-08-12T00:00:00Z".into(),
        content: content.into(),
        message_count: 1,
        summary: None,
        author: Speaker::ToolResult,
        seq: 0,
        is_sidechain: false,
    }
}

/// The original grouped join, with one deterministic path per conversation,
/// is the oracle for the streaming-aggregate form.
const UNENRICHED_ORACLE: &str = "SELECT c.conversation_id, MIN(i.file_path)
         FROM chunks c
         JOIN import_state i ON i.conversation_id = c.conversation_id
         LEFT JOIN enrichment_state e
             ON e.conversation_id = c.conversation_id AND e.enrichment_type = ?1
         WHERE e.status IS NULL OR e.status IN ('failed', 'pending')
         GROUP BY c.conversation_id
         ORDER BY MAX(c.timestamp) DESC
         LIMIT ?2";

/// The single query `first_chunk_prefixes` used to run: a correlated
/// subquery per chunk. It is the oracle for the per-conversation form.
fn first_chunk_prefixes_oracle(
    conn: &Connection,
    conversations: &[String],
    prefix_chars: usize,
) -> Vec<(String, String)> {
    let sql = format!(
        "SELECT c.conversation_id, substr(c.content, 1, ?)
             FROM chunks c
             WHERE c.conversation_id IN ({})
               AND c.id = (
                   SELECT f.id FROM chunks f
                   WHERE f.conversation_id = c.conversation_id
                   ORDER BY f.seq IS NULL, f.seq, f.rowid
                   LIMIT 1
               )",
        string_placeholders(conversations.len())
    );
    let prefix_chars = prefix_chars as i64;
    let mut params: Vec<&dyn rusqlite::ToSql> = vec![&prefix_chars];
    params.extend(conversations.iter().map(|id| id as &dyn rusqlite::ToSql));
    let mut stmt = conn.prepare(&sql).unwrap();
    let rows = stmt
        .query_map(params.as_slice(), |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    let mut out: Vec<(String, String)> = rows.map(|r| r.unwrap()).collect();
    out.sort();
    out
}

#[path = "queries_tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "queries_tests/recent_tests.rs"]
mod recent_tests;

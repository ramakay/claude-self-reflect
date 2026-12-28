//! Receipt-backed authorship for the bounded passage candidate pool.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::Connection;

use super::Storage;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChunkRole {
    Assistant,
    User,
    Tool,
    Unknown,
    Mixed,
}

const UNKNOWN: u8 = 1;
const ASSISTANT: u8 = 2;
const USER: u8 = 4;
const TOOL: u8 = 8;
const INVALID: u8 = 16;

/// A chunk may contain multiple speakers. A broken conversation binding
/// invalidates all its receipts, including any otherwise valid assistant spans.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RoleEvidence(u8);

impl RoleEvidence {
    pub(crate) fn role(self) -> ChunkRole {
        if self.0 & INVALID != 0 {
            return ChunkRole::Unknown;
        }
        match self.0 {
            0 | UNKNOWN => ChunkRole::Unknown,
            ASSISTANT => ChunkRole::Assistant,
            USER => ChunkRole::User,
            TOOL => ChunkRole::Tool,
            _ => ChunkRole::Mixed,
        }
    }

    /// Mixed receipts qualify as assistant-bearing only with actual assistant
    /// content. A user/tool mixture and unknown-only chunks do not qualify.
    pub(crate) fn has_assistant(self) -> bool {
        self.0 & (INVALID | ASSISTANT) == ASSISTANT
    }
}

/// Read only the existing eligible passage IDs, using one indexed statement.
/// Missing receipts map to Unknown, irrespective of cached chunk author tags.
pub(crate) fn read_roles(
    storage: &Storage,
    ids: &HashSet<&str>,
) -> Result<HashMap<String, RoleEvidence>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    storage.with_connection(|conn| read_roles_conn(conn, ids))
}

fn read_roles_conn(
    conn: &Connection,
    ids: &HashSet<&str>,
) -> Result<HashMap<String, RoleEvidence>> {
    let mut roles: HashMap<_, _> = ids
        .iter()
        .map(|id| ((*id).to_owned(), RoleEvidence::default()))
        .collect();
    let json = serde_json::to_string(ids)?;
    // CROSS JOIN fixes the bounded JSON IDs as the outer loop; the chunks and
    // chunk_spans lookups use their ID indexes, and event_id is the event PK.
    // Return bit flags instead of allocating channel/receipt strings per span.
    let mut stmt = conn.prepare_cached(
        "SELECT c.id, CASE
             WHEN e.event_id IS NULL OR e.conversation_id IS NOT c.conversation_id THEN 16
             WHEN e.receipt_kind IS NOT 'jsonl' THEN 1
             WHEN e.channel IN ('assistant_message', 'codex_assistant') THEN 2
             WHEN e.channel IN ('user_message', 'codex_user') THEN 4
             WHEN e.channel = 'codex_tool' OR e.channel GLOB 'codex_tool:*'
                  OR e.channel GLOB 'tool_result*' THEN 8
             ELSE 1
         END
         FROM json_each(?1) AS requested
         CROSS JOIN chunks c ON c.id = requested.value
         CROSS JOIN chunk_spans s ON s.chunk_id = c.id
         LEFT JOIN provenance_events e ON e.event_id = s.event_id",
    )?;
    let mut rows = stmt.query([json])?;
    while let Some(row) = rows.next()? {
        let id = row.get_ref(0)?.as_str()?;
        if let Some(role) = roles.get_mut(id) {
            role.0 |= row.get::<_, u8>(1)?;
        }
    }
    Ok(roles)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE chunks (id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL);
             CREATE TABLE provenance_events (
                 event_id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL,
                 channel TEXT NOT NULL, receipt_kind TEXT NOT NULL
             );
             CREATE TABLE chunk_spans (chunk_id TEXT NOT NULL, event_id TEXT NOT NULL);
             CREATE INDEX idx_chunk_spans_chunk ON chunk_spans(chunk_id);",
        )
        .unwrap();
        conn
    }

    fn chunk(conn: &Connection, id: &str, events: &[(&str, &str, &str)]) {
        conn.execute("INSERT INTO chunks VALUES (?1, 'conv')", [id])
            .unwrap();
        for (i, &(conversation, channel, receipt)) in events.iter().enumerate() {
            let event = format!("{id}-{i}");
            conn.execute(
                "INSERT INTO provenance_events VALUES (?1, ?2, ?3, ?4)",
                params![event, conversation, channel, receipt],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO chunk_spans VALUES (?1, ?2)",
                params![id, event],
            )
            .unwrap();
        }
    }

    #[test]
    fn roles_follow_receipts_and_distinguish_mixture_and_missing() {
        let conn = fixture();
        let assistant = ("conv", "assistant_message", "jsonl");
        let codex_assistant = ("conv", "codex_assistant", "jsonl");
        let user = ("conv", "user_message", "jsonl");
        let codex_user = ("conv", "codex_user", "jsonl");
        let tool = ("conv", "codex_tool:exec", "jsonl");
        let claude_tool = ("conv", "tool_result:Read", "jsonl");
        let unknown = ("conv", "assistant_message", "unreconstructible");
        let cases = [
            (
                "assistant",
                vec![assistant, codex_assistant],
                ChunkRole::Assistant,
                true,
            ),
            ("user", vec![user, codex_user], ChunkRole::User, false),
            ("tool", vec![tool, claude_tool], ChunkRole::Tool, false),
            (
                "mixed-assistant",
                vec![assistant, tool],
                ChunkRole::Mixed,
                true,
            ),
            ("mixed-user-tool", vec![user, tool], ChunkRole::Mixed, false),
            (
                "mixed-unknown",
                vec![user, unknown],
                ChunkRole::Mixed,
                false,
            ),
            ("unknown", vec![unknown], ChunkRole::Unknown, false),
            ("no-span", vec![], ChunkRole::Unknown, false),
        ];
        for (id, events, _, _) in &cases {
            chunk(&conn, id, events);
        }
        chunk(&conn, "outside", &[assistant]);
        let mut ids: HashSet<&str> = cases.iter().map(|(id, _, _, _)| *id).collect();
        ids.insert("no-chunk");
        conn.execute_batch("PRAGMA query_only=ON").unwrap();
        let roles = read_roles_conn(&conn, &ids).unwrap();
        for (id, _, expected, assistant_bearing) in &cases {
            assert_eq!(roles[*id].role(), *expected, "{id}");
            assert_eq!(roles[*id].has_assistant(), *assistant_bearing, "{id}");
        }
        assert_eq!(roles["no-chunk"].role(), ChunkRole::Unknown);
        assert_eq!(roles.len(), ids.len());
        assert!(!roles.contains_key("outside"));
    }

    #[test]
    fn invalid_event_binding_cannot_promote_a_chunk() {
        let conn = fixture();
        let assistant = ("conv", "assistant_message", "jsonl");
        for id in ["wrong-conversation", "missing-event"] {
            chunk(&conn, id, &[assistant]);
        }
        conn.execute_batch(
            "INSERT INTO provenance_events VALUES ('bad', 'other', 'codex_assistant', 'jsonl');
             INSERT INTO chunk_spans VALUES ('wrong-conversation', 'bad');
             INSERT INTO chunk_spans VALUES ('missing-event', 'absent');",
        )
        .unwrap();
        let ids = HashSet::from(["wrong-conversation", "missing-event"]);
        let roles = read_roles_conn(&conn, &ids).unwrap();
        for id in ids {
            assert_eq!(roles[id].role(), ChunkRole::Unknown);
            assert!(!roles[id].has_assistant());
        }
    }
}

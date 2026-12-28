//! A narrow source-recovery lane for transcript-heavy searches.

#[path = "source_terms.rs"]
mod source_terms;

use crate::import::ConversationChunk;
use crate::provenance::Speaker;
use crate::storage::Storage;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const PAIR_CAP: usize = 512;
const SOURCE_CAP: usize = 5;
const MIN_OVERLAP: usize = 4;
const BUDGET: Duration = Duration::from_millis(250);
const ELIGIBLE_SQL: &str = include_str!("echo_sources.sql");

#[derive(Default)]
struct Support {
    first: usize,
    weight: f64,
}

struct Evidence {
    chunk: ConversationChunk,
    overlap: usize,
}

/// Return one single-span passage each from up to five assistant-authored conversations.
/// Queries use only the private read-only keyword lane. A missing lane or an
/// empty explicit project family yields no additional candidates.
pub(crate) fn recover(
    storage: &Storage,
    query: &str,
    family: Option<&[&str]>,
) -> Result<Vec<ConversationChunk>> {
    if family.is_some_and(|names| names.is_empty()) {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + BUDGET;
    let pairs = source_terms::pairs(query);
    let omissions = source_terms::omissions(query);
    if pairs.is_empty() || omissions.is_empty() {
        return Ok(Vec::new());
    }
    let family = family.map(serde_json::to_string).transpose()?;
    let Some(lane) = storage.open_read_lane()? else {
        return Ok(Vec::new());
    };

    // A fresh private reader owns both the handler and the read snapshot.
    // The rowid shortlist and the event evidence must describe the same rows.
    let mut conn = lane.conn.lock()?;
    conn.busy_timeout(Duration::from_millis(20))?;
    if Instant::now() >= deadline {
        return Ok(Vec::new());
    }
    conn.progress_handler(2_000, Some(move || Instant::now() >= deadline))?;
    let tx = conn.transaction()?;
    let result = recover_in_lane(&tx, query, &pairs, &omissions, family.as_deref(), deadline);
    tx.rollback()?;
    conn.progress_handler(0, None::<fn() -> bool>)?;
    result
}

fn recover_in_lane(
    conn: &Connection,
    query: &str,
    pairs: &[(String, String)],
    omissions: &[String],
    family: Option<&str>,
    deadline: Instant,
) -> Result<Vec<ConversationChunk>> {
    let omit = omissions
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut support = HashMap::<i64, Support>::new();
    let mut checked = HashSet::new();
    let mut hits = HashMap::<i64, Evidence>::new();
    let mut fts =
        conn.prepare("SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 LIMIT ?2")?;

    let mut covered = HashSet::new();
    'search: for (priority, (left, right)) in pairs.iter().enumerate() {
        if covered.len() >= SOURCE_CAP || Instant::now() + Duration::from_millis(85) >= deadline {
            break;
        }
        // Terms contain only alphanumeric characters and phrases contain
        // spaces. Bind the complete FTS expression as a SQL parameter.
        let expression = format!("(\"{left}\" AND \"{right}\") NOT ({omit})");
        let rows: Vec<i64> = fts
            .query_map(params![expression, (PAIR_CAP + 1) as i64], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() || rows.len() > PAIR_CAP {
            continue;
        }
        let weight = (1.0 + PAIR_CAP as f64 / rows.len() as f64).ln();
        for &rowid in &rows {
            support
                .entry(rowid)
                .or_insert(Support {
                    first: priority,
                    weight: 0.0,
                })
                .weight += weight;
        }

        let todo: Vec<_> = rows.into_iter().filter(|id| checked.insert(*id)).collect();
        if todo.is_empty() {
            continue;
        }
        for (rowid, chunk) in read_eligible(conn, &todo, family)? {
            if Instant::now() >= deadline {
                break 'search;
            }
            // Even an assistant event can quote a pasted transcript. The
            // recovery lane is stricter than ordinary recall.
            let has_user_turn = chunk.content.lines().any(|line| {
                line.trim_start()
                    .get(..5)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("user:"))
            });
            if has_user_turn {
                continue;
            }
            let overlap = source_terms::overlap(query, &chunk.content);
            if overlap >= MIN_OVERLAP {
                covered.insert(chunk.conversation_id.clone());
                hits.insert(rowid, Evidence { chunk, overlap });
            }
        }
    }

    let mut ranked: Vec<_> = hits.into_iter().collect();
    ranked.sort_by(|(a_id, a), (b_id, b)| {
        let a_support = &support[a_id];
        let b_support = &support[b_id];
        a_support
            .first
            .cmp(&b_support.first)
            .then_with(|| b.overlap.cmp(&a.overlap))
            .then_with(|| b_support.weight.total_cmp(&a_support.weight))
            .then_with(|| a.chunk.timestamp.cmp(&b.chunk.timestamp))
            .then_with(|| a.chunk.id.cmp(&b.chunk.id))
    });
    let intent = source_terms::wants_proposal(query);
    let mut selected: Vec<Evidence> = Vec::new();
    for (_, hit) in ranked {
        if let Some(old) = selected
            .iter_mut()
            .find(|e| e.chunk.conversation_id == hit.chunk.conversation_id)
        {
            if source_terms::prefer(
                intent,
                (&old.chunk.content, old.overlap),
                (&hit.chunk.content, hit.overlap),
            ) {
                *old = hit;
            }
        } else if selected.len() < SOURCE_CAP {
            selected.push(hit);
        }
    }
    Ok(selected.into_iter().map(|e| e.chunk).collect())
}

fn read_eligible(
    conn: &Connection,
    rowids: &[i64],
    family: Option<&str>,
) -> Result<Vec<(i64, ConversationChunk)>> {
    let rowids = serde_json::to_string(rowids)?;
    let mut stmt = conn.prepare_cached(ELIGIBLE_SQL)?;
    let rows = stmt.query_map(params![rowids, family], |row| {
        Ok((
            row.get(0)?,
            ConversationChunk {
                id: row.get(1)?,
                conversation_id: row.get(2)?,
                project_name: row.get(3)?,
                timestamp: row.get(4)?,
                content: row.get(5)?,
                message_count: row.get::<_, u32>(6)? as usize,
                summary: row.get(7)?,
                author: Speaker::Assistant,
                is_sidechain: row.get(8)?,
                seq: row.get::<_, Option<u32>>(9)?.unwrap_or_default() as usize,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_sql_requires_complete_assistant_jsonl_span_and_scope() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE chunks (
                id TEXT, conversation_id TEXT, project_name TEXT, timestamp TEXT, content TEXT,
                message_count INTEGER, summary TEXT, is_sidechain INTEGER, seq INTEGER
            );
            CREATE TABLE chunk_provenance (chunk_id TEXT, author TEXT, source_conv_id TEXT);
            CREATE TABLE chunk_spans (chunk_id TEXT, event_id TEXT, start_char INTEGER, end_char INTEGER);
            CREATE TABLE provenance_events (event_id TEXT, conversation_id TEXT, channel TEXT, receipt_kind TEXT);
            INSERT INTO chunks VALUES
              ('good', 'c1', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('outside', 'c2', 'two', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('user', 'c3', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('partial', 'c4', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('multiple', 'c5', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('sidechain', 'c6', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 1, 1),
              ('wrong_receipt', 'c7', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('wrong_channel', 'c8', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('wrong_conversation', 'c9', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('wrong_parent', 'c11', 'one', '2026-01-01T00:00:00Z', 'example', 1, NULL, 0, 1),
              ('invalid_time', 'c10', 'one', 'bad', 'example', 1, NULL, 0, 1);
            INSERT INTO chunk_provenance SELECT id, CASE id WHEN 'user' THEN 'user' ELSE 'assistant' END,
              CASE id WHEN 'wrong_parent' THEN 'different' ELSE conversation_id END FROM chunks;
            INSERT INTO provenance_events
              SELECT id, CASE id WHEN 'wrong_conversation' THEN 'elsewhere' ELSE conversation_id END,
                     CASE id WHEN 'wrong_channel' THEN 'tool_result' ELSE 'assistant_message' END,
                     CASE id WHEN 'wrong_receipt' THEN 'manual' ELSE 'jsonl' END FROM chunks;
            INSERT INTO chunk_spans SELECT id, id, 0, CASE id WHEN 'partial' THEN 3 ELSE 7 END FROM chunks;
            INSERT INTO chunk_spans VALUES ('multiple', 'multiple', 0, 3);",
        )
        .unwrap();
        let ids: Vec<_> = (1..=11).collect();
        let found = read_eligible(&conn, &ids, Some("[\"one\"]")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.id, "good");
        assert_eq!(found[0].1.author, Speaker::Assistant);
        assert_eq!((found[0].1.message_count, found[0].1.seq), (1, 1));
        conn.execute("UPDATE chunks SET seq=NULL WHERE id='good'", [])
            .unwrap();
        assert_eq!(read_eligible(&conn, &[1], None).unwrap()[0].1.seq, 0);
        conn.execute("UPDATE chunks SET seq=-1 WHERE id='good'", [])
            .unwrap();
        assert!(read_eligible(&conn, &[1], None).is_err());
        conn.execute("UPDATE chunks SET seq=1 WHERE id='good'", [])
            .unwrap();
        assert_eq!(read_eligible(&conn, &ids, None).unwrap().len(), 2);
        assert!(read_eligible(&conn, &ids, Some("[]")).unwrap().is_empty());
        assert!(read_eligible(&conn, &ids, Some("[\"one' OR 1=1\"]"))
            .unwrap()
            .is_empty());
    }
}

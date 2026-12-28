use crate::{
    engine::Engine,
    import::{
        codex_rollout::{dirty_rows, AgentChunker},
        ConversationChunk,
    },
    provenance::{ChunkEvidence, ChunkProvenance},
    storage::queries,
};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{collections::HashMap, path::Path};

pub(super) struct Cursor {
    stable: AgentChunker,
    end: AgentChunker,
    fingerprint: String,
}

pub(super) fn update(
    engine: &Engine,
    path: &Path,
    sid: &str,
    project: &str,
    rows: &[Value],
    stable_rows: usize,
    prior: Option<(&Cursor, usize)>,
) -> Result<Cursor> {
    let db = engine.storage();
    let key = format!("agent_index:{sid}");
    let expected = db.get_meta(&key)?;
    let fingerprint = blake3::hash(&serde_json::to_vec(rows)?)
        .to_hex()
        .to_string();
    let mut stable = prior
        .filter(|(cursor, _)| expected.as_ref() == Some(&cursor.fingerprint))
        .map(|(cursor, reusable)| {
            if cursor.end.event <= reusable && cursor.end.event <= stable_rows {
                cursor.end.clone()
            } else if cursor.stable.event <= reusable && cursor.stable.event <= stable_rows {
                cursor.stable.clone()
            } else {
                AgentChunker::default()
            }
        })
        .unwrap_or_default();
    let start_seq = stable.seq;
    let stamp = chrono::DateTime::<chrono::Utc>::from(path.metadata()?.modified()?).to_rfc3339();
    let mut chunks = stable.chunks(sid, project, &stamp, &rows[stable.event..stable_rows])?;
    let mut end = stable.clone();
    chunks.extend(end.chunks(sid, project, &stamp, &rows[stable_rows..])?);
    if expected.as_ref() != Some(&fingerprint) {
        // A cursor writes only the new end of a session. Rows an older build
        // filed under another name move too, so the session stays in one project.
        if project != "_unscoped" {
            crate::import::codex_rollout::project_repair::relabel(
                db,
                sid,
                "agy_conversation",
                project,
                &mut || false,
            )?;
        }
        apply(
            engine,
            path,
            sid,
            &stamp,
            start_seq,
            end.seq,
            chunks,
            (&key, expected, &fingerprint),
        )?;
    }
    Ok(Cursor {
        stable,
        end,
        fingerprint,
    })
}

type Chunk = (ConversationChunk, ChunkEvidence);

fn vectors(
    engine: &Engine,
    chunks: &[Chunk],
    old_content: &HashMap<String, String>,
) -> Result<HashMap<String, Vec<f32>>> {
    // A fresh process can reuse durable embeddings even without the parser
    // cursor. Rewriting a row's metadata does not require embedding its text.
    let reusable = chunks
        .iter()
        .filter(|(chunk, _)| old_content.get(&chunk.id) == Some(&chunk.content))
        .map(|(chunk, _)| chunk.id.clone())
        .collect::<Vec<_>>();
    Ok(engine
        .storage()
        .get_chunk_vectors_by_ids(&reusable)?
        .into_iter()
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn apply(
    engine: &Engine,
    path: &Path,
    sid: &str,
    stamp: &str,
    start_seq: usize,
    total: usize,
    chunks: Vec<Chunk>,
    (key, expected, fingerprint): (&str, Option<String>, &str),
) -> Result<()> {
    let db = engine.storage();
    let mut old_content = db.with_connection(|conn| {
        let mut stmt = conn.prepare(
            "select id,content from chunks where conversation_id=?1 and (seq>=?2 or seq is null)",
        )?;
        let rows = stmt.query_map(rusqlite::params![sid, start_seq as i64], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<String, String>>>()?)
    })?;
    // Write the rows that changed. A pass without a cursor reads the whole
    // session, and one new message must not rewrite all the others.
    let mut stale = old_content
        .keys()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let changed = dirty_rows(
        db,
        ("agy_conversation", false),
        &mut stale,
        &mut Vec::new(),
        &chunks.iter().map(|(c, e)| (c, e)).collect::<Vec<_>>(),
    )?
    .into_iter()
    .collect::<std::collections::HashSet<_>>();
    let chunks = chunks
        .into_iter()
        .enumerate()
        .filter_map(|(i, chunk)| changed.contains(&i).then_some(chunk))
        .collect::<Vec<_>>();
    let prior_vectors = vectors(engine, &chunks, &old_content)?;
    old_content.retain(|id, _| stale.contains(id));
    let mut fresh = HashMap::new();
    let needs_embedding = chunks
        .iter()
        .map(|(chunk, _)| chunk)
        .filter(|chunk| !prior_vectors.contains_key(&chunk.id))
        .collect::<Vec<_>>();
    for batch in needs_embedding.chunks(32) {
        let texts = batch
            .iter()
            .map(|chunk| chunk.content.as_str())
            .collect::<Vec<_>>();
        let embedded = engine.embeddings().embed(&texts)?;
        ensure!(embedded.len() == batch.len(), "embedding batch incomplete");
        fresh.extend(batch.iter().map(|chunk| chunk.id.clone()).zip(embedded));
    }
    let _operation = db.operation_lock()?;
    let fence = db.change_fence()?;
    db.with_transaction(|tx| {
        ensure!(
            queries::get_meta(tx, key)? == expected,
            "agy index changed during capture"
        );
        for id in old_content.keys() {
            queries::delete_chunk(tx, id)?;
        }
        for (chunk, evidence) in &chunks {
            let vector = fresh
                .get(&chunk.id)
                .or_else(|| prior_vectors.get(&chunk.id))
                .expect("embedding accounted for");
            queries::insert_chunk_with_source(tx, chunk, vector, "agy_conversation")?;
            queries::insert_chunk_provenance(
                tx,
                &chunk.id,
                &ChunkProvenance {
                    author: chunk.author,
                    source_conv_id: sid.to_owned(),
                    supersedes: None,
                },
            )?;
            queries::replace_chunk_evidence_in(tx, evidence)?;
        }
        crate::storage::sidechain_provenance::drain_import(tx, sid)?;
        queries::upsert_import_state_explicit(tx, &path.to_string_lossy(), sid, total, stamp)?;
        queries::set_meta(tx, key, fingerprint)
    })?;
    let mut index = engine.search().blocking_write();
    if !index.defers_to_sync(false, fence) {
        for id in old_content.keys() {
            index.remove_chunk(id);
        }
        for (chunk, _) in chunks {
            if let Some(vector) = fresh.remove(&chunk.id) {
                index.remove_chunk(&chunk.id);
                index.insert_chunk(chunk.id, vector);
            }
        }
    }
    Ok(())
}

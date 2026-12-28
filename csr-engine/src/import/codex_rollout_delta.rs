use super::*;

/// A compressed Codex rollout has the same decompressed byte positions as
/// its plain JSONL. Preserve every byte of the receipt except that suffix.
fn alternate_jsonl_receipt(receipt: &str) -> Option<String> {
    let (path, offset) = receipt.rsplit_once("#byte=")?;
    if offset.is_empty() || !offset.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if let Some(plain) = path.strip_suffix(".jsonl.zst") {
        Some(format!("{plain}.jsonl#byte={offset}"))
    } else if path.ends_with(".jsonl") {
        Some(format!("{path}.zst#byte={offset}"))
    } else {
        None
    }
}

// Chunk IDs encode the ordinal only. Reuse requires an exact match of the
// sanitized payload, embedding shape, attribution and every source receipt.
// A changed or incomplete record always goes through the normal write path.
// `timed`: the source gives each message a time of its own. If not, the time is
// that of the file, and an unchanged row keeps the one it was stored with.
pub(in crate::import) fn dirty_rows(
    storage: &Storage,
    (source, timed): (&str, bool),
    remaining: &mut std::collections::HashSet<String>,
    summaries: &mut Vec<String>,
    chunks: &[(&ConversationChunk, &ChunkEvidence)],
) -> Result<Vec<usize>> {
    use rusqlite::params;
    if remaining.is_empty() {
        return Ok((0..chunks.len()).collect());
    }
    storage.with_connection(|conn| {
        let mut row = conn.prepare_cached(
            "SELECT COALESCE((SELECT CASE WHEN c.summary IS ?7 THEN 1 ELSE 2 END FROM chunks c
              JOIN chunk_provenance p ON p.chunk_id=c.id
              JOIN chunk_embeddings v ON v.chunk_id=c.id
              WHERE c.id=?1 AND c.conversation_id=?2 AND c.project_name=?3
                AND (c.timestamp=?4 OR NOT ?16) AND c.content=?5 AND c.message_count=?6
                AND c.seq=?8 AND c.is_sidechain=?9
                AND c.source=?15 AND p.author=?10
                AND p.source_conv_id=c.conversation_id AND p.supersedes IS NULL
                AND length(v.embedding)=?11 AND c.min_trust<=?12
                AND c.tool_result_share IS ?13
                AND (SELECT count(*) FROM chunk_spans WHERE chunk_id=c.id)=?14),0)",
        )?;
        let mut span = conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM chunk_spans s
              JOIN provenance_events e ON e.event_id=s.event_id
              WHERE s.chunk_id=?1 AND s.event_id=?2 AND s.start_char=?3
                AND s.end_char=?4 AND s.content_hash=?5 AND e.conversation_id=?6
                AND e.message_key=?7 AND e.seq=?8 AND e.channel=?9
                AND e.trust_tier<=?10 AND e.receipt_kind=?11
                AND (e.receipt_ref IS ?12 OR e.receipt_ref IS ?15)
                AND (e.observed_at=?13 OR NOT ?16)
                AND (?14 IS NULL OR e.parent_event_id IS ?14))",
        )?;
        let mut changed = Vec::new();
        for (i, (c, ev)) in chunks.iter().enumerate() {
            if !remaining.remove(&c.id) || ev.spans.is_empty() {
                changed.push(i);
                continue;
            }
            let state = row.query_row(
                params![
                    c.id,
                    c.conversation_id,
                    c.project_name,
                    c.timestamp,
                    c.content,
                    c.message_count as i64,
                    c.summary,
                    c.seq as i64,
                    c.is_sidechain,
                    c.author.as_str(),
                    (crate::embeddings::EmbeddingEngine::dimension() * std::mem::size_of::<f32>())
                        as i64,
                    ev.min_trust.as_i64(),
                    ev.tool_result_share,
                    ev.spans.len() as i64,
                    source,
                    timed
                ],
                |r| r.get::<_, i64>(0),
            )?;
            let mut same = state != 0;
            if same {
                for s in &ev.spans {
                    let Some(e) = ev.events.iter().find(|e| e.event_id == s.event_id) else {
                        same = false;
                        break;
                    };
                    let alternate = if e.receipt_kind == "jsonl" {
                        e.receipt_ref.as_deref().and_then(alternate_jsonl_receipt)
                    } else {
                        None
                    };
                    if !span.query_row(
                        params![
                            c.id,
                            s.event_id,
                            s.start_char as i64,
                            s.end_char as i64,
                            s.content_hash,
                            e.conversation_id,
                            e.message_key,
                            e.seq as i64,
                            e.channel,
                            e.trust_tier.as_i64(),
                            e.receipt_kind,
                            e.receipt_ref,
                            e.observed_at,
                            e.parent_event_id,
                            alternate.as_deref().or(e.receipt_ref.as_deref()),
                            timed
                        ],
                        |r| r.get::<_, bool>(0),
                    )? {
                        same = false;
                        break;
                    }
                }
            }
            if !same {
                changed.push(i);
            } else if state == 2 {
                // The first user message supplies the conversation summary.
                // Editing it should not invalidate every unrelated vector.
                summaries.push(c.id.clone());
            }
        }
        Ok(changed)
    })
}

/// `Ok(None)` means the rollout vanished between discovery and reading it,
/// which is routine: Codex deletes session files aggressively.
pub(super) fn import_rollout(
    engine: &Engine,
    file: &RolloutFile,
    on_batch: &mut dyn FnMut(usize),
) -> Result<Option<RolloutStreamOutcome>> {
    let _operation = engine.storage().operation_lock()?;
    let mut written = 0usize;
    let storage = engine.storage();
    let Some(metadata) = replay::scan(storage, &file.path)? else {
        return Ok(None);
    };
    use crate::storage::{queries, sidechain_provenance::begin_immediate};
    // Rows filed under another name move first, so the check below does not
    // embed their text again for the name alone.
    if metadata.project_name != "_unscoped" {
        project_repair::relabel(
            storage,
            &metadata.conversation_id,
            "codex_rollout",
            &metadata.project_name,
            &mut || false,
        )?;
    }
    let mut summaries = Vec::new();
    let mut remaining = storage
        .get_chunk_ids_for_conversation(&metadata.conversation_id)?
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    let outcome = stream_rollout_chunk_batches(
        &file.path,
        &metadata,
        ROLLOUT_EMBED_BATCH_SIZE,
        |chunks, evidence| {
            anyhow::ensure!(
                chunks.len() == evidence.len(),
                "Codex evidence batch length mismatch"
            );
            let changed = dirty_rows(
                storage,
                ("codex_rollout", true),
                &mut remaining,
                &mut summaries,
                &chunks.iter().zip(evidence).collect::<Vec<_>>(),
            )?;
            if !changed.is_empty() {
                let texts = changed
                    .iter()
                    .map(|&i| chunks[i].content.as_str())
                    .collect::<Vec<_>>();
                let embeddings = engine.embeddings().embed(&texts)?;
                anyhow::ensure!(
                    embeddings.len() == changed.len(),
                    "incomplete Codex embedding batch"
                );
                let fence = storage.change_fence()?;
                // Publish a whole batch or none. A crash leaves the old mtime,
                // and the next pass checks the committed rows again.
                storage.with_connection(|conn| {
                    let tx = begin_immediate(conn)?;
                    for (&i, embedding) in changed.iter().zip(&embeddings) {
                        let chunk = &chunks[i];
                        queries::insert_chunk_with_source(&tx, chunk, embedding, "codex_rollout")?;
                        queries::insert_chunk_provenance(
                            &tx,
                            &chunk.id,
                            &ChunkProvenance {
                                author: chunk.author,
                                source_conv_id: metadata.conversation_id.clone(),
                                supersedes: None,
                            },
                        )?;
                        queries::replace_chunk_evidence_in(&tx, &evidence[i])?;
                    }
                    tx.commit()?;
                    Ok(())
                })?;
                // Never hold the search write guard across SQLite or inference.
                let mut index = engine.search().blocking_write();
                if !index.defers_to_sync(false, fence) {
                    for (i, embedding) in changed.into_iter().zip(embeddings) {
                        let id = &chunks[i].id;
                        if index.proxy().is_none() {
                            index.remove_chunk(id);
                        }
                        index.insert_chunk(id.clone(), embedding);
                    }
                }
            }
            written += chunks.len();
            on_batch(written);
            Ok(())
        },
    )?;
    for batch in summaries.chunks(ROLLOUT_EMBED_BATCH_SIZE) {
        storage.with_connection(|conn| {
            let tx = begin_immediate(conn)?;
            for id in batch {
                tx.execute(
                    "UPDATE chunks SET summary=?1 WHERE id=?2 AND conversation_id=?3",
                    rusqlite::params![metadata.summary, id, metadata.conversation_id],
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;
    }
    // Only after successful parsing may we remove the stale tail of a
    // shortened conversation. Keep write-lock duration bounded per batch.
    let stale = remaining.into_iter().collect::<Vec<_>>();
    for batch in stale.chunks(ROLLOUT_EMBED_BATCH_SIZE) {
        let fence = storage.change_fence()?;
        storage.with_connection(|conn| {
            let tx = begin_immediate(conn)?;
            for id in batch {
                queries::delete_chunk(&tx, id)?;
            }
            tx.commit()?;
            Ok(())
        })?;
        let mut index = engine.search().blocking_write();
        if index.proxy().is_none() && !index.defers_to_sync(false, fence) {
            for id in batch {
                index.remove_chunk(id);
            }
        }
    }
    let proxy = engine.search().blocking_read().proxy().cloned();
    if let Some(proxy) = proxy {
        proxy.sync_committed();
    }
    storage.bump_aux_counter_by("codex_rollout", outcome.schema_misses)?;
    // Same convention as the schema-miss counter above (aux `meta` counter,
    // surfaced next to it in status via `get_aux_counters`), distinctly
    // namespaced so a redacted-harness-item count is never conflated with a
    // parse failure.
    storage.bump_aux_counter_by(
        "codex_harness_context_stripped",
        outcome.harness_context_stripped,
    )?;
    let key = file.path.to_string_lossy();
    storage.with_immediate_transaction(|tx| {
        crate::storage::sidechain_provenance::drain_import(tx, &metadata.conversation_id)?;
        queries::upsert_import_state_explicit(
            tx,
            &key,
            &metadata.conversation_id,
            outcome.chunks,
            &file.mtime,
        )
    })?;
    storage.record_secrets_redacted(&key, &outcome.suppression.secrets)?;
    Ok(Some(outcome))
}

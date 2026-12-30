//! The dream's mark on a passage: `[stale anchor]` or `[evolved]`, with the
//! commit. Search and `csr_why` read their marks here, so both say the same.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;

use crate::search::reinstatement::EvidenceItem;
use crate::storage::chunk_binding::ChunkWitnessVerdict;
use crate::storage::recap_feeds::ConsumptionMode;
use crate::storage::witness_verdicts::VerdictChannel;
use crate::storage::Storage;

/// Per-chunk dream-verdict decision. Maps are keyed by chunk id; an absent
/// chunk has no verdict even when a sibling from the same conversation does.
/// `note` is the exact search-facing annotation string.
#[derive(Debug, Clone)]
pub(crate) struct ConvValidity {
    pub(crate) demote: bool,
    pub(crate) note: String,
    /// `demote` is set only because the chunk holds CSR text, not because of a
    /// dream verdict: the dream-verdict footer does not count it.
    pub(crate) csr_only_demote: bool,
}

/// The dream verdicts on these `(chunk id, conversation id)` passages, by chunk
/// id, as `mode` lets them act: `demote` is set in `Full` alone, and `Off`
/// reads nothing.
pub(super) fn verdicts(
    storage: &Arc<Storage>,
    passages: &[(String, String)],
    mode: ConsumptionMode,
) -> Result<HashMap<String, ConvValidity>> {
    if mode == ConsumptionMode::Off || passages.is_empty() {
        return Ok(HashMap::new());
    }
    let hits = storage.witness_verdicts_for_chunks(passages)?;
    let mut validity = reduce(hits, passages);
    if mode != ConsumptionMode::Full {
        for verdict in validity.values_mut() {
            verdict.demote = false;
        }
    }
    Ok(validity)
}

/// The mark of each `csr_why` evidence entry that has one, by chunk id. It is
/// text to print and carries no rank. A failed read gives no marks, as in
/// search.
pub(super) fn evidence_marks(
    storage: &Arc<Storage>,
    items: &[EvidenceItem],
    mode: ConsumptionMode,
) -> HashMap<String, String> {
    let passages: Vec<(String, String)> = items
        .iter()
        .map(|item| (item.chunk_id.clone(), item.conversation_id.clone()))
        .collect();
    verdicts(storage, &passages, mode)
        .unwrap_or_default()
        .into_iter()
        .map(|(id, verdict)| (id, verdict.note))
        .collect()
}

/// [`reduce`] over whole chunks, for tests that build their own verdict hits.
#[cfg(test)]
pub(super) fn reduce_validity_hits(
    hits: BTreeMap<String, Vec<ChunkWitnessVerdict>>,
    chunks: &[crate::import::ConversationChunk],
) -> HashMap<String, ConvValidity> {
    let passages: Vec<(String, String)> = chunks
        .iter()
        .map(|chunk| (chunk.id.clone(), chunk.conversation_id.clone()))
        .collect();
    reduce(hits, &passages)
}

/// One verdict per passage out of the hits bound to it.
fn reduce(
    hits: BTreeMap<String, Vec<ChunkWitnessVerdict>>,
    passages: &[(String, String)],
) -> HashMap<String, ConvValidity> {
    let chunk_ids: HashSet<&str> = passages.iter().map(|(id, _)| id.as_str()).collect();
    let mut by_chunk: HashMap<String, Vec<ChunkWitnessVerdict>> = HashMap::new();
    for (stored_chunk_id, chunk_hits) in hits {
        if !chunk_ids.contains(stored_chunk_id.as_str()) {
            continue;
        }
        for hit in chunk_hits {
            if hit.chunk_id != stored_chunk_id {
                continue;
            }
            by_chunk
                .entry(stored_chunk_id.clone())
                .or_default()
                .push(hit);
        }
    }

    by_chunk
        .into_iter()
        .filter_map(|(chunk_id, list)| {
            let chosen = choose_validity_hit(list.iter())?;
            Some((
                chunk_id,
                ConvValidity {
                    demote: chosen.channel == VerdictChannel::Demote,
                    note: validity_note(chosen),
                    csr_only_demote: false,
                },
            ))
        })
        .collect()
}

fn choose_validity_hit<'a>(
    hits: impl Iterator<Item = &'a ChunkWitnessVerdict>,
) -> Option<&'a ChunkWitnessVerdict> {
    let hits: Vec<&ChunkWitnessVerdict> = hits.collect();
    hits.iter()
        .copied()
        .find(|hit| hit.channel == VerdictChannel::Demote)
        .or_else(|| {
            hits.iter()
                .copied()
                .find(|hit| hit.channel == VerdictChannel::Annotate)
        })
}

/// Render one dream-verdict hit as the search-facing annotation string —
/// exact wording is part of the v10 contract (tests match on it verbatim).
pub(super) fn validity_note(hit: &ChunkWitnessVerdict) -> String {
    let symbol = hit.symbol.as_deref().unwrap_or(hit.file.as_str());
    let receipt = short_oid(hit.receipt_oid.as_deref().unwrap_or("unknown"));
    match hit.channel {
        VerdictChannel::Demote => {
            format!("[stale anchor] {symbol} no longer in current code (receipt {receipt})")
        }
        VerdictChannel::Annotate => {
            format!("[evolved] {symbol} changed since this conversation (as of {receipt})")
        }
    }
}

/// First 7 chars of a receipt oid (git short-SHA convention) — char-boundary
/// safe and never panics on a shorter fixture oid in tests.
pub(super) fn short_oid(oid: &str) -> &str {
    match oid.char_indices().nth(7) {
        Some((byte_idx, _)) => &oid[..byte_idx],
        None => oid,
    }
}

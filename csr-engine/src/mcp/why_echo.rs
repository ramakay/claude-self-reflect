//! `csr_why` evidence that is not an answer: a logged copy of the question, a
//! CSR emission, a benchmark or eval session's row, or the rig's own copy of
//! the audit question. These rows sink below the clean evidence (stable, never
//! dropped), the way `csr_reflect_on_past` treats them, so a probe that asked
//! the same question does not take the first place.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Result;
use tokio::sync::RwLock;

use crate::embeddings::EmbeddingEngine;
use crate::search::reinstatement::{self, EvidenceItem, ReinstateConfig, ReinstateResult};
use crate::search::SearchEngine;
use crate::storage::Storage;

/// Widest walk, in items, asked for to replace echoes cut out of the top `k`.
const WIDE_MAX: usize = 200;

/// `items` with the echo rows behind the rest, cut to `k`: the answers that
/// follow an echo take its place instead of the echo taking a slot.
pub(super) fn take_clean(
    storage: &Storage,
    query: &str,
    items: Vec<EvidenceItem>,
    k: usize,
) -> Vec<EvidenceItem> {
    let mut items = sink_echoes(storage, query, items);
    items.truncate(k);
    items
}

/// The reinstatement walk for `cfg.k` items, none of them an echo while clean
/// evidence exists. The walk cuts its list to `k` before any echo is known, so
/// while the list holds an echo, fewer than `k` clean items, and the walk was
/// full, it runs again at four times the width (up to [`WIDE_MAX`], or `k`
/// when that is larger), and the echoes are sunk before the cut to `k`. A list
/// with no echo is returned as walked.
pub(super) async fn reinstate_clean(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    project: Option<&str>,
    cfg: &ReinstateConfig,
) -> Result<ReinstateResult> {
    clean_walk(storage, query, cfg.k, move |width| {
        let at_width = ReinstateConfig {
            k: width,
            ..cfg.clone()
        };
        async move {
            reinstatement::reinstate(storage, embeddings, search, query, project, &at_width).await
        }
    })
    .await
}

/// The widening loop of [`reinstate_clean`]; `walk_at(width)` runs one walk
/// that returns up to `width` items.
async fn clean_walk<F, Fut>(
    storage: &Storage,
    query: &str,
    k: usize,
    mut walk_at: F,
) -> Result<ReinstateResult>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<ReinstateResult>>,
{
    let ceiling = WIDE_MAX.max(k);
    let mut width = k;
    let mut walk = walk_at(width).await?;
    loop {
        let echoes = echo_set(storage, query, &walk.items);
        if echoes.is_empty() {
            walk.items.truncate(k);
            return Ok(walk);
        }
        let clean = walk.items.len() - echoes.len();
        if clean >= k || walk.items.len() < width || width >= ceiling {
            break;
        }
        width = width.saturating_mul(4).clamp(k, ceiling);
        walk = walk_at(width).await?;
    }
    walk.items = take_clean(storage, query, walk.items, k);
    Ok(walk)
}

/// The ids among `items` that are echoes. Fails open: a storage error is none.
/// An id that is no chunk is a stored reflection: it is judged by its text,
/// the rule recall applies to a reflection row (it is not a session's row, so
/// the session checks do not apply).
fn echo_set(storage: &Storage, query: &str, items: &[EvidenceItem]) -> HashSet<String> {
    let ids: Vec<String> = items.iter().map(|item| item.chunk_id.clone()).collect();
    let Ok(chunks) = storage.get_chunks_by_ids_with_provenance(&ids) else {
        return HashSet::new();
    };
    let mut sunk = echo_ids(storage, query, &chunks);
    let known: HashSet<&str> = chunks.iter().map(|chunk| chunk.id.as_str()).collect();
    for id in ids.iter().filter(|id| !known.contains(id.as_str())) {
        if let Ok(Some((content, _, _))) = storage.get_reflection_by_id(id) {
            if reflection_is_echo(&content, query) {
                sunk.insert(id.clone());
            }
        }
    }
    sunk
}

/// A reflection that only restates the question, or holds CSR's own payload.
fn reflection_is_echo(content: &str, query: &str) -> bool {
    crate::search::echo::is_question_echo(&format!("[reflection] {content}"), query)
        || crate::import::contamination::is_csr_tool_payload(content)
}

/// `items` with the echo rows moved behind the rest, order kept in each group.
/// Fails open: a storage error leaves the order as it was.
pub(super) fn sink_echoes(
    storage: &Storage,
    query: &str,
    items: Vec<EvidenceItem>,
) -> Vec<EvidenceItem> {
    let sunk = echo_set(storage, query, &items);
    if sunk.is_empty() {
        return items;
    }
    let (clean, echoes): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|item| !sunk.contains(&item.chunk_id));
    clean.into_iter().chain(echoes).collect()
}

fn echo_ids(
    storage: &Storage,
    query: &str,
    chunks: &[crate::import::ConversationChunk],
) -> HashSet<String> {
    let mut sunk: HashSet<String> = chunks
        .iter()
        .filter(|chunk| {
            crate::search::echo::runtime_drop(
                &chunk.content,
                Some(chunk.author),
                &chunk.conversation_id,
                query,
            )
            .is_some()
        })
        .map(|chunk| chunk.id.clone())
        .collect();
    let refs: Vec<super::synthetic::ChunkRef> = chunks
        .iter()
        .map(|chunk| super::synthetic::ChunkRef {
            id: chunk.id.clone(),
            conversation_id: chunk.conversation_id.clone(),
            author: Some(chunk.author),
        })
        .collect();
    sunk.extend(super::synthetic::synthetic_ids(storage, &refs));
    let sinks: Vec<super::synthetic::SinkRef<'_>> = chunks
        .iter()
        .map(|chunk| super::synthetic::SinkRef {
            id: &chunk.id,
            conversation_id: &chunk.conversation_id,
            content: &chunk.content,
        })
        .collect();
    sunk.extend(super::synthetic::rig_sunk_ids(storage, &sinks, query));
    sunk
}

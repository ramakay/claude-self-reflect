//! The whole query as one phrase: when a few conversations hold the caller's
//! words exactly, the best of those rows leads the page.
//!
//! The keyword ranking reads the query word by word. It deletes the
//! punctuation the index splits on, so a pasted path or `0.5GB` becomes a word
//! no chunk holds, and a row it does rank first can still lose its place in
//! fusion or to the cross-encoder. One quoted phrase, split where the index
//! splits, finds the copy directly.
//!
//! The lookup nominates rows, it never decides alone: they join the candidates
//! as keyword rows, and only a row that every filter and sink leaves standing
//! is lifted. MiniLM recall under the cross-encoder policy only; Gemma recall
//! has its own phrase witness ([`lexical::phrase_witness`]).
//! `CSR_EXACT_PHRASE=0` turns it off.
use super::*;
use crate::import::ConversationChunk;

/// Fewest index words worth a phrase. Shorter runs are common text.
const MIN_WORDS: usize = 4;
/// The bounds the phrase witness reads a query with. A longer query is not cut:
/// half of a pasted text is not the text.
const MAX_WORDS: usize = 128;
const MAX_QUERY_BYTES: usize = 2048;
/// Rows read. A full window leaves the number of conversations unknown.
const WINDOW: usize = 50;
/// A phrase more conversations hold is boilerplate and points nowhere.
const MAX_CONVERSATIONS: usize = 8;
/// Rows one conversation may nominate, so a filtered best row has a stand-in.
const ROWS_PER_CONVERSATION: usize = 3;

#[cfg(test)]
thread_local! {
    /// The kill switch for one test thread, without touching the process env.
    pub(super) static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn enabled_from(value: Option<&str>) -> bool {
    value != Some("0")
}

fn enabled() -> bool {
    #[cfg(test)]
    if OFF.get() {
        return false;
    }
    enabled_from(std::env::var("CSR_EXACT_PHRASE").ok().as_deref())
}

/// Whether this pass uses the lookup. Known only once the vector lane has said
/// whether Gemma serves, so [`read`] may have run for nothing.
pub(super) fn serves(gemma: bool, policy: RetrievalPolicy) -> bool {
    enabled() && !gemma && policy == RetrievalPolicy::CrossEncoder
}

/// The FTS5 phrase for `query`, or `None` when it is too short or too long.
fn expression(query: &str) -> Option<String> {
    let words = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(MAX_WORDS + 1)
        .count();
    if query.len() > MAX_QUERY_BYTES || !(MIN_WORDS..=MAX_WORDS).contains(&words) {
        return None;
    }
    crate::storage::queries::fts5_path_expr(query)
}

/// The rows that hold the whole query, best first. Runs on the keyword lane
/// after the other keyword reads. A failed or interrupted read is no hit: this
/// lookup never ends a recall and never sends the lane back to run again.
pub(super) fn read(
    storage: &Storage,
    query: &str,
    search_mode: SearchMode,
    family: Option<&[&str]>,
    leg_ms: &mut Vec<(&'static str, f64)>,
) -> Vec<ConversationChunk> {
    if search_mode != SearchMode::Hybrid || !enabled() || cross_encoder::retrieval_legacy() {
        return Vec::new();
    }
    let Some(phrase) = expression(query) else {
        return Vec::new();
    };
    let started = Instant::now();
    let rows = storage
        .recall_phrase(&phrase, WINDOW, family)
        .unwrap_or_default();
    if crate::mcp::stage_timing::enabled() {
        leg_ms.push(("f_exact_phrase", started.elapsed().as_secs_f64() * 1000.0));
    }
    few_conversations(rows.into_iter().map(|(chunk, _, _)| chunk).collect())
}

/// `rows` when at most [`MAX_CONVERSATIONS`] conversations hold the phrase,
/// each cut to its first [`ROWS_PER_CONVERSATION`]; nothing otherwise.
fn few_conversations(mut rows: Vec<ConversationChunk>) -> Vec<ConversationChunk> {
    let full = rows.len() >= WINDOW;
    let mut held: HashMap<String, usize> = HashMap::new();
    rows.retain(|chunk| {
        let taken = held.entry(chunk.conversation_id.clone()).or_default();
        *taken += 1;
        *taken <= ROWS_PER_CONVERSATION
    });
    if full || held.len() > MAX_CONVERSATIONS {
        return Vec::new();
    }
    rows
}

/// The phrase rows of one pass.
#[derive(Default)]
pub(super) struct Phrase {
    /// Every nominated chunk id, best first.
    ranked: Vec<String>,
    /// The nominated ids no other lane brought.
    added: HashSet<String>,
}

impl Phrase {
    /// Let the phrase rows join the candidates. A row another lane already
    /// holds is not added twice; the rest go to `extra`, which the pass
    /// hydrates, scores and filters exactly as its other keyword rows.
    pub(super) fn admit(
        rows: Vec<ConversationChunk>,
        semantic: &[EnrichedResult],
        keywords: &[(ConversationChunk, usize, f64)],
        extra: &mut Vec<ConversationChunk>,
    ) -> Self {
        let mut phrase = Self::default();
        if rows.is_empty() {
            return phrase;
        }
        let known: HashSet<String> = semantic
            .iter()
            .map(|row| row.chunk.id.clone())
            .chain(keywords.iter().map(|(chunk, _, _)| chunk.id.clone()))
            .chain(extra.iter().map(|chunk| chunk.id.clone()))
            .collect();
        for chunk in rows {
            phrase.ranked.push(chunk.id.clone());
            if !known.contains(&chunk.id) {
                phrase.added.insert(chunk.id.clone());
                extra.push(chunk);
            }
        }
        phrase
    }

    /// How many of `dropped` another lane brought. The adaptive refetch widens
    /// the window for rows the filters took from it; a phrase row took no
    /// place there.
    pub(super) fn other_drops(&self, dropped: &HashSet<String>) -> usize {
        dropped.difference(&self.added).count()
    }

    /// The row to lift: the best phrase row still in `enriched` that
    /// `eligible` accepts and no later sink would move down. It takes the first
    /// keyword rank. The other rows only this lookup brought leave `enriched`
    /// and `reranked` again, except those in `kept`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn choose(
        &self,
        storage: &Storage,
        query: &str,
        enriched: &mut Vec<EnrichedResult>,
        keywords: &mut Vec<String>,
        reranked: &mut Vec<String>,
        kept: &HashMap<String, String>,
        eligible: impl Fn(&EnrichedResult) -> bool,
    ) -> Option<String> {
        if self.ranked.is_empty() {
            return None;
        }
        let pick = self.best(storage, query, enriched, eligible);
        let leftover: HashSet<&String> = self
            .added
            .iter()
            .filter(|id| pick.as_ref() != Some(*id) && !kept.values().any(|keep| keep == *id))
            .collect();
        enriched.retain(|row| !leftover.contains(&row.chunk.id));
        reranked.retain(|id| !leftover.contains(id));
        if let Some(pick) = &pick {
            keywords.retain(|id| id != pick);
            keywords.insert(0, pick.clone());
        }
        pick
    }

    fn best(
        &self,
        storage: &Storage,
        query: &str,
        enriched: &[EnrichedResult],
        eligible: impl Fn(&EnrichedResult) -> bool,
    ) -> Option<String> {
        let by_id: HashMap<&str, &EnrichedResult> = enriched
            .iter()
            .map(|row| (row.chunk.id.as_str(), row))
            .collect();
        let rows: Vec<&EnrichedResult> = self
            .ranked
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .filter(|row| eligible(row))
            .collect();
        if rows.is_empty() {
            return None;
        }
        // These sinks run after the ranking. A row they would move to the
        // bottom must not first take the place of its session's shown row.
        let ids: Vec<String> = rows.iter().map(|row| row.chunk.id.clone()).collect();
        let ledger = storage.get_resolutions_batch(&ids).unwrap_or_default();
        let resolved = |id: &str| {
            ledger.get(id).is_some_and(|entry| {
                entry.source == crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED
                    && entry.status == "resolved"
            })
        };
        let candidates: Vec<crate::mcp::synthetic::SinkRef<'_>> = rows
            .iter()
            .map(|row| crate::mcp::synthetic::SinkRef {
                id: &row.chunk.id,
                conversation_id: &row.chunk.conversation_id,
                content: &row.chunk.content,
            })
            .collect();
        let rig = crate::mcp::synthetic::rig_sunk_ids(storage, &candidates, query);
        let live = live_session_id().filter(|live| !query_names_session(query, live));
        rows.iter()
            .find(|row| {
                let id = &row.chunk.id;
                !resolved(id)
                    && !rig.contains(id)
                    && !live
                        .as_deref()
                        .is_some_and(|live| is_session_hit(storage, &row.chunk, live))
            })
            .map(|row| row.chunk.id.clone())
    }
}

/// `order` with `pick` first, in the one slot of its session. The order of the
/// other sessions is unchanged. `order` as it came without a pick.
pub(super) fn promoted(
    mut order: Vec<String>,
    pick: Option<&String>,
    session_keys: &HashMap<String, String>,
) -> Vec<String> {
    let Some(pick) = pick else {
        return order;
    };
    let session = session_keys.get(pick).unwrap_or(pick);
    let slot = order.iter().position(|id| id == pick).or_else(|| {
        order
            .iter()
            .position(|id| session_keys.get(id).unwrap_or(id) == session)
    });
    match slot {
        Some(slot) => {
            order[slot].clone_from(pick);
            order[..=slot].rotate_right(1);
        }
        None => order.insert(0, pick.clone()),
    }
    order
}

#[cfg(all(test, feature = "extended-regression"))]
#[path = "tools_exact_phrase_tests.rs"]
mod tests;

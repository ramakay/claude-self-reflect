//! Supplement the keyword pool if long copied prompts dominate either lane.
//! Recovered chunks enter the existing scoring and exclusion pipeline.
use super::{echo_turn, EnrichedResult, Storage};
use crate::import::ConversationChunk;
use crate::storage::echo_sources;
use std::collections::HashSet;
use std::sync::Arc;

fn saturated<'a>(query: &str, texts: impl Iterator<Item = &'a str>) -> bool {
    texts
        .take(5)
        .filter(|t| echo_turn::transcript_question_copy(t, query))
        .take(3)
        .count()
        == 3
}

pub(super) async fn candidates(
    storage: &Arc<Storage>,
    query: &str,
    family: Option<&[&str]>,
    semantic: &[EnrichedResult],
    keywords: &[(ConversationChunk, usize, f64)],
) -> Vec<ConversationChunk> {
    if query.len() > 4096
        || query.split_whitespace().take(32).count() < 32
        || family.is_some_and(|names| names.is_empty())
        || !(saturated(
            query,
            semantic
                .iter()
                .filter(|r| !r.chunk.conversation_id.starts_with("plan:"))
                .map(|r| r.chunk.content.as_str()),
        ) || saturated(
            query,
            keywords
                .iter()
                .filter(|r| !r.0.conversation_id.starts_with("plan:"))
                .map(|r| r.0.content.as_str()),
        ))
    {
        return Vec::new();
    }
    let storage = Arc::clone(storage);
    let query = query.to_owned();
    let projects = family.map(|names| names.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let mut job = tokio::task::spawn_blocking(move || {
        let names = projects
            .as_ref()
            .map(|v| v.iter().map(String::as_str).collect::<Vec<_>>());
        echo_sources::recover(&storage, &query, names.as_deref())
    });
    match tokio::time::timeout(std::time::Duration::from_millis(260), &mut job).await {
        Ok(Ok(Ok(rows))) => rows,
        _ => {
            job.abort();
            tracing::debug!("Source recovery unavailable, retaining normal keyword results");
            Vec::new()
        }
    }
}

// Recovered rows have their own ordering. Don't invent BM25 scores, change
// the lexical witness list, or append duplicates from the other keyword legs.
pub(super) fn merge(
    rows: Vec<ConversationChunk>,
    order: &mut Vec<String>,
    extra: &mut Vec<ConversationChunk>,
    keywords: &[(ConversationChunk, usize, f64)],
) {
    if rows.is_empty() {
        return;
    }
    let mut known: HashSet<String> = keywords
        .iter()
        .map(|r| r.0.id.clone())
        .chain(extra.iter().map(|x| x.id.clone()))
        .collect();
    let mut front = Vec::new();
    for chunk in rows.into_iter().take(5) {
        if front.contains(&chunk.id) {
            continue;
        }
        front.push(chunk.id.clone());
        if known.insert(chunk.id.clone()) {
            extra.push(chunk);
        }
    }
    order.retain(|id| !front.contains(id));
    front.append(order);
    *order = front;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn need_three_copies_in_first_five() {
        let q="Remember the previous investigation into unreliable library scans and the queue of updates that were scheduled after indexing finished but before the acknowledgements had been synced from the other computers last month?";
        let reply =
            format!("user: {q}\nassistant: We delayed updates until after synchronization.");
        let echo = format!("user: {q}\nassistant: I'll check.");
        let kw = format!("[keyword] {echo}");
        let c = echo.as_str();
        let r = reply.as_str();
        assert!(saturated(q, [c, r, c, r, kw.as_str()].into_iter()));
        assert!(!saturated(q, [r, r, c, r, c, c].into_iter()));
        assert!(!saturated(q, [r, r, r, r, r].into_iter()));
    }
}

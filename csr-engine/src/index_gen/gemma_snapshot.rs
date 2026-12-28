use super::{gemma_manifests, merge_coverage, GenManifest, SearchResult, Storage};
use crate::import::ConversationChunk;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

pub(super) type ShardVersion = (u64, i64);
pub(super) type ScoredHit = (String, f32, ShardVersion);

pub(crate) struct Lookup {
    pub(super) hits: Vec<SearchResult>,
    pub(super) rows: Vec<ConversationChunk>,
    covered: Vec<GenManifest>,
    revision: Option<i64>,
}

impl Lookup {
    pub(crate) fn merge_minilm(
        mut self,
        storage: &Storage,
        mini: &[SearchResult],
        limit: usize,
    ) -> (Vec<SearchResult>, Vec<ConversationChunk>) {
        if mini.is_empty() {
            return (self.hits, self.rows);
        }
        let pending = storage.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let current = if revision_current(&tx, self.revision)? {
                current_versions(&tx, mini.iter().map(|hit| hit.id.as_str()), self.revision)?
            } else {
                HashMap::new()
            };
            let hits = merge_coverage(&self.hits, mini, &self.covered, &current, limit);
            let known: HashSet<_> = self.rows.iter().map(|row| row.id.as_str()).collect();
            let missing: Vec<_> = hits
                .iter()
                .filter(|hit| !known.contains(hit.id.as_str()))
                .map(|hit| hit.id.clone())
                .collect();
            let rows = crate::storage::queries::get_chunks_by_ids(&tx, &missing)?;
            tx.commit()?;
            Ok((hits, rows))
        });
        match pending {
            Ok((hits, rows)) => {
                let selected: HashSet<_> = hits.iter().map(|hit| hit.id.as_str()).collect();
                self.rows.retain(|row| selected.contains(row.id.as_str()));
                self.rows.extend(rows);
                (hits, self.rows)
            }
            Err(error) => {
                tracing::debug!(%error, "could not add pending MiniLM rows to Gemma results");
                (self.hits, self.rows)
            }
        }
    }
}

pub(super) fn current_versions<'a>(
    conn: &Connection,
    ids: impl Iterator<Item = &'a str>,
    revision: Option<i64>,
) -> Result<HashMap<String, ShardVersion>> {
    let ids: HashSet<_> = ids.collect();
    let sql = if revision.is_some() {
        "SELECT g.id,coalesce(s.generation,0),g.version FROM json_each(?1) j
         JOIN gemma_chunks g ON g.id=j.value
         LEFT JOIN gemma_window_members m ON m.id=g.id AND m.source=g.shard AND m.pending=0
         LEFT JOIN gemma_window_slots s ON s.slot=m.slot AND s.pending=0
         WHERE g.shard=0 OR s.generation IS NOT NULL"
    } else {
        "SELECT g.id,g.shard,g.version FROM json_each(?1) j JOIN gemma_chunks g ON g.id=j.value"
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt
        .query_map([serde_json::to_string(&ids)?], |r| {
            Ok((r.get(0)?, (r.get::<_, i64>(1)? as u64, r.get(2)?)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn revision_current(conn: &Connection, revision: Option<i64>) -> Result<bool> {
    match revision {
        Some(epoch) => Ok(gemma_manifests::ready_revision(conn)? == Some(epoch)),
        None => Ok(true),
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static AFTER_VALIDATION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn validate(
    storage: &Storage,
    mut hits: Vec<ScoredHit>,
    mut manifests: Vec<GenManifest>,
    revision: Option<i64>,
    limit: usize,
) -> Result<Option<Lookup>> {
    storage.with_connection(|conn| {
        // Version checks and row hydration share a WAL snapshot. A writer can
        // commit a replacement concurrently without changing this page's text.
        let tx = conn.unchecked_transaction()?;
        if !revision_current(&tx, revision)? {
            return Ok(None);
        }
        let current = current_versions(&tx, hits.iter().map(|r| r.0.as_str()), revision)?;
        let mut incomplete = HashSet::new();
        hits.retain(|(id, _, version)| {
            let valid = current.get(id) == Some(version);
            if !valid {
                incomplete.insert(version.0);
            }
            valid
        });
        // A stale hit spent a slot in this shard's bounded ANN window. Live
        // MiniLM hits from that shard can fill slots lost to edits or deletions.
        manifests.retain(|manifest| !incomplete.contains(&manifest.generation));
        hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        hits.truncate(limit);
        if hits.is_empty() {
            return Ok(None);
        }
        let hits: Vec<_> = hits
            .into_iter()
            .map(|(id, score, _)| SearchResult { id, score })
            .collect();
        #[cfg(test)]
        if let Some(edit) = AFTER_VALIDATION.with_borrow_mut(Option::take) {
            edit();
        }
        let ids: Vec<_> = hits.iter().map(|hit| hit.id.clone()).collect();
        let rows = crate::storage::queries::get_chunks_by_ids(&tx, &ids)?;
        tx.commit()?;
        Ok(Some(Lookup {
            hits,
            rows,
            covered: manifests,
            revision,
        }))
    })
}

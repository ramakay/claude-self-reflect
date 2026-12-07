//! Bounded document-frequency selection for recall's chunk keyword windows.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;
use rusqlite::Connection;

use super::{queries, Storage};
use crate::import::ConversationChunk;

const LARGE_CORPUS: usize = 20_000;
const MAX_CACHED_TERMS: usize = 4096;
const TERM_BUDGET: usize = 32;
const MAX_KEPT_PERCENT: u128 = 15;
const DROPPED_FACTOR_EIGHTHS: u128 = 7;
// Per recall storage call, including opening a private reader, transaction,
// metadata and both rankings (two SELECTs each for a project family).
#[cfg(test)]
const MAX_KEYWORD_STATEMENTS: usize = 2 * TERM_BUDGET + 18;

type Generation = (i64, i64, u64);
type Hit = (ConversationChunk, usize, f64);

enum Selection {
    Positive(String),
    Combined(String),
}

impl Selection {
    fn ranked(self, full: &str) -> String {
        match self {
            Self::Positive(expr) => expr,
            Self::Combined(kept) => format!("({kept}) AND ({full})"),
        }
    }

    #[cfg(test)]
    fn kept(self) -> String {
        match self {
            Self::Positive(expr) | Self::Combined(expr) => expr,
        }
    }
}

#[derive(Default)]
pub(super) struct KeywordCache {
    counts: Arc<Mutex<Counts>>,
    clock: Clock,
    local_writes: OnceLock<Arc<AtomicU64>>,
}

#[derive(Default)]
enum Clock {
    #[default]
    Owner,
    ReadLane {
        lane_version: i64,
        owner: Generation,
    },
    Uncached,
}

#[derive(Default)]
struct Counts {
    generation: Option<Generation>,
    chunks: Option<usize>,
    terms: HashMap<String, (usize, usize)>,
}

impl Counts {
    fn frequency(&mut self, conn: &Connection, word: &str, cap: usize) -> Result<usize> {
        let key = word.to_ascii_lowercase();
        if let Some(&(count, previous_cap)) = self.terms.get(&key) {
            if count < previous_cap || previous_cap >= cap {
                return Ok(count.min(cap));
            }
        }
        let count = queries::fts5_chunk_doc_count(conn, word, cap)?;
        self.terms.insert(key, (count, cap));
        Ok(count)
    }

    fn select(
        &mut self,
        conn: &Connection,
        words: &[String],
        floor: usize,
    ) -> Result<Option<Selection>> {
        let total = match self.chunks {
            Some(n) => n,
            None => *self.chunks.insert(indexed_chunks(conn)?),
        };
        if total < floor {
            return Ok(None);
        }
        let cutoff = total / 20;
        let mut positive = Vec::new();
        let mut rare = Vec::new();
        for word in words {
            let count = self.frequency(conn, word, cutoff + 1)?;
            if count > 0 {
                positive.push(word.clone());
                if count <= cutoff {
                    rare.push(word.clone());
                }
            }
        }
        if !rare.is_empty() {
            return Ok(if rare.len() == positive.len() {
                Some(Selection::Positive(queries::fts5_or_expr(&rare)))
            } else {
                self.ranked_cut(&rare, &positive, total)
            });
        }
        if positive.is_empty() {
            return Ok(None);
        }
        let mut seen = HashSet::new();
        let distinct: Vec<_> = positive
            .iter()
            .filter(|w| seen.insert(w.to_ascii_lowercase()))
            .collect();
        if distinct.len() <= 2 {
            return Ok(Some(Selection::Positive(queries::fts5_or_expr(&positive))));
        }
        let cap = cutoff * 2 + 1;
        let mut exact = Vec::new();
        for word in distinct {
            let n = self.frequency(conn, word, cap)?;
            if n < cap {
                exact.push((n, word));
            }
        }
        // Saturated counts give no order among those words. Keep the full
        // positive OR when the second-smallest count is still unknown.
        if exact.len() < 2 {
            return Ok(Some(Selection::Positive(queries::fts5_or_expr(&positive))));
        }
        exact.sort_by_key(|&(count, _)| count);
        // Different frequencies prove these phrases have different postings.
        // Equal counts cannot distinguish two words from two spellings of
        // one Porter/unicode61 term. In that case retain every positive word.
        if exact[0].0 == exact[1].0 || exact.get(2).is_some_and(|third| third.0 == exact[1].0) {
            return Ok(Some(Selection::Positive(queries::fts5_or_expr(&positive))));
        }
        Ok(self.ranked_cut(&[exact[0].1.clone(), exact[1].1.clone()], &positive, total))
    }

    /// Rank the full question within the kept matches when their distinct exact
    /// counts sum to at most 15% of chunks and at most seven eighths of the
    /// dropped first-pass count sum. A saturated kept count selects full OR.
    fn ranked_cut(&self, kept: &[String], positive: &[String], total: usize) -> Option<Selection> {
        let keys: HashSet<_> = kept.iter().map(|word| word.to_ascii_lowercase()).collect();
        let mut postings = 0u128;
        for key in &keys {
            let &(count, cap) = self.terms.get(key)?;
            if count >= cap {
                return None;
            }
            postings += count as u128;
        }
        let positive: HashSet<_> = positive
            .iter()
            .map(|word| word.to_ascii_lowercase())
            .collect();
        let first_cap = total / 20 + 1;
        let mut dropped = 0u128;
        for key in positive.difference(&keys) {
            // A warm cache or the second pass can hold more than pass one read.
            dropped += self.terms.get(key)?.0.min(first_cap) as u128;
        }
        if postings * 100 > total as u128 * MAX_KEPT_PERCENT
            || postings * 8 > dropped * DROPPED_FACTOR_EIGHTHS
        {
            return None;
        }
        Some(Selection::Combined(queries::fts5_or_expr(kept)))
    }
}

// SQLite FTS5 §9.2.3: the averages record starts with the number of indexed
// documents, encoded as a SQLite varint. This primary-key lookup reads one row.
fn indexed_chunks(conn: &Connection) -> Result<usize> {
    let bytes: Vec<u8> = conn.query_row(
        "SELECT block FROM chunks_fts_data WHERE id=1 LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    let mut value = 0u64;
    for (i, b) in bytes.into_iter().take(9).enumerate() {
        if i == 8 {
            return Ok(usize::try_from((value << 8) | u64::from(b))?);
        }
        value = (value << 7) | u64::from(b & 127);
        if b < 128 {
            return Ok(usize::try_from(value)?);
        }
    }
    anyhow::bail!("missing document count in FTS averages record")
}

pub(super) fn data_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA main.data_version", [], |row| row.get(0))
}

pub(crate) fn is_interrupt(err: &anyhow::Error) -> bool {
    err.downcast_ref::<rusqlite::Error>()
        .and_then(|e| e.sqlite_error_code())
        == Some(rusqlite::ErrorCode::OperationInterrupted)
}

impl KeywordCache {
    // data_version tracks other connections. SQLite's update hook tracks this
    // connection's writes to chunks and their index, including trigger writes.
    // Install it lazily so an import-only process pays no per-row callback cost.
    fn watch(&self, conn: &mut Connection) -> Result<()> {
        if matches!(self.clock, Clock::Owner) && self.local_writes.get().is_none() {
            let writes = Arc::new(AtomicU64::new(0));
            let mark = writes.clone();
            conn.update_hook(Some(move |_, db: &str, table: &str, _| {
                if db == "main" && (table == "chunks" || table.starts_with("chunks_fts")) {
                    mark.fetch_add(1, Ordering::Relaxed);
                }
            }))?;
            let _ = self.local_writes.set(writes);
        }
        Ok(())
    }

    fn generation(&self, conn: &Connection) -> Result<Option<Generation>> {
        match self.clock {
            Clock::Owner => {
                let writes = self.local_writes.get().expect("watch installed");
                let schema = conn.query_row("PRAGMA main.schema_version", [], |row| row.get(0))?;
                Ok(Some((
                    data_version(conn)?,
                    schema,
                    writes.load(Ordering::Relaxed),
                )))
            }
            Clock::ReadLane {
                lane_version,
                owner,
            } if data_version(conn)? == lane_version => Ok(Some(owner)),
            _ => Ok(None),
        }
    }

    pub(super) fn fork(&self, owner: &mut Connection, lane_version: i64) -> Result<Self> {
        let clock = if owner.is_autocommit() && !all_terms() {
            self.watch(owner)?;
            self.generation(owner)?
                .map_or(Clock::Uncached, |owner| Clock::ReadLane {
                    lane_version,
                    owner,
                })
        } else {
            Clock::Uncached
        };
        Ok(Self {
            counts: self.counts.clone(),
            clock,
            local_writes: OnceLock::new(),
        })
    }

    fn select(&self, conn: &Connection, query: &str) -> Result<Option<Selection>> {
        let words = queries::fts5_query_words(query);
        let keys: HashSet<_> = words.iter().map(|w| w.to_ascii_lowercase()).collect();
        if all_terms() || keys.len() <= 1 || keys.len() > TERM_BUDGET {
            return Ok(None);
        }
        let generation = self.generation(conn)?;
        let mut local = Counts {
            generation,
            ..Counts::default()
        };
        if generation.is_some() {
            let shared = self
                .counts
                .lock()
                .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            if shared.generation == generation {
                local.chunks = shared.chunks;
                for key in keys {
                    if let Some(value) = shared.terms.get(&key) {
                        local.terms.insert(key, *value);
                    }
                }
            }
        }
        let floor = LARGE_CORPUS;
        #[cfg(test)]
        let floor = tests::FLOOR.get().unwrap_or(floor);
        // All SQLite reads happen outside the shared cache mutex.
        let expr = local.select(conn, &words, floor)?;
        if generation.is_some() {
            let mut shared = self
                .counts
                .lock()
                .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            if generation >= shared.generation {
                if generation != shared.generation
                    || shared.terms.len() + local.terms.len() > MAX_CACHED_TERMS
                {
                    shared.terms.clear();
                }
                shared.generation = generation;
                shared.chunks = local.chunks;
                shared
                    .terms
                    .extend(local.terms.into_iter().filter(|(key, _)| key.len() <= 256));
            }
        }
        Ok(expr)
    }
}

fn all_terms() -> bool {
    std::env::var_os("CSR_KEYWORD_ALL_TERMS").as_deref() == Some("1".as_ref())
}

pub fn fts5_search(
    conn: &Connection,
    query: &str,
    limit: usize,
    project: Option<&str>,
) -> Result<Vec<(ConversationChunk, usize, f64)>> {
    fts5_search_in_window(conn, query, limit, project, None)
}

/// Apply the optional date window before ranking and limiting FTS candidates.
pub fn fts5_search_in_window(
    conn: &Connection,
    query: &str,
    limit: usize,
    project: Option<&str>,
    window: Option<(&str, &str)>,
) -> Result<Vec<(ConversationChunk, usize, f64)>> {
    let Some(fts_query) = queries::fts5_match_expr(query) else {
        return Ok(Vec::new());
    };
    queries::fts5_search_matched(conn, &fts_query, limit, project, window)
}

pub fn fts5_search_projects(
    conn: &Connection,
    query: &str,
    limit: usize,
    projects: &[&str],
) -> Result<Vec<Vec<(ConversationChunk, usize, f64)>>> {
    queries::search_projects_matched(conn, queries::fts5_match_expr(query), limit, projects)
}

impl Storage {
    /// Share the document-frequency cache only with the reader that ranks
    /// chunk keywords. Other read lanes have no need to sample either version.
    pub(crate) fn open_keyword_lane(&self) -> Result<Option<Self>> {
        self.open_lane(rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, !all_terms())
    }

    pub(super) fn lane_keyword_cache(
        &self,
        lane: &Connection,
        share: bool,
    ) -> Result<Option<KeywordCache>> {
        if !share {
            return Ok(Some(KeywordCache::default()));
        }
        // Sample the lane first. An intervening commit changes its version
        // before the ranking transaction. Only owner PRAGMAs take its guard.
        let lane_version = data_version(lane)?;
        let mut owner = self.conn.lock()?;
        if !owner.is_autocommit() {
            return Ok(None);
        }
        self.keyword_cache.fork(&mut owner, lane_version).map(Some)
    }

    pub fn fts5_search(
        &self,
        query: &str,
        limit: usize,
        project: Option<&str>,
    ) -> Result<Vec<(ConversationChunk, usize, f64)>> {
        self.fts5_search_in_window(query, limit, project, None)
    }

    pub fn fts5_search_projects(
        &self,
        query: &str,
        limit: usize,
        projects: &[&str],
    ) -> Result<Vec<Vec<Hit>>> {
        self.with_connection(|conn| fts5_search_projects(conn, query, limit, projects))
    }

    pub fn fts5_search_in_window(
        &self,
        query: &str,
        limit: usize,
        project: Option<&str>,
        window: Option<(&str, &str)>,
    ) -> Result<Vec<Hit>> {
        self.with_connection(|conn| fts5_search_in_window(conn, query, limit, project, window))
    }

    fn recall_window<T>(
        &self,
        query: &str,
        rank: impl Fn(&Connection, Option<String>) -> Result<T>,
        short: impl Fn(&T) -> bool,
    ) -> Result<T> {
        let full = queries::fts5_match_expr(query);
        if all_terms() || full.is_none() {
            return self.with_connection(|conn| rank(conn, full));
        }
        let lane = if matches!(self.keyword_cache.clock, Clock::Owner) {
            match self.open_keyword_lane() {
                Ok(Some(lane)) => Some(lane),
                Err(e) if is_interrupt(&e) => return Err(e),
                _ => return self.with_connection(|conn| rank(conn, full)),
            }
        } else {
            None
        };
        let reader = lane.as_ref().unwrap_or(self);
        let mut conn = reader.conn.lock()?;
        if !conn.is_autocommit() {
            return rank(&conn, full);
        }
        let tx = conn.transaction()?;
        let reduced = match reader.keyword_cache.select(&tx, query) {
            Ok(expr) => expr
                .zip(full.as_deref())
                .map(|(selection, full)| selection.ranked(full)),
            Err(e) if is_interrupt(&e) => return Err(e),
            Err(_) => None,
        };
        let rows = if reduced.is_some() && reduced != full {
            let rows = rank(&tx, reduced)?;
            if short(&rows) {
                rank(&tx, full)?
            } else {
                rows
            }
        } else {
            rank(&tx, full)?
        };
        tx.commit()?;
        Ok(rows)
    }

    pub(crate) fn recall_fts_window(
        &self,
        query: &str,
        limit: usize,
        project: Option<&str>,
        window: Option<(&str, &str)>,
    ) -> Result<Vec<Hit>> {
        self.recall_window(
            query,
            |conn, expr| match expr {
                Some(expr) => queries::fts5_search_matched(conn, &expr, limit, project, window),
                None => Ok(Vec::new()),
            },
            |rows| rows.len() < limit,
        )
    }

    pub(crate) fn recall_fts_projects(
        &self,
        query: &str,
        limit: usize,
        projects: &[&str],
    ) -> Result<Vec<Vec<Hit>>> {
        self.recall_window(
            query,
            |conn, expr| queries::search_projects_matched(conn, expr, limit, projects),
            |windows| windows.iter().any(|rows| rows.len() < limit),
        )
    }
}

#[cfg(test)]
#[path = "chunk_keyword_tests.rs"]
mod tests;

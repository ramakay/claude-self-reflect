//! At 20,000 chunks, exclude quoted phrases found in more than 5% of rows.
//! Keep the two rarest if all are common. CSR_KEYWORD_ALL_TERMS=1 selects
//! the original full OR. The index supplies its own stemming and phrase rules.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;
use rusqlite::Connection;

use super::{queries, Storage};
use crate::import::ConversationChunk;

const LARGE_CORPUS: usize = 20_000;
const MAX_CACHED_TERMS: usize = 4096;

// External commits, schema changes, and writes to chunk data on the owner.
type Generation = (i64, i64, u64);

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
    // data_version values are comparable only on the same connection.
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
    // (count, limit used). A saturated probe proves only a lower bound.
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
        let n = queries::fts5_chunk_doc_count(conn, word, cap)?;
        if key.len() <= 256 {
            if self.terms.len() >= MAX_CACHED_TERMS {
                self.terms.clear();
            }
            self.terms.insert(key, (n, cap));
        }
        Ok(n)
    }

    fn select(&mut self, conn: &Connection, words: &[String], floor: usize) -> Result<String> {
        let total = match self.chunks {
            Some(n) => n,
            None => {
                let n: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?;
                let n = usize::try_from(n)?;
                self.chunks = Some(n);
                n
            }
        };
        if total < floor {
            return Ok(queries::fts5_or_expr(words));
        }
        let threshold = total / 20;
        let mut kept = Vec::new();
        for word in words {
            if self.frequency(conn, word, threshold + 1)? <= threshold {
                kept.push(word.clone());
            }
        }
        if kept.is_empty() {
            // The capped counts tied. Rank distinct words by their full phrase
            // counts only on this path, breaking ties by original position.
            let mut seen = std::collections::HashSet::new();
            let distinct: Vec<_> = words
                .iter()
                .filter(|word| seen.insert(word.to_ascii_lowercase()))
                .collect();
            if distinct.len() <= 2 {
                kept.extend(distinct.into_iter().cloned());
            } else {
                let mut best: Vec<(usize, &String)> = Vec::with_capacity(3);
                for word in distinct {
                    // A later tie loses, so stop counting at the runner-up.
                    let cap = best.get(1).map_or(i64::MAX as usize, |&(n, _)| n);
                    let n = self.frequency(conn, word, cap)?;
                    if best.len() < 2 || n < cap {
                        best.push((n, word));
                        best.sort_by_key(|&(count, _)| count);
                        best.truncate(2);
                    }
                }
                kept.extend(best.into_iter().map(|(_, word)| word.clone()));
            }
        }
        Ok(queries::fts5_or_expr(&kept))
    }
}

fn data_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA main.data_version", [], |row| row.get(0))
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

    /// A read-only lane may share the owner's counts while its own snapshot
    /// still matches. Read its version BEFORE sampling the owner, then compare
    /// it again in the transaction that counts. Any intervening commit forces
    /// a fresh count. Writable lanes have their own cache.
    pub(super) fn read_lane(&self, owner: &mut Connection, lane: &Connection) -> Self {
        let mut sample = || -> Result<Clock> {
            if !owner.is_autocommit() || all_terms() {
                return Ok(Clock::Uncached);
            }
            self.watch(owner)?;
            let lane_version = data_version(lane)?;
            Ok(match self.generation(owner)? {
                Some(owner) => Clock::ReadLane {
                    lane_version,
                    owner,
                },
                None => Clock::Uncached,
            })
        };
        Self {
            counts: self.counts.clone(),
            clock: sample().unwrap_or(Clock::Uncached),
            local_writes: OnceLock::new(),
        }
    }

    fn select(&self, conn: &mut Connection, words: &[String], floor: usize) -> Result<String> {
        if !conn.is_autocommit() {
            return Counts::default().select(conn, words, floor);
        }
        self.watch(conn)?;
        let tx = conn.transaction()?;
        let expr = if let Some(generation) = self.generation(&tx)? {
            let mut counts = self
                .counts
                .lock()
                .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            if Some(generation) != counts.generation {
                counts.chunks = None;
                counts.terms.clear();
                counts.generation = Some(generation);
            }
            counts.select(&tx, words, floor)?
        } else {
            Counts::default().select(&tx, words, floor)?
        };
        tx.commit()?;
        Ok(expr)
    }

    fn match_expr(&self, conn: &mut Connection, query: &str) -> Option<String> {
        expression(query, |words, floor| self.select(conn, words, floor))
    }
}

fn all_terms() -> bool {
    std::env::var_os("CSR_KEYWORD_ALL_TERMS").as_deref() == Some("1".as_ref())
}

pub(crate) fn match_expr(conn: &Connection, query: &str) -> Option<String> {
    expression(query, |words, floor| {
        Counts::default().select(conn, words, floor)
    })
}

fn expression(
    query: &str,
    select: impl FnOnce(&[String], usize) -> Result<String>,
) -> Option<String> {
    let words = queries::fts5_query_words(query);
    if words.is_empty() {
        return None;
    }
    if all_terms() || words.len() == 1 {
        return Some(queries::fts5_or_expr(&words));
    }
    let floor = LARGE_CORPUS;
    #[cfg(test)]
    let floor = tests::FLOOR.get().unwrap_or(floor);
    Some(select(&words, floor).unwrap_or_else(|_| queries::fts5_or_expr(&words)))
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
    let Some(fts_query) = match_expr(conn, query) else {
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
    queries::search_projects_matched(conn, match_expr(conn, query), limit, projects)
}

impl Storage {
    /// Share the document-frequency cache only with the reader that ranks
    /// chunk keywords. Other read lanes have no need to sample either version.
    pub(crate) fn open_keyword_lane(&self) -> Result<Option<Self>> {
        self.open_lane(rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, true)
    }

    pub fn fts5_search(
        &self,
        query: &str,
        limit: usize,
        project: Option<&str>,
    ) -> Result<Vec<(ConversationChunk, usize, f64)>> {
        self.fts5_search_in_window(query, limit, project, None)
    }

    /// [`Self::fts5_search`] for several projects with ONE ranking pass; see
    /// `queries::fts5_search_projects`.
    pub fn fts5_search_projects(
        &self,
        query: &str,
        limit: usize,
        projects: &[&str],
    ) -> Result<Vec<Vec<(ConversationChunk, usize, f64)>>> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let expr = self.keyword_cache.match_expr(&mut conn, query);
        queries::search_projects_matched(&conn, expr, limit, projects)
    }

    pub fn fts5_search_in_window(
        &self,
        query: &str,
        limit: usize,
        project: Option<&str>,
        window: Option<(&str, &str)>,
    ) -> Result<Vec<(ConversationChunk, usize, f64)>> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let Some(expr) = self.keyword_cache.match_expr(&mut conn, query) else {
            return Ok(Vec::new());
        };
        queries::fts5_search_matched(&conn, &expr, limit, project, window)
    }
}

#[cfg(test)]
#[path = "chunk_keyword_tests.rs"]
mod tests;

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
// Per recall storage call, including opening a private reader, transaction,
// metadata and both rankings (two SELECTs each for a project family).
#[cfg(test)]
const MAX_KEYWORD_STATEMENTS: usize = 2 * TERM_BUDGET + 18;

type Generation = (i64, i64, u64);
type Hit = (ConversationChunk, usize, f64);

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
    ) -> Result<Option<String>> {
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
            return Ok(Some(queries::fts5_or_expr(&rare)));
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
            return Ok(Some(queries::fts5_or_expr(&positive)));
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
            return Ok(Some(queries::fts5_or_expr(&positive)));
        }
        exact.sort_by_key(|&(count, _)| count);
        // Different frequencies prove these phrases have different postings.
        // Equal counts cannot distinguish two words from two spellings of
        // one Porter/unicode61 term. In that case retain every positive word.
        if exact[0].0 == exact[1].0 || exact.get(2).is_some_and(|third| third.0 == exact[1].0) {
            return Ok(Some(queries::fts5_or_expr(&positive)));
        }
        Ok(Some(queries::fts5_or_expr(&[
            exact[0].1.clone(),
            exact[1].1.clone(),
        ])))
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
    Ok(usize::try_from(sqlite_varint(&mut bytes.as_slice())?)?)
}

/// SQLite FTS5 §9.1: seven bits per byte, except the ninth uses all eight.
pub(super) fn sqlite_varint(bytes: &mut &[u8]) -> Result<u64> {
    let mut value = 0u64;
    for i in 0..9 {
        let (&b, rest) = bytes
            .split_first()
            .ok_or_else(|| anyhow::anyhow!("truncated FTS5 varint"))?;
        *bytes = rest;
        if i == 8 {
            return Ok((value << 8) | u64::from(b));
        }
        value = (value << 7) | u64::from(b & 127);
        if b < 128 {
            return Ok(value);
        }
    }
    unreachable!()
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

    fn select(&self, conn: &Connection, query: &str) -> Result<Option<String>> {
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

/// Projects with at most this many chunks together are ranked by rowid. The
/// join scores and sorts every match in the whole store, then reads the chunk
/// row of each until every project is full. A small project never fills, so
/// that is seconds of work for a few rows.
const FEW_ROWS: usize = 20_000;

/// (rowid, bm25) of the first `limit` matches of each project, best first.
pub(super) fn rank_projects(
    conn: &Connection,
    expr: &str,
    limit: usize,
    projects: &[&str],
) -> Result<Vec<Vec<(i64, f64)>>> {
    let wanted = serde_json::to_string(projects)?;
    if let Some(few) = few_rows(conn, &wanted, projects)? {
        return rank_few(conn, expr, limit, projects.len(), &few);
    }
    // A large project often comes with many small aliases. Those never fill,
    // so they are ranked by rowid and only the large ones go through the join.
    let (small, large) = by_size(conn, projects)?;
    let mut kept = vec![Vec::new(); projects.len()];
    for (slots, direct) in [(small, true), (large, false)] {
        if slots.is_empty() {
            continue;
        }
        let names: Vec<&str> = slots.iter().map(|slot| projects[*slot]).collect();
        let wanted = serde_json::to_string(&names)?;
        let few = if direct {
            few_rows(conn, &wanted, &names)?
        } else {
            None
        };
        let hits = match few {
            Some(few) => rank_few(conn, expr, limit, names.len(), &few)?,
            None => rank_joined(conn, expr, limit, &names, &wanted)?,
        };
        for (slot, hits) in slots.into_iter().zip(hits) {
            kept[slot] = hits;
        }
    }
    Ok(kept)
}

/// The places of the smallest projects that hold at most [`FEW_ROWS`] chunks
/// together, and the places of the rest. A repeated name keeps its first place.
fn by_size(conn: &Connection, projects: &[&str]) -> Result<(Vec<usize>, Vec<usize>)> {
    let mut stmt = conn.prepare_cached(
        "SELECT COUNT(*) FROM (SELECT 1 FROM chunks WHERE project_name = ?1 LIMIT ?2)",
    )?;
    let mut sizes = Vec::new();
    for (slot, name) in projects.iter().enumerate() {
        if !projects[..slot].contains(name) {
            let size: i64 =
                stmt.query_row(rusqlite::params![name, FEW_ROWS as i64 + 1], |r| r.get(0))?;
            sizes.push((size as usize, slot));
        }
    }
    sizes.sort_unstable();
    let mut total = 0;
    let cut = sizes
        .iter()
        .take_while(|(size, _)| {
            total += size;
            total <= FEW_ROWS
        })
        .count();
    let large = sizes.split_off(cut);
    let slots = |sizes: Vec<(usize, usize)>| sizes.into_iter().map(|(_, slot)| slot).collect();
    Ok((slots(sizes), slots(large)))
}

/// The unary plus keeps `rowid` a plain filter: the index is walked once and a
/// row outside `few` is dropped before it is scored.
fn rank_few(
    conn: &Connection,
    expr: &str,
    limit: usize,
    slots: usize,
    few: &HashMap<i64, usize>,
) -> Result<Vec<Vec<(i64, f64)>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT rowid, bm25(chunks_fts) FROM chunks_fts
         WHERE chunks_fts MATCH ?1 AND +rowid IN (SELECT value FROM json_each(?2))",
    )?;
    let rowids = serde_json::to_string(&few.keys().collect::<Vec<_>>())?;
    let mut rows = stmt.query([expr, &rowids])?;
    let mut kept = vec![Vec::new(); slots];
    while let Some(row) = rows.next()? {
        let rowid: i64 = row.get(0)?;
        kept[few[&rowid]].push((rowid, row.get::<_, f64>(1)?));
    }
    for hits in &mut kept {
        hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        hits.truncate(limit);
    }
    Ok(kept)
}

fn rank_joined(
    conn: &Connection,
    expr: &str,
    limit: usize,
    projects: &[&str],
    wanted: &str,
) -> Result<Vec<Vec<(i64, f64)>>> {
    let mut kept: Vec<Vec<(i64, f64)>> = vec![Vec::new(); projects.len()];
    let mut stmt = conn.prepare_cached(
        "SELECT c.rowid, c.project_name, bm25(chunks_fts)
         FROM chunks c
         JOIN chunks_fts fts ON fts.rowid = c.rowid
         WHERE chunks_fts MATCH ?1
           AND c.project_name IN (SELECT value FROM json_each(?2))
         ORDER BY fts.rank",
    )?;
    let mut rows = stmt.query([expr, wanted])?;
    let mut open = projects.len();
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        let Some(slot) = projects.iter().position(|p| *p == name) else {
            continue;
        };
        if kept[slot].len() >= limit {
            continue;
        }
        kept[slot].push((row.get(0)?, row.get(2)?));
        if kept[slot].len() == limit {
            open -= 1;
            if open == 0 {
                break;
            }
        }
    }
    Ok(kept)
}

/// The rowids of `projects`, each with its place in the list, or `None` when
/// there are more than [`FEW_ROWS`].
fn few_rows(
    conn: &Connection,
    wanted: &str,
    projects: &[&str],
) -> Result<Option<HashMap<i64, usize>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT rowid, project_name FROM chunks
         WHERE project_name IN (SELECT value FROM json_each(?1)) LIMIT ?2",
    )?;
    let mut rows = stmt.query(rusqlite::params![wanted, FEW_ROWS as i64 + 1])?;
    let mut few = HashMap::new();
    while let Some(row) = rows.next()? {
        let name = row.get_ref(1)?.as_str()?;
        if let Some(slot) = projects.iter().position(|project| *project == name) {
            few.insert(row.get(0)?, slot);
        }
    }
    Ok((few.len() <= FEW_ROWS).then_some(few))
}

/// Whether the first `limit` rows of each of `windows` leave the caller's page
/// short: fewer than `limit` rows in all, or copies of too few texts. A page
/// shows one row per text, and callers read at least four rows for each.
fn short_of_a_page(windows: &[Vec<Hit>], limit: usize) -> bool {
    let first = || windows.iter().flat_map(|window| window.iter().take(limit));
    if limit == 0 || first().count() < limit {
        return limit > 0;
    }
    let mut texts = HashSet::new();
    !first().any(|(chunk, _, _)| {
        let words = chunk.content.split_whitespace();
        texts.insert(words.collect::<Vec<_>>().join(" ").to_lowercase());
        texts.len() >= limit.div_ceil(4)
    })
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
            Ok(expr) => expr,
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

    /// `projects` count as one search, as every project does without a scope:
    /// the full expression runs when together they are [`short_of_a_page`]. A
    /// small alias is nearly always short on its own, and the scores of two
    /// expressions do not compare, so it gets no second read.
    pub(crate) fn recall_fts_projects(
        &self,
        query: &str,
        limit: usize,
        projects: &[&str],
    ) -> Result<Vec<Vec<Hit>>> {
        self.recall_window(
            query,
            |conn, expr| queries::search_projects_matched(conn, expr, limit, projects),
            |windows| short_of_a_page(windows, limit),
        )
    }

    /// The windows of [`Self::recall_fts_window`] or, with `projects`, of
    /// [`Self::recall_fts_projects`], read on to `depth` rows in the one MATCH.
    /// `limit` alone decides whether the reduced expression was enough, so the
    /// first `limit` rows are the rows those two return.
    pub(crate) fn recall_fts_deep(
        &self,
        query: &str,
        limit: usize,
        depth: usize,
        projects: Option<&[&str]>,
    ) -> Result<Vec<Vec<Hit>>> {
        let depth = depth.max(limit);
        self.recall_window(
            query,
            |conn, expr| match (expr, projects) {
                (expr, Some(projects)) => {
                    queries::search_projects_matched(conn, expr, depth, projects)
                }
                (Some(expr), None) => Ok(vec![queries::fts5_search_matched(
                    conn, &expr, depth, None, None,
                )?]),
                (None, None) => Ok(vec![Vec::new()]),
            },
            |windows| match projects {
                Some(_) => short_of_a_page(windows, limit),
                None => windows.iter().map(Vec::len).sum::<usize>() < limit,
            },
        )
    }

    /// The chunks one FTS5 expression selects, best BM25 first, at most `limit`
    /// over the whole of `projects` (`None` searches every project). The
    /// expression runs as given: the document-frequency selection above reads
    /// words, and a quoted phrase must stay whole.
    pub(crate) fn recall_phrase(
        &self,
        expr: &str,
        limit: usize,
        projects: Option<&[&str]>,
    ) -> Result<Vec<Hit>> {
        self.with_connection(|conn| {
            let Some(projects) = projects else {
                return queries::fts5_search_matched(conn, expr, limit, None, None);
            };
            let windows =
                queries::search_projects_matched(conn, Some(expr.to_owned()), limit, projects)?;
            let mut rows: Vec<Hit> = windows.into_iter().flatten().collect();
            rows.sort_by(|left, right| {
                left.2
                    .total_cmp(&right.2)
                    .then_with(|| left.0.id.cmp(&right.0.id))
            });
            rows.truncate(limit);
            Ok(rows)
        })
    }
}

#[cfg(test)]
#[path = "chunk_keyword_tests.rs"]
mod tests;

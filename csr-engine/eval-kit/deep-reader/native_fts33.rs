//! In-memory lexical ranks for a caller-scoped passage corpus.
//!
//! The tokenization, table shape, insertion order and ranking expression mirror
//! `PassageReader._lexical`. Only the supplied eligible rows enter the index.

use regex::Regex;
use rusqlite::{params, Connection, Error, Result};
use std::collections::BTreeSet;
use std::sync::OnceLock;

const MAX_RESULTS: usize = 80;
const MAX_QUERIES: usize = 4;

fn query_terms(query: &str) -> String {
    static WORDS: OnceLock<Regex> = OnceLock::new();
    // Python's Unicode [^\W_]+ is an alphanumeric run without underscores.
    let words = WORDS.get_or_init(|| Regex::new(r"[\p{L}\p{N}]+").expect("valid word pattern"));
    let lower = query.to_lowercase();
    let terms: BTreeSet<&str> = words.find_iter(&lower).map(|m| m.as_str()).collect();
    terms
        .into_iter()
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub struct NativeFts {
    connection: Connection,
}

impl NativeFts {
    /// Create one reusable index from corpus rows in strictly increasing raw
    /// index order. The eligibility bit comes from the caller's scope check.
    /// Excluded rows are never inserted, even if they contain matching terms.
    pub fn new<'a>(docs: impl IntoIterator<Item = (usize, &'a str, bool)>) -> Result<Self> {
        let mut connection = Connection::open_in_memory()?;
        connection.execute_batch(
            "PRAGMA temp_store=MEMORY;
             CREATE VIRTUAL TABLE msgs USING fts5(content,k unindexed);",
        )?;
        let transaction = connection.transaction()?;
        {
            let mut insert = transaction.prepare("INSERT INTO msgs VALUES (?1, ?2)")?;
            let mut previous = None;
            for (index, text, eligible) in docs {
                if previous.is_some_and(|previous| index <= previous) {
                    return Err(Error::InvalidQuery);
                }
                previous = Some(index);
                if !eligible {
                    continue;
                }
                let key = i64::try_from(index).map_err(|_| Error::InvalidQuery)?;
                insert.execute(params![text, key])?;
            }
        }
        transaction.commit()?;
        Ok(Self { connection })
    }

    /// Rank the eligible rows with SQLite FTS5 BM25. Return original corpus
    /// indices, in SQLite's native rank order, at the requested bound (0..80).
    pub fn rank(&self, query: &str, limit: usize) -> Result<Vec<usize>> {
        if limit > MAX_RESULTS {
            return Err(Error::InvalidQuery);
        }
        let terms = query_terms(query);
        if limit == 0 || terms.is_empty() {
            return Ok(Vec::new());
        }
        // Preserve the original FTS5 rank-only ordering. Equal scores retain
        // the same traversal order as the Python table built from these rows.
        let mut statement = self
            .connection
            .prepare_cached("SELECT k FROM msgs WHERE msgs MATCH ?1 ORDER BY rank LIMIT ?2")?;
        let rows = statement.query_map(params![terms, limit as i64], |row| row.get::<_, i64>(0))?;
        rows.map(|row| usize::try_from(row?).map_err(|_| Error::InvalidQuery))
            .collect()
    }

    /// Compute the second-pass lexical legs in input order, at 80 per query.
    pub fn rank_queries(&self, queries: &[&str]) -> Result<Vec<Vec<usize>>> {
        if queries.len() > MAX_QUERIES {
            return Err(Error::InvalidQuery);
        }
        queries
            .iter()
            .map(|query| self.rank(query, MAX_RESULTS))
            .collect()
    }
}

#[cfg(test)]
#[path = "native_fts33_tests.rs"]
mod tests;

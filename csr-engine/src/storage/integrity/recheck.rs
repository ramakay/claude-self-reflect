//! `PRAGMA integrity_check` on a connection that has been open for a while.
//!
//! FTS5 keeps the record of an index's segments in memory, once for each connection. It compares
//! that record with the store only when a query or a write on the table begins
//! (`sqlite3Fts5IndexReset`), and its part of the integrity check (`fts5IntegrityMethod`, SQLite
//! 3.44 to 3.54.1) begins neither. So when this connection has read or checked a keyword table and
//! another program has written to it since, the check compares today's table with yesterday's
//! record and reports damage in a healthy store. The daemon's second check, a day after its first,
//! met this.
//!
//! So each keyword table is read once before the check, in the same transaction, which brings the
//! record up to date. A failure that is left is checked once more on a connection of its own,
//! which has no memory at all. Only that answer is reported.

use super::{run_sqlite_check, Connection, OpenFlags, Result, SqliteCheck, DEFAULT_BUSY_TIMEOUT};

pub(super) fn check(conn: &Connection) -> Result<SqliteCheck> {
    let first = {
        // One transaction: no other program's write can come between the reading and the check.
        let _reading = conn.unchecked_transaction()?;
        read_keyword_tables(conn);
        run_sqlite_check(conn)?
    };
    Ok(confirm(conn, first))
}

fn read_keyword_tables(conn: &Connection) {
    let keyword = "type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%USING fts5%'";
    for name in schema_names(conn, keyword) {
        let read = format!("SELECT rowid FROM {name} LIMIT 1");
        // What is wrong with the table is for the check to say.
        let _ = conn.query_row(&read, [], |_| Ok(()));
    }
}

/// The answer to report. A failure stands unless a new connection to the same file finds nothing;
/// a store in memory has no second connection, and a check without an answer clears nothing.
pub(super) fn confirm(conn: &Connection, first: SqliteCheck) -> SqliteCheck {
    if first == SqliteCheck::Ok {
        return first;
    }
    match fresh(conn).map(|fresh| run_sqlite_check(&fresh)) {
        Some(Ok(second)) => {
            if second == SqliteCheck::Ok {
                tracing::warn!(
                    "integrity_check failed on a connection that was open for a while and passed \
                     on a new one: the store is healthy"
                );
            }
            second
        }
        Some(Err(_)) | None => first,
    }
}

fn fresh(conn: &Connection) -> Option<Connection> {
    let path = conn.path().filter(|path| !path.is_empty())?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let fresh = Connection::open_with_flags(path, flags).ok()?;
    fresh.busy_timeout(DEFAULT_BUSY_TIMEOUT).ok()?;
    Some(fresh)
}

/// The words by which SQLite's failure rows are told apart, the more exact first. These words are
/// what we log, never the row: a row can hold a value from the store.
const KINDS: [&str; 34] = [
    "fts5: checksum mismatch",
    "fts5: corruption found reading blob",
    "fts5: corruption on page",
    "fts5: corrupt structure record",
    "fts5: corruption in table",
    "malformed inverted index for fts5 table",
    "unable to validate the inverted index for fts5 table",
    "wrong # of entries in index",
    "missing from index",
    "values differ from index",
    "non-unique entry in index",
    "stores an imprecise floating-point value",
    "rowid not at end-of-record",
    "row not in primary key order",
    "null value in",
    "numeric value in",
    "text value in",
    "check constraint failed in",
    "invalid page number",
    "2nd reference to page",
    "failed to read ptrmap",
    "bad ptr map entry",
    "failed to get page",
    "freelist leaf count too big",
    "but should be",
    "unable to get the page",
    "btree depth exceeds",
    "btreeinitpage() returns error",
    "free space corruption",
    "out of range",
    "out of order",
    "never used",
    "multiple uses for byte",
    "in database",
];

/// Failure rows by kind and by the name of the table or index, for the log.
pub(super) fn named<S: AsRef<str>>(conn: &Connection, rows: &[S]) -> String {
    let known = schema_names(conn, "type IN ('table', 'index')");
    let mut found: Vec<(String, usize)> = Vec::new();
    for row in rows {
        let row = row.as_ref();
        let low = row.to_ascii_lowercase();
        let kind = KINDS.into_iter().find(|kind| low.contains(kind));
        let kind = kind.unwrap_or("a kind this build does not know");
        let mut words = row.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
        let what = match words.find(|word| known.iter().any(|name| name == word)) {
            Some(name) => format!("{kind}: {name}"),
            None => kind.to_string(),
        };
        match found.iter_mut().find(|(seen, _)| *seen == what) {
            Some((_, times)) => *times += 1,
            None => found.push((what, 1)),
        }
    }
    let shown = found.iter().take(8);
    let mut text: Vec<String> = shown.map(|(what, n)| format!("{what} (x{n})")).collect();
    if found.len() > text.len() {
        text.push(format!("{} more kinds", found.len() - text.len()));
    }
    text.join("; ")
}

/// The names our own schema gave to `what`. In a file whose schema is damaged a name could be
/// anything, so one that is not shaped like a name is left out.
fn schema_names(conn: &Connection, what: &str) -> Vec<String> {
    let names = || -> rusqlite::Result<Vec<String>> {
        let mut find = conn.prepare(&format!("SELECT name FROM sqlite_schema WHERE {what}"))?;
        let names = find.query_map([], |row| row.get(0))?;
        names.collect()
    };
    let shaped = |name: &String| {
        (1..=64).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    names()
        .unwrap_or_default()
        .into_iter()
        .filter(shaped)
        .collect()
}

#[cfg(test)]
#[path = "recheck_tests.rs"]
mod tests;

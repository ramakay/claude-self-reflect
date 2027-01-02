//! Repair the FTS5 averages record independently of the postings. The only
//! FTS5 command that recomputes the totals is `rebuild`, which holds a write
//! transaction while it tokenizes all of `chunks`. The on-disk format of this
//! one record and docsize is specified in SQLite's FTS5 documentation,
//! sections 9.1, 9.2.3 and 9.3: https://www.sqlite.org/fts5.html#data_structures
//! A deferred snapshot measures the discrepancy, which ordinary FTS inserts
//! and deletes preserve. A separate short immediate transaction subtracts it
//! from the latest averages. Engine rebuilds advance a generation in meta
//! in their own transaction. The schema cookie also protects against dropping
//! or replacing the FTS table. A successful repair advances the generation,
//! so two repairers cannot subtract the same offset twice. A fresh snapshot
//! verifies every attempt, including an external rebuild with no generation
//! update: its resulting opposite offset is corrected by the next attempt.

use super::super::chunk_keyword::sqlite_varint as varint;
use super::super::{queries, Storage};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

const GENERATION: &str = "integrity_fts_totals_generation";
pub(super) const LAST_GOOD: &str = "integrity_fts_totals_last_good";
pub(super) const NEXT_TRY: &str = "integrity_fts_totals_next_try";
const RETRIES: usize = 3;

fn present(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='chunks_fts_docsize')",
        [],
        |row| row.get(0),
    )?)
}

fn counter(conn: &Connection) -> Result<i64> {
    let counter: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key=?1", [GENERATION], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(counter.as_deref().unwrap_or("0").parse()?)
}

fn generation(conn: &Connection) -> Result<(i64, i64)> {
    let schema = conn.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    Ok((schema, counter(conn)?))
}

fn bump_generation(conn: &Connection) -> Result<()> {
    ensure!(
        !conn.is_autocommit(),
        "FTS generation requires a transaction"
    );
    let next = counter(conn)?
        .checked_add(1)
        .context("FTS generation overflow")?;
    queries::set_meta(conn, GENERATION, &next.to_string())
}

/// All engine rebuild callers already own a transaction or savepoint.
pub(in crate::storage) fn rebuild_chunks_fts(conn: &Connection) -> Result<()> {
    ensure!(!conn.is_autocommit(), "FTS rebuild requires a transaction");
    conn.execute("INSERT INTO chunks_fts(chunks_fts) VALUES('rebuild')", [])?;
    bump_generation(conn)
}

/// Only unreleased development stores could contain this trigger. Remove it
/// on setup or repair so defensive SQLite clients can open them again.
pub(in crate::storage) fn drop_old_guard(conn: &Connection) -> Result<()> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='csr_fts_totals_rebuilt')",
        [],
        |row| row.get(0),
    )?;
    if exists {
        conn.execute_batch("DROP TRIGGER IF EXISTS csr_fts_totals_rebuilt")?;
    }
    Ok(())
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    let mut reversed = [0; 9];
    let mut count = 1;
    if value > 0x00ff_ffff_ffff_ffff {
        reversed[0] = value as u8;
        value >>= 8;
        for byte in &mut reversed[1..] {
            *byte = (value as u8 & 0x7f) | 0x80;
            value >>= 7;
        }
        count = 9;
    } else {
        reversed[0] = value as u8 & 0x7f;
        value >>= 7;
        while value != 0 {
            reversed[count] = (value as u8 & 0x7f) | 0x80;
            count += 1;
            value >>= 7;
        }
    }
    out.extend(reversed[..count].iter().rev());
}

fn averages(mut bytes: &[u8]) -> Result<(u64, u64)> {
    // A freshly created, empty FTS5 index has an empty averages blob.
    if bytes.is_empty() {
        return Ok((0, 0));
    }
    let rows = varint(&mut bytes)?;
    let tokens = varint(&mut bytes)?;
    ensure!(
        bytes.is_empty(),
        "expected a one-column FTS5 averages record"
    );
    Ok((rows, tokens))
}

struct Measurement {
    generation: (i64, i64),
    stored_rows: u64,
    stored_tokens: u64,
    chunks: u64,
    documents: u64,
    tokens: u64,
    reconciled: bool,
}

impl Measurement {
    fn offset(&self) -> (i128, i128) {
        (
            i128::from(self.stored_rows) - i128::from(self.documents),
            i128::from(self.stored_tokens) - i128::from(self.tokens),
        )
    }

    fn log(&self, repaired: bool) {
        let (row_difference, token_difference) = self.offset();
        tracing::warn!(stored_rows = self.stored_rows, documents = self.documents,
            chunks = self.chunks, stored_tokens = self.stored_tokens, tokens = self.tokens,
            %row_difference, %token_difference, repaired, "keyword-index averages mismatch");
    }
}

fn measure(conn: &Connection, after_measure: &mut impl FnMut()) -> Result<Measurement> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?;
    let generation = generation(&tx)?;
    let block: Vec<u8> = tx
        .query_row("SELECT block FROM chunks_fts_data WHERE id=1", [], |row| {
            row.get(0)
        })
        .optional()?
        .context("missing FTS5 averages record")?;
    let (stored_rows, stored_tokens) = averages(&block)?;
    let chunks = u64::try_from(tx.query_row("SELECT count(*) FROM chunks", [], |row| {
        row.get::<_, i64>(0)
    })?)?;
    let (mut documents, mut tokens) = (0u64, 0u64);
    {
        let mut stmt = tx.prepare("SELECT sz FROM chunks_fts_docsize")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let mut size = row.get_ref(0)?.as_blob()?;
            tokens = tokens
                .checked_add(varint(&mut size)?)
                .context("FTS5 token total overflow")?;
            ensure!(size.is_empty(), "expected a one-column FTS5 docsize record");
            documents += 1;
        }
    }
    // The full health verdict already checks dangling rowids. A narrow retry
    // only checks the two counts, so it never walks the chunks rowids or text.
    // Statistics alone cannot repair a missing or extra indexed document.
    let reconciled = documents == chunks;
    after_measure();
    tx.commit()?;
    Ok(Measurement {
        generation,
        stored_rows,
        stored_tokens,
        chunks,
        documents,
        tokens,
        reconciled,
    })
}

/// One short write. No document or chunk scan is done inside this lock.
fn apply_offset(
    conn: &Connection,
    measured: &Measurement,
    before_commit: &mut impl FnMut(),
) -> Result<bool> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if generation(&tx)? != measured.generation {
        return Ok(false);
    }
    let block: Vec<u8> =
        tx.query_row("SELECT block FROM chunks_fts_data WHERE id=1", [], |row| {
            row.get(0)
        })?;
    let (rows, tokens) = averages(&block)?;
    let (row_offset, token_offset) = measured.offset();
    let (Ok(rows), Ok(tokens)) = (
        u64::try_from(i128::from(rows) - row_offset),
        u64::try_from(i128::from(tokens) - token_offset),
    ) else {
        // An external rebuild may already have removed a large positive
        // offset. Do not write an impossible unsigned value; measure again.
        return Ok(false);
    };
    let mut repaired = Vec::new();
    put_varint(&mut repaired, rows);
    put_varint(&mut repaired, tokens);
    ensure!(
        tx.execute("UPDATE chunks_fts_data SET block=?1 WHERE id=1", [repaired])? == 1,
        "missing FTS5 averages"
    );
    bump_generation(&tx)?;
    before_commit();
    tx.commit()?;
    Ok(true)
}

pub(super) fn repair(conn: &Connection) -> Result<bool> {
    repair_with(conn, || {}, || {})
}

fn repair_with(
    conn: &Connection,
    mut after_measure: impl FnMut(),
    mut before_commit: impl FnMut(),
) -> Result<bool> {
    if !present(conn)? {
        return Ok(true);
    }
    drop_old_guard(conn)?;
    for attempt in 0..=RETRIES {
        let measured = measure(conn, &mut after_measure)?;
        if measured.reconciled && measured.offset() == (0, 0) {
            return Ok(true);
        }
        if !measured.reconciled || attempt == RETRIES {
            measured.log(false);
            return Ok(false);
        }
        let applied = apply_offset(conn, &measured, &mut before_commit);
        measured.log(applied.as_ref().is_ok_and(|applied| *applied));
        // Verify in a fresh snapshot even if an external rebuild was not
        // marked in meta; any resulting opposite offset is corrected there.
        // An operational error other than contention is left for tomorrow.
        if let Err(error) = applied {
            let busy = error
                .downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code)
                .is_some_and(|code| {
                    matches!(
                        code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                    )
                });
            if !busy {
                return Err(error);
            }
        }
    }
    unreachable!()
}

fn due(conn: &Connection, now: DateTime<Utc>) -> Result<bool> {
    let value: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key=?1", [NEXT_TRY], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(value
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .is_none_or(|at| at <= now || at > now + Duration::days(7)))
}

/// A retry has its own schedule. Claim tomorrow's next attempt before doing
/// the scan, even if the worker dies or a writer makes the short update fail.
pub(super) fn check_due(storage: &Storage, now: DateTime<Utc>) -> Result<()> {
    check_due_with(storage, now, repair)
}

pub(super) fn check_due_with(
    storage: &Storage,
    now: DateTime<Utc>,
    repairer: impl FnOnce(&Connection) -> Result<bool>,
) -> Result<()> {
    if !storage.with_connection(|conn| due(conn, now))? {
        return Ok(());
    }
    let lane = storage.open_prompt_lane()?;
    let checker = lane.as_ref().unwrap_or(storage);
    checker.with_connection(|conn| {
        if conn.is_readonly("main")? {
            return Ok(());
        }
        if lane.is_some() {
            // Waiting for the current writer does not hold our write lock or
            // the daemon's connection. The lock itself covers one record.
            conn.busy_timeout(std::time::Duration::from_millis(100))?;
            conn.execute_batch("PRAGMA wal_autocheckpoint=0")?;
        }
        {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            if !due(&tx, now)? {
                return Ok(());
            }
            queries::set_meta(&tx, NEXT_TRY, &(now + Duration::days(1)).to_rfc3339())?;
            tx.commit()?;
        }
        if repairer(conn)? {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            queries::set_meta(&tx, LAST_GOOD, &now.to_rfc3339())?;
            queries::set_meta(&tx, NEXT_TRY, &(now + Duration::days(7)).to_rfc3339())?;
            tx.commit()?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[cfg(feature = "extended-regression")]
    fn seed(path: &std::path::Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE chunks(content);
            CREATE VIRTUAL TABLE chunks_fts USING fts5(content, content='chunks', tokenize='porter unicode61');
            INSERT INTO chunks VALUES ('alpha beta gamma'), ('alpha alpha'), ('beta'), ('delta epsilon');
            INSERT INTO chunks_fts(rowid, content) SELECT rowid, content FROM chunks;
            INSERT INTO chunks_fts(rowid, content) SELECT rowid, content FROM chunks WHERE rowid IN (1, 2);
            CREATE TABLE writer(n);
            CREATE TRIGGER ci AFTER INSERT ON chunks BEGIN INSERT INTO chunks_fts(rowid,content) VALUES (new.rowid,new.content); END;
            CREATE TRIGGER cd AFTER DELETE ON chunks BEGIN INSERT INTO chunks_fts(chunks_fts,rowid,content) VALUES ('delete',old.rowid,old.content); END;").unwrap();
        conn
    }

    #[cfg(feature = "extended-regression")]
    fn scores(conn: &Connection) -> Vec<(i64, f64)> {
        conn.prepare("SELECT rowid,bm25(chunks_fts) FROM chunks_fts WHERE chunks_fts MATCH 'alpha OR beta' ORDER BY rowid").unwrap()
            .query_map([], |row| Ok((row.get(0)?,row.get(1)?))).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap()
    }

    #[cfg(feature = "extended-regression")]
    #[test]
    fn interrupted_totals_repair_is_atomic() {
        const CHILD_DB: &str = "CSR_FTS_TOTALS_CRASH_TEST_DB";
        if let Some(db) = std::env::var_os(CHILD_DB) {
            let conn = Connection::open(db).unwrap();
            repair_with(&conn, || {}, || std::process::exit(77)).unwrap();
            panic!("the child did not reach its uncommitted write");
        }
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("fixture.db");
        let original = seed(&db);
        let before = scores(&original);
        let exit = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::integrity::fts_totals::tests::interrupted_totals_repair_is_atomic",
            ])
            .env(CHILD_DB, &db)
            .status()
            .unwrap();
        assert_eq!(exit.code(), Some(77));
        check(&original, 0).unwrap();
        assert_eq!(scores(&original), before);
        assert!(check(&original, 1).is_err());
        assert!(repair(&original).unwrap());
        check(&original, 1).unwrap();
    }

    fn check(conn: &Connection, rank: i64) -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT INTO chunks_fts(chunks_fts,rank) VALUES ('integrity-check',?1)",
            [rank],
        )
    }

    #[test]
    #[ignore = "2M-row synthetic retry page-read measurement"]
    fn two_million_rows_retry_page_reads() {
        fn misses(conn: &Connection) -> i64 {
            let mut current = 0;
            let mut high = 0;
            // SAFETY: live connection, valid out-pointers, no reset.
            let rc = unsafe {
                rusqlite::ffi::sqlite3_db_status(
                    conn.handle(),
                    rusqlite::ffi::SQLITE_DBSTATUS_CACHE_MISS,
                    &mut current,
                    &mut high,
                    0,
                )
            };
            assert_eq!(rc, rusqlite::ffi::SQLITE_OK);
            i64::from(current)
        }
        #[cfg(target_os = "macos")]
        fn disk_read_bytes() -> u64 {
            // SAFETY: the kernel fills this correctly sized resource record.
            let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::proc_pid_rusage(
                    libc::getpid(),
                    libc::RUSAGE_INFO_V2,
                    (&mut info as *mut libc::rusage_info_v2).cast(),
                )
            };
            assert_eq!(rc, 0);
            info.ri_diskio_bytesread
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
            CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE chunks(content);
            CREATE VIRTUAL TABLE chunks_fts USING fts5(content,content='chunks');
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<2000000)
            INSERT INTO chunks SELECT 'alpha beta gamma delta epsilon zeta eta theta iota kappa tag'||(i%1000) FROM n;
            INSERT INTO chunks_fts(chunks_fts) VALUES('rebuild');
            INSERT INTO chunks_fts(rowid,content) SELECT rowid,content FROM chunks WHERE rowid<=1549;
            PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let repairer = Connection::open(&path).unwrap();
        repairer
            .execute_batch("PRAGMA mmap_size=0; PRAGMA cache_size=-2048;")
            .unwrap();
        let page_size: i64 = repairer
            .query_row("PRAGMA page_size", [], |r| r.get(0))
            .unwrap();
        let before = misses(&repairer);
        #[cfg(target_os = "macos")]
        let disk_before = disk_read_bytes();
        let start = Instant::now();
        assert!(repair(&repairer).unwrap());
        let read_bytes = (misses(&repairer) - before) * page_size;
        println!("2,000,000-row repair retry: {read_bytes} logical page-read bytes (mmap off, 2 MiB cache), elapsed {:?}",start.elapsed());
        #[cfg(target_os = "macos")]
        println!(
            "macOS process disk-read bytes (OS cache warm): {}",
            disk_read_bytes() - disk_before
        );
        check(&conn, 0).unwrap();
        check(&conn, 1).unwrap();
    }
}

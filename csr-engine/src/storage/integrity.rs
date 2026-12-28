//! The database integrity verdict: `PRAGMA integrity_check` plus the
//! keyword index's agreement with the chunks it indexes, cached in `meta`
//! because both walk the whole store.
//!
//! `chunks_fts` is an external-content FTS5 table over `chunks`. A rowid it
//! still indexes after its chunk row is gone (a delete the trigger never saw)
//! passes `PRAGMA integrity_check`, yet every keyword search that matches it
//! fails reading the chunk ("database disk image is malformed" from
//! `highlight`). FTS5 keeps one `chunks_fts_docsize` row per indexed rowid, so
//! the dangling rowids are the docsize rows with no chunk.
//!
//! The daemon's hourly refresh only counts them. `status --deep`, the
//! foreground command the unhealthy reason names, removes them on its own
//! connection ([`fts_repair`]), recounts, and stores what is left.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use super::{queries, Storage, DEFAULT_BUSY_TIMEOUT};

mod fts_repair;
mod fts_totals;
pub use fts_repair::FtsRepair;
pub(super) use fts_totals::{drop_old_guard, rebuild_chunks_fts};
mod recheck;

/// `meta` key: dangling `chunks_fts` rowids counted with the last verdict.
const META_FTS_DANGLING: &str = "integrity_fts_dangling";
/// What [`META_FTS_DANGLING`] holds when the keyword-index count gave no
/// answer. It does not parse as a count, so readers see `None`, never `0`.
const FTS_UNKNOWN: &str = "unknown";
/// `meta` keys: why the last check gave no answer, and when. Cleared by the
/// next verdict that stores. They never replace the cached verdict.
const META_LAST_INTERRUPTION: &str = "integrity_last_interruption";
const META_LAST_INTERRUPTION_AT: &str = "integrity_last_interruption_at";

/// Why a verdict reads unhealthy and the command that fixes it; `None` when
/// it does not read unhealthy.
pub fn unhealthy_reason(healthy: Option<bool>, fts_dangling_rowids: Option<u64>) -> Option<String> {
    if healthy != Some(false) {
        return None;
    }
    Some(match fts_dangling_rowids {
        Some(rows) if rows > 0 => format!(
            "{rows} keyword-index rows point at deleted chunks; fix: csr-engine status --deep"
        ),
        _ => "SQLite integrity_check failed; recheck: csr-engine status --deep".to_string(),
    })
}

/// Add `health_reason` ([`unhealthy_reason`]) next to `healthy` in a
/// serialized status report; anything without a `healthy` key is unchanged.
pub fn add_health_reason(status: &mut serde_json::Value) {
    let Some(object) = status.as_object_mut() else {
        return;
    };
    if !object.contains_key("healthy") {
        return;
    }
    let reason = unhealthy_reason(
        object.get("healthy").and_then(serde_json::Value::as_bool),
        object
            .get("fts_dangling_rowids")
            .and_then(serde_json::Value::as_u64),
    );
    object.insert("health_reason".into(), reason.into());
}

/// When `verdict` counted dangling rowids, remove them on `conn` (a rebuild
/// if the targeted pass cannot), recount into `verdict`, log one line. A
/// failed repair keeps the verdict as measured. Never repairs while SQLite
/// itself failed its check or the keyword-index count is unknown: a rebuild on
/// a damaged file could make it worse.
fn repair_if_dangling(conn: &Connection, verdict: &mut IntegrityVerdict) {
    if !verdict.sqlite_ok || verdict.fts_unknown || verdict.fts_dangling_rowids == 0 {
        return;
    }
    let started = std::time::Instant::now();
    let repaired = fts_repair::repair_dangling(conn, true).and_then(|repair| {
        verdict.fts_dangling_rowids = fts_dangling_rowids(conn)?;
        Ok(repair)
    });
    match repaired {
        Ok(repair) => tracing::info!(
            found = repair.found,
            removed = repair.removed,
            unresolved = repair.unresolved,
            rebuilt = repair.rebuilt,
            left = verdict.fts_dangling_rowids,
            ms = started.elapsed().as_millis() as u64,
            "removed keyword-index rows whose chunk was gone"
        ),
        Err(error) => tracing::warn!(%error, "keyword-index repair failed"),
    }
}

/// Most `integrity_check` rows read; SQLite stops at 100 errors by default.
const MAX_CHECK_ROWS: usize = 200;

/// Counts of `integrity_check` failure rows by class. Counts only: no row
/// text, page number or value from the database is kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SqliteDiagnostic {
    /// Page, freelist or overflow-chain damage.
    pub page_rows: u32,
    /// Index and table disagree, or an index entry is wrong.
    pub index_rows: u32,
    /// A failure row this build does not recognize. Still a failure.
    pub other_rows: u32,
    /// The check itself reported SQLITE_CORRUPT or NOTADB instead of rows.
    pub corrupt_error: bool,
}

/// What `PRAGMA integrity_check` said, read in full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqliteCheck {
    /// Exactly one row, `ok`.
    Ok,
    /// Anything else that is a real answer: failure rows, or a corrupt error.
    Failed(SqliteDiagnostic),
}

/// Why a check produced no answer. This is unknown, never healthy and never
/// proof of corruption: the caller keeps the cached verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckInterrupted {
    /// Busy or locked: another writer held the file.
    Busy,
    /// SQLite stopped the check (interrupt call or progress handler).
    Interrupted,
    /// Out of memory, disk full, I/O error or any other operational code.
    Operational,
}

impl std::fmt::Display for CheckInterrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => "busy",
            Self::Interrupted => "interrupted",
            Self::Operational => "operational error",
        })
    }
}

/// Read the whole `integrity_check` response. Healthy only when the answer is
/// exactly one `ok` row: a first row of `ok` followed by failure rows, or an
/// empty answer, is not healthy.
pub fn classify_check_rows<S: AsRef<str>>(rows: &[S]) -> SqliteCheck {
    if rows.len() == 1 && rows[0].as_ref() == "ok" {
        return SqliteCheck::Ok;
    }
    let mut diag = SqliteDiagnostic::default();
    for row in rows {
        let text = row.as_ref().to_ascii_lowercase();
        if text == "ok" {
            // An `ok` row beside failure rows still counts as an unrecognized row.
            diag.other_rows += 1;
        } else if text.contains("in index")
            || text.contains("from index")
            || text.contains("non-unique")
            || text.contains("out of order")
        {
            diag.index_rows += 1;
        } else if text.contains("page")
            || text.contains("freelist")
            || text.contains("overflow")
            || text.contains("btreeinitpage")
        {
            diag.page_rows += 1;
        } else {
            diag.other_rows += 1;
        }
    }
    if rows.is_empty() {
        diag.other_rows = 1;
    }
    SqliteCheck::Failed(diag)
}

/// Sort a SQLite error from the check: a corrupt-class code is a real
/// failure, everything else means the check gave no answer.
pub fn classify_check_error(error: &rusqlite::Error) -> Result<SqliteCheck, CheckInterrupted> {
    use rusqlite::ErrorCode;
    let code = match error {
        rusqlite::Error::SqliteFailure(failure, _) => failure.code,
        _ => return Err(CheckInterrupted::Operational),
    };
    match code {
        ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
            Ok(SqliteCheck::Failed(SqliteDiagnostic {
                corrupt_error: true,
                ..SqliteDiagnostic::default()
            }))
        }
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => Err(CheckInterrupted::Busy),
        ErrorCode::OperationInterrupted => Err(CheckInterrupted::Interrupted),
        _ => Err(CheckInterrupted::Operational),
    }
}

/// The check gave no answer. Carried through `anyhow` so a caller can
/// `downcast_ref` it and keep the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckInterruptedError(pub CheckInterrupted);

impl std::fmt::Display for CheckInterruptedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "integrity_check gave no answer: {}", self.0)
    }
}

impl std::error::Error for CheckInterruptedError {}

/// Settle a check that failed after `rows` were already read. A failure row
/// already read stays a failure whatever error follows it; a corrupt-class
/// error adds `corrupt_error` to it. With no failure row read, the error alone
/// decides: corrupt is a failure, anything else is no answer.
pub fn resolve_partial_check<S: AsRef<str>>(
    rows: &[S],
    error: &rusqlite::Error,
) -> Result<SqliteCheck, CheckInterrupted> {
    let read = match classify_check_rows(rows) {
        // Nothing, or a lone `ok`, read before the error: not a verdict.
        SqliteCheck::Ok => None,
        SqliteCheck::Failed(_) if rows.is_empty() => None,
        failed => Some(failed),
    };
    match (read, classify_check_error(error)) {
        (Some(SqliteCheck::Failed(mut diag)), Ok(SqliteCheck::Failed(from_error))) => {
            diag.corrupt_error |= from_error.corrupt_error;
            Ok(SqliteCheck::Failed(diag))
        }
        (Some(failed), _) => Ok(failed),
        (None, answer) => answer,
    }
}

/// Run `PRAGMA integrity_check` and read every row.
fn run_sqlite_check(conn: &Connection) -> Result<SqliteCheck> {
    let mut rows: Vec<String> = Vec::new();
    let read = |rows: &mut Vec<String>| -> rusqlite::Result<()> {
        let mut stmt = conn.prepare("PRAGMA integrity_check")?;
        let mut cursor = stmt.query([])?;
        while let Some(row) = cursor.next()? {
            rows.push(row.get::<_, String>(0)?);
            if rows.len() >= MAX_CHECK_ROWS {
                break;
            }
        }
        Ok(())
    };
    // `rows` lives outside the closure: failure rows read before a later
    // error are kept, not dropped with it.
    let check = match read(&mut rows) {
        Ok(()) => classify_check_rows(&rows),
        Err(error) => match resolve_partial_check(&rows, &error) {
            Ok(check) => check,
            Err(kind) => return Err(CheckInterruptedError(kind).into()),
        },
    };
    if check != SqliteCheck::Ok {
        let found = recheck::named(conn, &rows);
        tracing::warn!(rows = rows.len(), %found, "integrity_check found a fault");
    }
    Ok(check)
}

/// One integrity measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegrityVerdict {
    /// `PRAGMA integrity_check` returned exactly one `ok` row.
    pub sqlite_ok: bool,
    /// `chunks_fts` rowids with no `chunks` row. Read `fts_unknown` first:
    /// this is 0, not a count, when the keyword-index count gave no answer.
    pub fts_dangling_rowids: u64,
    /// Failure counts by class when `sqlite_ok` is false.
    pub sqlite_diagnostic: Option<SqliteDiagnostic>,
    /// The keyword-index count gave no answer. Unknown, not zero.
    pub fts_unknown: bool,
}

impl IntegrityVerdict {
    /// True only when both checks answered and found nothing.
    pub fn healthy(&self) -> bool {
        self.known_health() == Some(true)
    }

    /// `Some(false)` when anything failed (a SQLite failure stands whatever
    /// the keyword-index count did), `Some(true)` when both checks answered
    /// clean, `None` when SQLite was ok and the keyword-index count is unknown.
    pub fn known_health(&self) -> Option<bool> {
        if !self.sqlite_ok || (!self.fts_unknown && self.fts_dangling_rowids > 0) {
            Some(false)
        } else if self.fts_unknown {
            None
        } else {
            Some(true)
        }
    }

    /// The dangling count, `None` when it is unknown.
    pub fn known_dangling_rowids(&self) -> Option<u64> {
        (!self.fts_unknown).then_some(self.fts_dangling_rowids)
    }
}

/// Join the two checks. A failed keyword-index count never discards the SQLite
/// answer: it only marks the count unknown.
fn build_verdict(check: SqliteCheck, fts: Result<u64>) -> IntegrityVerdict {
    let sqlite_diagnostic = match check {
        SqliteCheck::Ok => None,
        SqliteCheck::Failed(diag) => {
            tracing::warn!(
                page_rows = diag.page_rows,
                index_rows = diag.index_rows,
                other_rows = diag.other_rows,
                corrupt_error = diag.corrupt_error,
                "SQLite integrity_check failed"
            );
            Some(diag)
        }
    };
    let (fts_dangling_rowids, fts_unknown) = match fts {
        Ok(count) => (count, false),
        Err(error) => {
            tracing::warn!(%error, "keyword-index count gave no answer");
            (0, true)
        }
    };
    IntegrityVerdict {
        sqlite_ok: check == SqliteCheck::Ok,
        fts_dangling_rowids,
        sqlite_diagnostic,
        fts_unknown,
    }
}

/// The verdict as a result: an error when it cannot say healthy or not.
fn require_known(verdict: &IntegrityVerdict) -> Result<bool> {
    verdict
        .known_health()
        .ok_or_else(|| anyhow::anyhow!("keyword-index count gave no answer; health unknown"))
}

/// What `status --deep` reports when its check gave no answer: a cached bad
/// verdict stands, anything else is unknown. An interruption never reads ok.
fn status_after_interruption(
    cached: Option<bool>,
    cached_dangling: Option<u64>,
) -> (Option<bool>, Option<u64>) {
    if cached == Some(false) {
        (Some(false), cached_dangling)
    } else {
        (None, None)
    }
}

/// Indexed rowids whose chunk is gone. 0 when the store has no keyword index.
fn fts_dangling_rowids(conn: &Connection) -> Result<u64> {
    let indexed: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'chunks_fts_docsize'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if indexed.is_none() {
        return Ok(0);
    }
    let dangling: i64 = conn.query_row(
        "SELECT COUNT(*) FROM chunks_fts_docsize d
         WHERE NOT EXISTS (SELECT 1 FROM chunks c WHERE c.rowid = d.id)",
        [],
        |row| row.get(0),
    )?;
    Ok(dangling.max(0) as u64)
}

/// Note that a check gave no answer. Only the interruption keys change: the
/// cached verdict, good or bad, stays as it was.
fn record_interruption(conn: &Connection, what: &str) -> Result<()> {
    queries::set_meta(conn, META_LAST_INTERRUPTION, what)?;
    queries::set_meta(
        conn,
        META_LAST_INTERRUPTION_AT,
        &chrono::Utc::now().to_rfc3339(),
    )?;
    Ok(())
}

/// The text recorded for a check error: the typed kind when it has one.
fn interruption_label(error: &anyhow::Error) -> String {
    match error.downcast_ref::<CheckInterruptedError>() {
        Some(typed) => typed.0.to_string(),
        None => "keyword-index count unknown".to_string(),
    }
}

// A failed disk, I/O or allocation operation is not a safe time to write
// secondary diagnostic metadata. Keep the original error and cached verdict.
fn can_note_interruption(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<CheckInterruptedError>(),
        Some(CheckInterruptedError(
            CheckInterrupted::Busy | CheckInterrupted::Interrupted
        ))
    )
}

/// Store a verdict that answered. A verdict that cannot say healthy or not
/// (SQLite ok, keyword-index count unknown) leaves the cached one alone and
/// only records the interruption.
fn store_verdict(conn: &Connection, verdict: &IntegrityVerdict) -> Result<()> {
    store_verdict_at(conn, verdict, chrono::Utc::now())
}

fn store_verdict_at(
    conn: &Connection,
    verdict: &IntegrityVerdict,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<()> {
    let Some(healthy) = verdict.known_health() else {
        return record_interruption(conn, "keyword-index count unknown");
    };
    queries::set_meta(conn, "integrity_ok", if healthy { "1" } else { "0" })?;
    let dangling = verdict
        .known_dangling_rowids()
        .map_or_else(|| FTS_UNKNOWN.to_string(), |count| count.to_string());
    queries::set_meta(conn, META_FTS_DANGLING, &dangling)?;
    queries::set_meta(conn, "integrity_checked_at", &now.to_rfc3339())?;
    queries::set_meta(conn, META_LAST_INTERRUPTION, "")?;
    queries::set_meta(conn, META_LAST_INTERRUPTION_AT, "")?;
    Ok(())
}

impl Storage {
    /// Run both checks now (seconds on a multi-GB store: never on a hook path).
    /// A SQLite check with no answer is an error carrying
    /// [`CheckInterruptedError`]. A keyword-index count with no answer is not:
    /// the verdict keeps the SQLite answer and marks the count unknown.
    pub fn integrity_verdict(&self) -> Result<IntegrityVerdict> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let check = recheck::check(&conn)?;
        Ok(build_verdict(check, fts_dangling_rowids(&conn)))
    }

    /// Run the integrity checks. Returns true if the database is healthy; an
    /// error, not false, when the keyword-index count cannot say.
    pub fn integrity_check(&self) -> Result<bool> {
        require_known(&self.integrity_verdict()?)
    }

    /// Why the last check gave no answer and when, if a later verdict has not
    /// cleared it. Metadata only: it never says the store is healthy or not.
    pub fn last_integrity_interruption(&self) -> Result<Option<(String, String)>> {
        let what = self
            .get_meta(META_LAST_INTERRUPTION)?
            .filter(|what| !what.is_empty());
        let at = self
            .get_meta(META_LAST_INTERRUPTION_AT)?
            .unwrap_or_default();
        Ok(what.map(|what| (what, at)))
    }

    /// Read the cached verdict without running a scan, including on a cache miss.
    pub fn cached_integrity(&self) -> Result<Option<bool>> {
        Ok(
            match (
                self.get_meta("integrity_ok")?,
                self.get_meta("integrity_checked_at")?,
            ) {
                (Some(ok), Some(at)) if chrono::DateTime::parse_from_rfc3339(&at).is_ok() => {
                    match ok.as_str() {
                        "1" => Some(true),
                        "0" => Some(false),
                        _ => None,
                    }
                }
                _ => None,
            },
        )
    }

    /// The dangling `chunks_fts` rowids the cached verdict counted; `None`
    /// before a verdict that counted them.
    pub fn cached_fts_dangling_rowids(&self) -> Result<Option<u64>> {
        Ok(self
            .get_meta(META_FTS_DANGLING)?
            .and_then(|count| count.parse().ok()))
    }

    /// Publish a status --deep verdict without migrations, only if maintenance
    /// permits writes. The guard covers opening, the repair, the transaction
    /// and closing. Dangling keyword rowids are removed first, by a full index
    /// rebuild if the targeted pass cannot remove them all: this is the
    /// foreground command the unhealthy reason names.
    pub(crate) fn store_integrity_verdict(
        path: &Path,
        verdict: &mut IntegrityVerdict,
    ) -> Result<()> {
        let data_dir = path.parent().unwrap_or(Path::new("."));
        let Some(_operation) = crate::maintenance::try_shared(data_dir)? else {
            return Ok(());
        };
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        repair_if_dangling(&conn, verdict);
        let tx = conn.transaction()?;
        store_verdict(&tx, verdict)?;
        tx.commit()?;
        Ok(())
    }

    /// What `status` reports: the healthy verdict and the dangling keyword
    /// rowids. `deep` measures now and publishes the verdict; otherwise the
    /// cached verdict is read and nothing scans, even on a cache miss.
    pub(crate) fn status_integrity(
        &self,
        db_path: &Path,
        deep: bool,
    ) -> (Option<bool>, Option<u64>) {
        if !deep {
            let dangling = self.cached_fts_dangling_rowids().unwrap_or(None);
            return (self.cached_integrity().unwrap_or(None), dangling);
        }
        let mut verdict = match self.integrity_verdict() {
            Ok(verdict) => verdict,
            Err(error) => {
                tracing::debug!(%error, "deep integrity check gave no answer");
                if can_note_interruption(&error) {
                    if let Err(error) =
                        Self::store_interruption(db_path, &interruption_label(&error))
                    {
                        tracing::debug!(%error, "could not record the interruption");
                    }
                }
                return status_after_interruption(
                    self.cached_integrity().unwrap_or(None),
                    self.cached_fts_dangling_rowids().unwrap_or(None),
                );
            }
        };
        if let Err(error) = Self::store_integrity_verdict(db_path, &mut verdict) {
            tracing::debug!(%error, "could not cache deep integrity verdict");
        }
        if verdict.known_health().is_none() {
            return status_after_interruption(
                self.cached_integrity().unwrap_or(None),
                self.cached_fts_dangling_rowids().unwrap_or(None),
            );
        }
        (verdict.known_health(), verdict.known_dangling_rowids())
    }

    /// Record, without migrations and only if maintenance permits writes, that
    /// a check gave no answer. The cached verdict is not touched.
    fn store_interruption(path: &Path, what: &str) -> Result<()> {
        let data_dir = path.parent().unwrap_or(Path::new("."));
        let Some(_operation) = crate::maintenance::try_shared(data_dir)? else {
            return Ok(());
        };
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        record_interruption(&conn, what)
    }

    /// Integrity check with an app-level cache. SQLite recomputes
    /// `PRAGMA integrity_check` from scratch on every call — ~10s of CPU on a
    /// multi-GB DB (it walks every btree, including FTS5) — and the keyword
    /// index check reads every indexed rowid, so the result is persisted in
    /// `meta` and reused.
    ///
    /// - Cache younger than `ttl_hours`: cached verdict, no recompute.
    /// - Cache stale: recomputes only when `refresh_if_stale` is true (daemon
    ///   ticks and `status --deep`); other callers keep serving the stale
    ///   verdict so a statusline poll never eats the 10s hit.
    /// - No cache yet: computes once and stores (fresh installs are small/fast).
    ///
    /// It counts dangling keyword rowids and leaves those to `status --deep`.
    /// The refresh also compares the FTS5 ranking totals with the document
    /// sizes on a separate schedule and repairs a mismatch in a short write.
    pub fn integrity_check_cached(&self, ttl_hours: i64, refresh_if_stale: bool) -> Result<bool> {
        self.integrity_check_cached_at(
            ttl_hours,
            refresh_if_stale,
            chrono::Utc::now(),
            Self::integrity_verdict,
            fts_totals::check_due,
        )
    }

    fn integrity_check_cached_at(
        &self,
        ttl_hours: i64,
        refresh_if_stale: bool,
        now: chrono::DateTime<chrono::Utc>,
        measure: impl FnOnce(&Storage) -> Result<IntegrityVerdict>,
        totals: impl FnOnce(&Storage, chrono::DateTime<chrono::Utc>) -> Result<()>,
    ) -> Result<bool> {
        let check_totals = |healthy| {
            if refresh_if_stale && healthy {
                if let Err(error) = totals(self, now) {
                    tracing::warn!(%error, "keyword-index totals check did not finish");
                }
            }
        };
        let cached = self.get_meta("integrity_ok")?;
        let checked_at = self
            .get_meta("integrity_checked_at")?
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
            .map(|t| t.with_timezone(&chrono::Utc));

        if let (Some(ok), Some(ts)) = (&cached, checked_at) {
            // A known bad or interrupted verdict retains the daily retry window.
            let ttl_hours =
                if ttl_hours > 24 && (ok != "1" || self.last_integrity_interruption()?.is_some()) {
                    24
                } else {
                    ttl_hours
                };
            let age = now.signed_duration_since(ts);
            let fresh = age < chrono::Duration::hours(ttl_hours) && age.num_seconds() >= 0;
            if fresh || !refresh_if_stale {
                check_totals(ok == "1");
                return Ok(ok == "1");
            }
        }

        let lane = self.open_prompt_lane()?;
        let checker = lane.as_ref().unwrap_or(self);
        let verdict = match measure(checker) {
            Ok(verdict) => verdict,
            Err(error) => {
                // No answer: record why, keep the cached verdict, report the error.
                if can_note_interruption(&error) {
                    self.note_interruption(&interruption_label(&error));
                }
                return Err(error);
            }
        };
        if !self.with_connection(|conn| Ok(conn.is_readonly("main")?))? {
            self.with_connection(|conn| store_verdict_at(conn, &verdict, now))?;
        }
        // Publish the weekly health verdict before the independent totals job.
        let healthy = require_known(&verdict)?;
        check_totals(healthy);
        Ok(healthy)
    }

    /// Best effort: a read-only store or a failed write drops the note.
    fn note_interruption(&self, what: &str) {
        let _ = self.with_connection(|conn| {
            if conn.is_readonly("main")? {
                return Ok(());
            }
            record_interruption(conn, what)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_totals_retry_does_not_repeat_the_full_weekly_check() {
        use std::cell::Cell;
        let storage = Storage::open_memory().unwrap();
        let start = chrono::Utc::now();
        let full_checks = Cell::new(0);
        let totals_checks = Cell::new(0);
        for hour in 0..(30 * 24) {
            let now = start + chrono::Duration::hours(hour);
            assert!(storage
                .integrity_check_cached_at(
                    168,
                    true,
                    now,
                    |store| {
                        full_checks.set(full_checks.get() + 1);
                        store.integrity_verdict()
                    },
                    |store, at| fts_totals::check_due_with(store, at, |_| {
                        totals_checks.set(totals_checks.get() + 1);
                        anyhow::bail!("simulated totals write contention")
                    })
                )
                .unwrap());
        }
        assert_eq!(full_checks.get(), 5, "full scans on days 0, 7, 14, 21, 28");
        assert_eq!(totals_checks.get(), 30, "one narrow retry per day");
        assert!(storage.get_meta(fts_totals::LAST_GOOD).unwrap().is_none());
        assert_eq!(
            storage.get_meta(fts_totals::NEXT_TRY).unwrap().unwrap(),
            (start + chrono::Duration::days(30)).to_rfc3339()
        );

        let recovered = start + chrono::Duration::days(30);
        fts_totals::check_due_with(&storage, recovered, |_| Ok(true)).unwrap();
        assert_eq!(
            storage.get_meta(fts_totals::LAST_GOOD).unwrap().unwrap(),
            recovered.to_rfc3339()
        );
        assert_eq!(
            storage.get_meta(fts_totals::NEXT_TRY).unwrap().unwrap(),
            (recovered + chrono::Duration::days(7)).to_rfc3339()
        );
    }

    fn chunk(id: &str, content: &str) -> crate::import::ConversationChunk {
        crate::import::ConversationChunk {
            id: id.into(),
            conversation_id: "conv-fts".into(),
            project_name: "project-fts".into(),
            timestamp: "2026-08-12T00:00:00Z".into(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::ToolResult,
            seq: 0,
            is_sidechain: false,
        }
    }

    /// A chunk deleted while the delete trigger was absent leaves its rowid in
    /// the keyword index; `PRAGMA integrity_check` alone still said `ok`. The
    /// verdict counts it. The daemon's refresh only counts it; `status
    /// --deep`, the command the unhealthy reason names, removes it.
    #[test]
    fn a_keyword_rowid_whose_chunk_is_gone_is_counted_by_the_refresh_and_removed_by_status_deep() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        let storage = Storage::open(&db).unwrap();
        storage
            .insert_chunk(&chunk("kept", "kept words"), &[0.0; 384])
            .unwrap();
        storage
            .insert_chunk(&chunk("gone", "gone words"), &[0.0; 384])
            .unwrap();
        assert!(storage.integrity_check_cached(24, true).unwrap());
        storage
            .with_connection(|conn| {
                // What a delete the trigger never saw leaves behind: the
                // index still holds a rowid no chunk has.
                conn.execute(
                    "INSERT INTO chunks_fts(rowid, content) VALUES (999999, 'gone words')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        let verdict = storage.integrity_verdict().unwrap();
        assert!(verdict.sqlite_ok, "{verdict:?}");
        assert_eq!(verdict.fts_dangling_rowids, 1);

        let stale = chrono::Utc::now() - chrono::Duration::hours(48);
        storage
            .set_meta("integrity_checked_at", &stale.to_rfc3339())
            .unwrap();
        assert!(!storage.integrity_check_cached(24, true).unwrap());
        assert_eq!(storage.cached_fts_dangling_rowids().unwrap(), Some(1));
        assert_eq!(storage.integrity_verdict().unwrap().fts_dangling_rowids, 1);

        let reader = Storage::open_read_only(&db).unwrap();
        assert_eq!(reader.status_integrity(&db, true), (Some(true), Some(0)));
        assert_eq!(storage.cached_integrity().unwrap(), Some(true));
        assert_eq!(storage.integrity_verdict().unwrap().fts_dangling_rowids, 0);
    }

    #[test]
    fn only_a_single_ok_row_reads_healthy() {
        assert_eq!(classify_check_rows(&["ok"]), SqliteCheck::Ok);
        // `ok` first, failure after: the old first-row read called this healthy.
        let SqliteCheck::Failed(mixed) = classify_check_rows(&["ok", "Page 7: never used"]) else {
            panic!("ok followed by a failure row must not be healthy");
        };
        assert_eq!(mixed.page_rows, 1);
        assert_eq!(mixed.other_rows, 1);
        // No rows at all is no proof of health.
        let SqliteCheck::Failed(empty) = classify_check_rows::<&str>(&[]) else {
            panic!("an empty answer must not be healthy");
        };
        assert_eq!(empty.other_rows, 1);
        // `OK` in another case is not the literal answer.
        assert!(matches!(
            classify_check_rows(&["OK"]),
            SqliteCheck::Failed(_)
        ));
    }

    #[test]
    fn failure_rows_split_into_page_index_and_unrecognized_counts() {
        let rows = [
            "*** in database main ***",
            "Page 12: btreeInitPage() returns error code 11",
            "Freelist: invalid page number 99",
            "row 4 missing from index idx_chunks_conv",
            "wrong # of entries in index idx_chunks_conv",
            "something this build has never seen",
        ];
        let SqliteCheck::Failed(diag) = classify_check_rows(&rows) else {
            panic!("failure rows must fail");
        };
        assert_eq!(diag.page_rows, 2);
        assert_eq!(diag.index_rows, 2);
        assert_eq!(diag.other_rows, 2);
        assert!(!diag.corrupt_error);
    }

    #[test]
    fn operational_errors_are_unknown_and_corrupt_codes_are_failures() {
        use rusqlite::ffi;
        let err = |code| rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
        assert_eq!(
            classify_check_error(&err(ffi::SQLITE_BUSY)),
            Err(CheckInterrupted::Busy)
        );
        assert_eq!(
            classify_check_error(&err(ffi::SQLITE_LOCKED)),
            Err(CheckInterrupted::Busy)
        );
        assert_eq!(
            classify_check_error(&err(ffi::SQLITE_INTERRUPT)),
            Err(CheckInterrupted::Interrupted)
        );
        assert_eq!(
            classify_check_error(&err(ffi::SQLITE_IOERR)),
            Err(CheckInterrupted::Operational)
        );
        assert_eq!(
            classify_check_error(&err(ffi::SQLITE_FULL)),
            Err(CheckInterrupted::Operational)
        );
        for code in [ffi::SQLITE_CORRUPT, ffi::SQLITE_NOTADB] {
            let Ok(SqliteCheck::Failed(diag)) = classify_check_error(&err(code)) else {
                panic!("corrupt-class code {code} must be a failure");
            };
            assert!(diag.corrupt_error);
        }
        assert_eq!(
            classify_check_error(&rusqlite::Error::QueryReturnedNoRows),
            Err(CheckInterrupted::Operational)
        );
    }

    /// A writer holding the file is busy, not corrupt: the check gives no
    /// answer, the cache is left alone, and nothing reads healthy.
    #[test]
    fn a_locked_database_gives_no_verdict_and_keeps_the_cached_one() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("synthetic.db");
        let setup = Connection::open(&db).unwrap();
        setup
            .execute_batch("CREATE TABLE t(a); INSERT INTO t VALUES (1);")
            .unwrap();
        drop(setup);

        let holder = Connection::open(&db).unwrap();
        holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let reader = Connection::open(&db).unwrap();
        reader.busy_timeout(std::time::Duration::ZERO).unwrap();
        let typed = run_sqlite_check(&reader).unwrap_err();
        let error = typed.to_string();
        assert!(error.contains("no answer"), "{error}");
        assert!(error.contains("busy"), "{error}");
        // The kind survives anyhow.
        assert_eq!(
            typed.downcast_ref::<CheckInterruptedError>(),
            Some(&CheckInterruptedError(CheckInterrupted::Busy))
        );
        assert_eq!(interruption_label(&typed), "busy");
        assert!(can_note_interruption(&typed));
        assert!(!can_note_interruption(
            &CheckInterruptedError(CheckInterrupted::Operational).into()
        ));
        holder.execute_batch("ROLLBACK").unwrap();
        assert_eq!(run_sqlite_check(&reader).unwrap(), SqliteCheck::Ok);
    }

    /// Smashed pages in a synthetic file never read healthy: the check either
    /// returns failure rows or a corrupt error, and the diagnostic is counts.
    #[test]
    fn a_smashed_synthetic_database_never_reads_healthy() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("synthetic.db");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode = DELETE;
                 CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);
                 CREATE INDEX t_b ON t(b);",
            )
            .unwrap();
            for i in 0..2000 {
                conn.execute("INSERT INTO t(b) VALUES (?1)", [format!("row-{i}")])
                    .unwrap();
            }
        }
        let size = std::fs::metadata(&db).unwrap().len();
        assert!(size > 8192, "synthetic file too small to smash: {size}");
        let mut file = std::fs::OpenOptions::new().write(true).open(&db).unwrap();
        file.seek(SeekFrom::Start(4096)).unwrap();
        file.write_all(&[0xFF; 4096]).unwrap();
        drop(file);

        let conn = Connection::open(&db).unwrap();
        match run_sqlite_check(&conn) {
            Ok(SqliteCheck::Ok) => panic!("a smashed page read healthy"),
            Ok(SqliteCheck::Failed(diag)) => {
                let total = diag.page_rows + diag.index_rows + diag.other_rows;
                assert!(total > 0 || diag.corrupt_error, "{diag:?}");
            }
            // No answer is unknown: it holds the verdict, it does not clear it.
            Err(error) => assert!(error.to_string().contains("no answer"), "{error}"),
        }
    }

    fn sqlite_err(code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
    }

    /// Failure rows read before a later error stay a failure; a lone `ok` or
    /// nothing before an operational error is no answer, never healthy.
    #[test]
    fn failure_rows_read_before_a_read_error_are_kept() {
        use rusqlite::ffi;
        let rows = ["*** in database main ***", "Page 7: never used"];
        for code in [ffi::SQLITE_BUSY, ffi::SQLITE_INTERRUPT, ffi::SQLITE_IOERR] {
            let Ok(SqliteCheck::Failed(diag)) = resolve_partial_check(&rows, &sqlite_err(code))
            else {
                panic!("failure rows must survive error code {code}");
            };
            assert_eq!(diag.page_rows, 1, "code {code}");
            assert_eq!(diag.other_rows, 1, "database header, code {code}");
            assert!(!diag.corrupt_error, "code {code}");
        }
        // A corrupt-class error after failure rows adds the flag, keeps the counts.
        let Ok(SqliteCheck::Failed(diag)) =
            resolve_partial_check(&rows, &sqlite_err(ffi::SQLITE_CORRUPT))
        else {
            panic!("failure rows plus corrupt must fail");
        };
        assert!(diag.corrupt_error);
        assert_eq!(diag.page_rows, 1);
        assert_eq!(diag.other_rows, 1);
        // No failure row read: the error alone decides.
        assert_eq!(
            resolve_partial_check(&["ok"], &sqlite_err(ffi::SQLITE_BUSY)),
            Err(CheckInterrupted::Busy)
        );
        assert_eq!(
            resolve_partial_check::<&str>(&[], &sqlite_err(ffi::SQLITE_INTERRUPT)),
            Err(CheckInterrupted::Interrupted)
        );
        let Ok(SqliteCheck::Failed(diag)) =
            resolve_partial_check::<&str>(&[], &sqlite_err(ffi::SQLITE_NOTADB))
        else {
            panic!("a corrupt error with no rows is a failure");
        };
        assert!(diag.corrupt_error);
    }

    fn failed_check() -> SqliteCheck {
        classify_check_rows(&["Page 7: never used"])
    }

    /// A keyword-index count with no answer after SQLite failed keeps the
    /// SQLite failure, reads unknown (not 0), and is never repaired.
    #[test]
    fn an_fts_failure_after_a_sqlite_failure_keeps_the_sqlite_failure() {
        let verdict = build_verdict(failed_check(), Err(anyhow::anyhow!("fts read failed")));
        assert!(!verdict.sqlite_ok);
        assert!(verdict.fts_unknown);
        assert!(verdict.sqlite_diagnostic.is_some());
        assert_eq!(verdict.known_health(), Some(false));
        assert!(!verdict.healthy());
        assert_eq!(verdict.known_dangling_rowids(), None);
        assert_eq!(
            unhealthy_reason(verdict.known_health(), verdict.known_dangling_rowids()).as_deref(),
            Some("SQLite integrity_check failed; recheck: csr-engine status --deep")
        );

        // SQLite ok but the count unknown: neither healthy nor unhealthy.
        let unsure = build_verdict(SqliteCheck::Ok, Err(anyhow::anyhow!("fts read failed")));
        assert_eq!(unsure.known_health(), None);
        assert!(!unsure.healthy());
        assert!(require_known(&unsure).is_err());

        // A known zero is still healthy; a known count is unhealthy.
        assert_eq!(
            build_verdict(SqliteCheck::Ok, Ok(0)).known_health(),
            Some(true)
        );
        assert_eq!(
            build_verdict(SqliteCheck::Ok, Ok(3)).known_health(),
            Some(false)
        );
    }

    #[test]
    fn repair_never_runs_while_sqlite_failed_or_the_count_is_unknown() {
        let storage = Storage::open_memory().unwrap();
        storage
            .insert_chunk(&chunk("kept", "kept words"), &[0.0; 384])
            .unwrap();
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO chunks_fts(rowid, content) VALUES (999999, 'gone words')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let docsize = |storage: &Storage| -> i64 {
            storage
                .with_connection(|conn| {
                    Ok(conn.query_row(
                        "SELECT COUNT(*) FROM chunks_fts_docsize WHERE id = 999999",
                        [],
                        |row| row.get(0),
                    )?)
                })
                .unwrap()
        };
        assert_eq!(docsize(&storage), 1);

        let mut failed = build_verdict(failed_check(), Ok(1));
        storage
            .with_connection(|conn| {
                repair_if_dangling(conn, &mut failed);
                Ok(())
            })
            .unwrap();
        assert_eq!(docsize(&storage), 1, "repair ran with SQLite failed");
        assert_eq!(failed.fts_dangling_rowids, 1);

        let mut unknown = build_verdict(SqliteCheck::Ok, Err(anyhow::anyhow!("no answer")));
        storage
            .with_connection(|conn| {
                repair_if_dangling(conn, &mut unknown);
                Ok(())
            })
            .unwrap();
        assert_eq!(docsize(&storage), 1, "repair ran with the count unknown");

        // Control: SQLite ok and a known count does repair.
        let mut ok = build_verdict(SqliteCheck::Ok, Ok(1));
        storage
            .with_connection(|conn| {
                repair_if_dangling(conn, &mut ok);
                Ok(())
            })
            .unwrap();
        assert_eq!(docsize(&storage), 0);
    }

    /// The cache keeps a SQLite failure and writes the count as `unknown`, not
    /// `0`; a verdict that cannot say leaves the old one and notes why.
    #[test]
    fn the_cache_marks_unknown_and_never_clobbers_a_known_verdict_on_interruption() {
        let storage = Storage::open_memory().unwrap();
        let failed = build_verdict(failed_check(), Err(anyhow::anyhow!("fts read failed")));
        storage
            .with_connection(|conn| store_verdict(conn, &failed))
            .unwrap();
        assert_eq!(storage.cached_integrity().unwrap(), Some(false));
        assert_eq!(
            storage.get_meta(META_FTS_DANGLING).unwrap().as_deref(),
            Some("unknown")
        );
        assert_eq!(storage.cached_fts_dangling_rowids().unwrap(), None);
        assert_eq!(storage.last_integrity_interruption().unwrap(), None);

        // SQLite ok, count unknown: the known-bad verdict stays; the reason is noted.
        let unsure = build_verdict(SqliteCheck::Ok, Err(anyhow::anyhow!("fts read failed")));
        storage
            .with_connection(|conn| store_verdict(conn, &unsure))
            .unwrap();
        assert_eq!(storage.cached_integrity().unwrap(), Some(false));
        let (what, at) = storage.last_integrity_interruption().unwrap().unwrap();
        assert_eq!(what, "keyword-index count unknown");
        assert!(chrono::DateTime::parse_from_rfc3339(&at).is_ok(), "{at}");

        // A typed interruption is recorded with its kind, verdict untouched.
        let busy: anyhow::Error = CheckInterruptedError(CheckInterrupted::Busy).into();
        storage.note_interruption(&interruption_label(&busy));
        assert_eq!(storage.cached_integrity().unwrap(), Some(false));
        assert_eq!(
            storage.last_integrity_interruption().unwrap().unwrap().0,
            "busy"
        );

        // A later clean answer replaces the verdict and clears the note.
        storage
            .with_connection(|conn| store_verdict(conn, &build_verdict(SqliteCheck::Ok, Ok(0))))
            .unwrap();
        assert_eq!(storage.cached_integrity().unwrap(), Some(true));
        assert_eq!(storage.cached_fts_dangling_rowids().unwrap(), Some(0));
        assert_eq!(storage.last_integrity_interruption().unwrap(), None);
    }

    #[test]
    fn an_interrupted_deep_status_keeps_a_bad_verdict_and_never_reads_ok() {
        assert_eq!(
            status_after_interruption(Some(false), Some(4)),
            (Some(false), Some(4))
        );
        assert_eq!(
            status_after_interruption(Some(false), None),
            (Some(false), None)
        );
        assert_eq!(status_after_interruption(Some(true), Some(0)), (None, None));
        assert_eq!(status_after_interruption(None, None), (None, None));
    }

    #[test]
    fn the_unhealthy_reason_names_the_cause_and_the_fixing_command() {
        assert_eq!(unhealthy_reason(Some(true), Some(0)), None);
        assert_eq!(unhealthy_reason(None, None), None);
        let dangling = unhealthy_reason(Some(false), Some(172)).unwrap();
        assert!(
            dangling.starts_with("172 keyword-index rows point at deleted chunks"),
            "{dangling}"
        );
        assert!(
            dangling.ends_with("fix: csr-engine status --deep"),
            "{dangling}"
        );
        let mut status = serde_json::json!({"healthy": false, "fts_dangling_rowids": 172});
        add_health_reason(&mut status);
        assert_eq!(status["health_reason"], dangling.as_str());
        let mut status = serde_json::json!({"healthy": true, "fts_dangling_rowids": 0});
        add_health_reason(&mut status);
        assert!(status["health_reason"].is_null());
        let sqlite = unhealthy_reason(Some(false), Some(0)).unwrap();
        assert!(
            sqlite.starts_with("SQLite integrity_check failed"),
            "{sqlite}"
        );
        assert_eq!(unhealthy_reason(Some(false), None).unwrap(), sqlite);
    }

    #[test]
    fn integrity_cached_no_cache_computes_and_stores() {
        let storage = Storage::open_memory().unwrap();
        assert!(storage.integrity_check_cached(24, false).unwrap());
        assert_eq!(
            storage.get_meta("integrity_ok").unwrap().as_deref(),
            Some("1")
        );
        assert!(storage.get_meta("integrity_checked_at").unwrap().is_some());
        assert_eq!(storage.cached_fts_dangling_rowids().unwrap(), Some(0));
    }

    #[test]
    fn integrity_cached_fresh_serves_cache_without_recompute() {
        let storage = Storage::open_memory().unwrap();
        // Plant a fresh-but-wrong verdict: if the cache is honored, we get the
        // planted value back instead of the real (healthy) recompute.
        storage.set_meta("integrity_ok", "0").unwrap();
        storage
            .set_meta("integrity_checked_at", &chrono::Utc::now().to_rfc3339())
            .unwrap();
        assert!(!storage.integrity_check_cached(24, true).unwrap());
        assert!(!storage.integrity_check_cached(24, false).unwrap());
    }

    #[test]
    fn integrity_cached_stale_behavior_depends_on_refresh_flag() {
        let storage = Storage::open_memory().unwrap();
        let stale = chrono::Utc::now() - chrono::Duration::hours(48);
        storage.set_meta("integrity_ok", "0").unwrap();
        storage
            .set_meta("integrity_checked_at", &stale.to_rfc3339())
            .unwrap();
        // Stale + no refresh: keep serving the stale verdict (statusline path).
        assert!(!storage.integrity_check_cached(24, false).unwrap());
        // Stale + refresh: recompute (daemon path) and update the cache.
        assert!(storage.integrity_check_cached(24, true).unwrap());
        assert_eq!(
            storage.get_meta("integrity_ok").unwrap().as_deref(),
            Some("1")
        );
    }
}

//! Read-only, session-keyed evidence feeds for the SessionStart `learnt` line.
//!
//! Keyed by session id wherever the table has one (`memory_registry`,
//! `resolution_ledger` through `provenance_events`). Dream verdicts have no
//! session column: they are keyed by project plus the session window, and only
//! count when the receipt commit itself falls inside the window. Every query is
//! an index or primary-key lookup except the confirmed-verdict scan of the
//! ledger-sized `resolution_ledger` (no index on `source`/`event_id`; the table
//! holds one row per `csr_resolve` call). None touches `chunks`.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use super::recap_feeds::{shorten_receipt, ConsumptionMode};
use super::witness_verdicts::LIVE_EVENT_FLOOR_SQL;
use super::Storage;
use crate::hooks::learnt::{ConfirmedItem, LearntFeeds, VerdictGroup};

/// Slugs read per session: three are shown, a few spare let the composer skip
/// one the recap already names.
const NOTE_SLUG_LIMIT: i64 = 6;
const CONFIRMED_LIMIT: i64 = 3;
const VERDICT_GROUP_LIMIT: i64 = 2;
/// Newest verdict rows aggregated, bounding the window scan on a bursty ledger.
const VERDICT_SCAN_LIMIT: i64 = 5000;

impl Storage {
    /// `session_registry.first_ts`, the start of the session window. `None` when
    /// the session is not registered: window-keyed classes then stay empty,
    /// never guessed.
    pub fn learnt_session_start(&self, session_id: &str) -> Result<Option<String>> {
        self.with_connection(|conn| {
            Ok(conn
                .query_row(
                    "SELECT first_ts FROM session_registry WHERE session_id = ?1",
                    params![session_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten()
                .filter(|ts| !ts.is_empty()))
        })
    }

    /// Memory notes written in the session: total, newest slugs, newest date.
    pub fn learnt_memory_notes(
        &self,
        session_id: &str,
    ) -> Result<(usize, Vec<String>, Option<String>)> {
        self.with_connection(|conn| {
            let (total, newest): (i64, Option<String>) = conn.query_row(
                "SELECT COUNT(DISTINCT file_path), MAX(modified_ts)
                 FROM memory_registry WHERE origin_session_id = ?1 AND slug <> ''",
                params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if total == 0 {
                return Ok((0, Vec::new(), None));
            }
            let mut statement = conn.prepare(
                "SELECT slug FROM memory_registry
                 WHERE origin_session_id = ?1 AND slug <> ''
                 GROUP BY slug ORDER BY MAX(modified_ts) DESC, slug LIMIT ?2",
            )?;
            let slugs = statement
                .query_map(params![session_id, NOTE_SLUG_LIMIT], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let date = newest.map(|ts| ts.chars().take(10).collect::<String>());
            Ok((total as usize, slugs, date))
        })
    }

    /// User-confirmed `csr_resolve` verdicts recorded in the session: the latest
    /// confirmed row per chunk whose `event_id` resolves, by primary key, to a
    /// provenance event of this conversation. Agent rows are never read.
    pub fn learnt_confirmed_resolutions(
        &self,
        session_id: &str,
    ) -> Result<(usize, Vec<ConfirmedItem>)> {
        self.with_connection(|conn| {
            let mut statement = conn.prepare(
                "SELECT COALESCE(r.claim, ''), r.evidence, r.status
                 FROM resolution_ledger r
                 JOIN provenance_events pe ON pe.event_id = r.event_id
                 WHERE r.source = 'user_confirmed'
                   AND r.event_id IS NOT NULL
                   AND pe.conversation_id = ?1
                   AND r.id = (
                       SELECT MAX(latest.id) FROM resolution_ledger latest
                       WHERE latest.chunk_id = r.chunk_id
                         AND latest.source = 'user_confirmed'
                   )
                 ORDER BY r.id DESC",
            )?;
            let rows = statement
                .query_map(params![session_id], |row| {
                    let evidence: String = row.get(1)?;
                    Ok(ConfirmedItem {
                        claim: row.get(0)?,
                        status: row.get(2)?,
                        receipt: shorten_receipt(&evidence),
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let total = rows.len();
            Ok((
                total,
                rows.into_iter().take(CONFIRMED_LIMIT as usize).collect(),
            ))
        })
    }

    /// Negative dream verdicts recorded inside `[window_start, window_end]` for
    /// `project`, grouped by receipt commit, counting distinct witnesses. A group
    /// counts only when its commit date is inside the window as well: a long
    /// session otherwise sweeps in old backfill commits. On by default
    /// (`annotate`): the clause carries counts and commits, never a retired
    /// claim, so the recap's full-only gate for named retirements does not
    /// apply. Empty under `CSR_DREAM_CONSUMPTION=off`, without touching
    /// `witness_verdicts`.
    pub fn learnt_verdicts(
        &self,
        project: &str,
        window_start: &str,
        window_end: &str,
        mode: ConsumptionMode,
    ) -> Result<Vec<VerdictGroup>> {
        if mode == ConsumptionMode::Off {
            return Ok(Vec::new());
        }
        self.with_connection(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT oid, COUNT(DISTINCT witness_id), MIN(committed)
                 FROM (
                     SELECT v.witness_id AS witness_id,
                            v.receipt_oid AS oid,
                            SUBSTR(v.receipt_committed_at, 1, 10) AS committed
                     FROM witness_verdicts v INDEXED BY idx_witness_verdicts_recap_created
                     JOIN witness_ledger wl ON wl.id = v.witness_id
                     WHERE julianday(v.created_at) BETWEEN julianday(?1) AND julianday(?2)
                       AND wl.project = ?3
                       AND v.verdict IN ('superseded_by', 'anchor_obsolete')
                       AND v.id > {LIVE_EVENT_FLOOR_SQL}
                       AND v.receipt_oid IS NOT NULL AND v.receipt_oid <> ''
                       AND julianday(v.receipt_committed_at)
                           BETWEEN julianday(?1) AND julianday(?2)
                     ORDER BY julianday(v.created_at) DESC, v.id DESC
                     LIMIT ?4
                 )
                 GROUP BY oid
                 ORDER BY COUNT(DISTINCT witness_id) DESC, oid
                 LIMIT ?5"
            ))?;
            let groups = statement
                .query_map(
                    params![
                        window_start,
                        window_end,
                        project,
                        VERDICT_SCAN_LIMIT,
                        VERDICT_GROUP_LIMIT
                    ],
                    |row| {
                        let oid: String = row.get(0)?;
                        Ok(VerdictGroup {
                            oid: shorten_receipt(&oid),
                            count: row.get::<_, i64>(1)?.max(0) as usize,
                            date: row.get(2)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(groups)
        })
    }

    /// Every learnt feed for one session. Fail-open: a missing table, a locked
    /// connection or any query error is an empty feed, never an error.
    pub fn learnt_feeds(
        &self,
        project: &str,
        session_id: &str,
        window_end: &str,
        mode: ConsumptionMode,
    ) -> LearntFeeds {
        let mut feeds = LearntFeeds::default();
        match self.learnt_memory_notes(session_id) {
            Ok((total, slugs, date)) => {
                feeds.notes_total = total;
                feeds.notes = slugs;
                feeds.notes_date = date;
            }
            Err(error) => tracing::debug!(%error, "learnt memory-note feed unavailable"),
        }
        match self.learnt_confirmed_resolutions(session_id) {
            Ok((total, items)) => {
                feeds.confirmed_total = total;
                feeds.confirmed = items;
            }
            Err(error) => tracing::debug!(%error, "learnt confirmed-verdict feed unavailable"),
        }
        if mode != ConsumptionMode::Off {
            match self.learnt_session_start(session_id) {
                Ok(Some(start)) => match self.learnt_verdicts(project, &start, window_end, mode) {
                    Ok(groups) => feeds.verdicts = groups,
                    Err(error) => tracing::debug!(%error, "learnt verdict feed unavailable"),
                },
                Ok(None) => {}
                Err(error) => tracing::debug!(%error, "learnt session window unavailable"),
            }
        }
        feeds
    }
}

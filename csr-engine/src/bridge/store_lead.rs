//! S12 part 3: `bridge_lead_terms` SQLite store and outcome metrics (WP2).
//! See DESIGN.md sections 9.3 and 16.3.
#![allow(dead_code)] // Wired by S12 WP4.

use super::item::Provider;
use super::store::{BridgeStore, Mode, DB_FILE, HOOK_BUSY};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;

/// Additive schema for `bridge_lead_terms` (DESIGN 9.3 + 16.3). No `ALTER`.
pub(crate) const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS bridge_lead_terms (
    room                      TEXT NOT NULL,
    term                      INTEGER NOT NULL,
    session                   TEXT NOT NULL,
    provider                  TEXT NOT NULL,
    model                     TEXT,
    effort                    TEXT,
    mode                      TEXT NOT NULL,
    seat_lane                 TEXT,
    how                       TEXT NOT NULL,
    reason                    TEXT NOT NULL,
    scores                    TEXT,
    at                        REAL NOT NULL,
    gap_secs                  REAL,
    handoff_tokens            INTEGER,
    handoff_cache_read_tokens INTEGER,
    runs_finished             INTEGER NOT NULL DEFAULT 0,
    accept_secs_json          TEXT,
    PRIMARY KEY (room, term)
);
"#;

/// One row of `bridge_lead_terms`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LeadTermRow {
    pub room: String,
    pub term: u64,
    pub session: String,
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Mode,
    pub seat_lane: Option<String>,
    pub how: String,
    pub reason: String,
    pub scores: Option<String>,
    pub at: f64,
    pub gap_secs: Option<f64>,
    pub handoff_tokens: Option<i64>,
    pub handoff_cache_read_tokens: Option<i64>,
    pub runs_finished: u64,
    pub accept_secs: Vec<f64>,
}

/// Per-term outcome slice for `lead elect --stats` (DESIGN 16.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct TermMetric {
    pub term: u64,
    pub provider: Provider,
    pub mode: Mode,
    pub how: String,
    pub runs_finished: u64,
    pub median_accept_secs: Option<f64>,
    pub handoff_tokens: Option<i64>,
    pub handoff_cache_read_share: Option<f64>,
}

/// Aggregated room outcome metrics (DESIGN 16.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RoomStats {
    pub room: String,
    pub terms: usize,
    pub no_lead_minutes: f64,
    pub lead_changes_per_day: f64,
    pub reversed_in_min_term: usize,
    pub handoff_samples: usize,
    pub avg_handoff_tokens: Option<f64>,
    pub handoff_cache_read_share: Option<f64>,
    pub total_runs_finished: u64,
    pub overall_median_accept_secs: Option<f64>,
    pub per_term: Vec<TermMetric>,
}

pub(crate) fn ensure_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    Ok(())
}

fn has_table(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bridge_lead_terms')",
        [],
        |r| r.get(0),
    )?)
}

fn row_from_sql(r: &rusqlite::Row<'_>) -> rusqlite::Result<LeadTermRow> {
    let term_raw: i64 = r.get(1)?;
    let term = u64::try_from(term_raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let prov_raw: String = r.get(3)?;
    let provider = Provider::parse(&prov_raw).ok_or(rusqlite::Error::InvalidQuery)?;
    let mode_raw: String = r.get(6)?;
    let mode = Mode::parse(&mode_raw);
    let runs_raw: i64 = r.get(15)?;
    let runs_finished = u64::try_from(runs_raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let accept_raw: Option<String> = r.get(16)?;
    let accept_secs = match accept_raw {
        Some(json) if !json.is_empty() => serde_json::from_str::<Vec<f64>>(&json).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(16, rusqlite::types::Type::Text, Box::new(e))
        })?,
        _ => Vec::new(),
    };
    Ok(LeadTermRow {
        room: r.get(0)?,
        term,
        session: r.get(2)?,
        provider,
        model: r.get(4)?,
        effort: r.get(5)?,
        mode,
        seat_lane: r.get(7)?,
        how: r.get(8)?,
        reason: r.get(9)?,
        scores: r.get(10)?,
        at: r.get(11)?,
        gap_secs: r.get(12)?,
        handoff_tokens: r.get(13)?,
        handoff_cache_read_tokens: r.get(14)?,
        runs_finished,
        accept_secs,
    })
}

const SELECT_COLS: &str = "room, term, session, provider, model, effort, mode, seat_lane, how, reason, scores, at, gap_secs, handoff_tokens, handoff_cache_read_tokens, runs_finished, accept_secs_json";

fn next_term_conn(conn: &Connection, room: &str) -> Result<u64> {
    if !has_table(conn)? {
        return Ok(1);
    }
    let max_term: Option<i64> = conn.query_row(
        "SELECT MAX(term) FROM bridge_lead_terms WHERE room = ?1",
        [room],
        |r| r.get(0),
    )?;
    match max_term {
        Some(t) => Ok(u64::try_from(t).context("negative term in bridge_lead_terms")? + 1),
        None => Ok(1),
    }
}

fn insert_row_conn(conn: &Connection, row: &LeadTermRow) -> Result<()> {
    let term_i64 = i64::try_from(row.term).context("term overflows i64")?;
    let runs_i64 = i64::try_from(row.runs_finished).context("runs_finished overflows i64")?;
    let accept_json = if row.accept_secs.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&row.accept_secs)?)
    };
    conn.execute(
        "INSERT INTO bridge_lead_terms (
            room, term, session, provider, model, effort, mode, seat_lane,
            how, reason, scores, at, gap_secs, handoff_tokens,
            handoff_cache_read_tokens, runs_finished, accept_secs_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            row.room,
            term_i64,
            row.session,
            row.provider.as_str(),
            row.model,
            row.effort,
            row.mode.as_str(),
            row.seat_lane,
            row.how,
            row.reason,
            row.scores,
            row.at,
            row.gap_secs,
            row.handoff_tokens,
            row.handoff_cache_read_tokens,
            runs_i64,
            accept_json,
        ],
    )?;
    Ok(())
}

fn list_terms_conn(conn: &Connection, room: &str) -> Result<Vec<LeadTermRow>> {
    if !has_table(conn)? {
        return Ok(Vec::new());
    }
    let sql =
        format!("SELECT {SELECT_COLS} FROM bridge_lead_terms WHERE room = ?1 ORDER BY term ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([room], row_from_sql)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

impl BridgeStore {
    /// Create `bridge_lead_terms` if absent (additive, no `ALTER`).
    pub(crate) fn ensure_lead_terms_table(&self) -> Result<()> {
        self.with_conn(|conn| ensure_table(conn))
    }

    /// Next 1-based term number for `room`. Does not create the table if missing.
    pub(crate) fn next_lead_term(&self, room: &str) -> Result<u64> {
        self.with_conn(|conn| next_term_conn(conn, room))
    }

    /// Insert an explicit term row (`(room, term)` primary key must be unique).
    pub(crate) fn log_lead_term(&self, row: &LeadTermRow) -> Result<()> {
        self.with_conn(|conn| {
            ensure_table(conn)?;
            insert_row_conn(conn, row)
        })
    }

    /// Atomically assign the next term for `row.room`, insert `row`, and return its term number.
    pub(crate) fn append_lead_term(&self, row: &mut LeadTermRow) -> Result<u64> {
        self.with_conn(|conn| {
            ensure_table(conn)?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let term = next_term_conn(&tx, &row.room)?;
            row.term = term;
            insert_row_conn(&tx, row)?;
            tx.commit()?;
            Ok(term)
        })
    }

    /// Return the newest recorded term row for `room`, or `None` if empty or missing.
    pub(crate) fn latest_lead_term(&self, room: &str) -> Result<Option<LeadTermRow>> {
        self.with_conn(|conn| {
            if !has_table(conn)? {
                return Ok(None);
            }
            let sql = format!(
                "SELECT {SELECT_COLS} FROM bridge_lead_terms WHERE room = ?1 ORDER BY term DESC LIMIT 1"
            );
            Ok(conn.query_row(&sql, [room], row_from_sql).optional()?)
        })
    }

    /// Return all recorded term rows for `room` ordered by `term ASC`.
    pub(crate) fn list_lead_terms(&self, room: &str) -> Result<Vec<LeadTermRow>> {
        self.with_conn(|conn| list_terms_conn(conn, room))
    }

    /// Record first-turn hand-off token cost for `(room, term)`.
    pub(crate) fn record_lead_handoff(
        &self,
        room: &str,
        term: u64,
        first_turn_tokens: i64,
        cache_read_tokens: i64,
    ) -> Result<bool> {
        ensure!(
            first_turn_tokens >= 0 && cache_read_tokens >= 0,
            "handoff token counts must be non-negative"
        );
        let term_i64 = i64::try_from(term).context("term overflows i64")?;
        self.with_conn(|conn| {
            ensure_table(conn)?;
            let changed = conn.execute(
                "UPDATE bridge_lead_terms
                 SET handoff_tokens = ?3,
                     handoff_cache_read_tokens = ?4
                 WHERE room = ?1 AND term = ?2",
                params![room, term_i64, first_turn_tokens, cache_read_tokens],
            )?;
            Ok(changed > 0)
        })
    }

    /// Increment `runs_finished` and optionally record an acceptance duration for `(room, term)`.
    pub(crate) fn record_lead_run_outcome(
        &self,
        room: &str,
        term: u64,
        accept_secs: Option<f64>,
    ) -> Result<bool> {
        let term_i64 = i64::try_from(term).context("term overflows i64")?;
        self.with_conn(|conn| {
            ensure_table(conn)?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let existing: Option<(i64, Option<String>)> = tx
                .query_row(
                    "SELECT runs_finished, accept_secs_json
                     FROM bridge_lead_terms
                     WHERE room = ?1 AND term = ?2",
                    params![room, term_i64],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((runs_finished, accept_raw)) = existing else {
                return Ok(false);
            };
            let mut accepts: Vec<f64> = match accept_raw {
                Some(json) if !json.is_empty() => serde_json::from_str(&json)?,
                _ => Vec::new(),
            };
            if let Some(secs) = accept_secs {
                if secs.is_finite() && secs >= 0.0 {
                    accepts.push(secs);
                }
            }
            let next_runs = runs_finished.saturating_add(1);
            let next_json = if accepts.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&accepts)?)
            };
            tx.execute(
                "UPDATE bridge_lead_terms
                 SET runs_finished = ?3,
                     accept_secs_json = ?4
                 WHERE room = ?1 AND term = ?2",
                params![room, term_i64, next_runs, next_json],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }
}

/// Module-level helper matching DESIGN 8.8.
pub(crate) fn next_term(store: &BridgeStore, room: &str) -> Result<u64> {
    store.next_lead_term(room)
}

/// Module-level helper matching DESIGN 8.8.
pub(crate) fn log(store: &BridgeStore, row: &LeadTermRow) -> Result<()> {
    store.log_lead_term(row)
}

/// Module-level helper matching DESIGN 8.8.
pub(crate) fn latest(store: &BridgeStore, room: &str) -> Result<Option<LeadTermRow>> {
    store.latest_lead_term(room)
}

/// Module-level helper matching DESIGN 8.8.
pub(crate) fn list(store: &BridgeStore, room: &str) -> Result<Vec<LeadTermRow>> {
    store.list_lead_terms(room)
}

/// Read every `bridge_lead_terms` row of `room` without creating or migrating anything.
/// An older database with no `bridge_lead_terms` table answers empty.
pub(crate) fn read_terms(db: &Path, room: &str) -> Result<Vec<LeadTermRow>> {
    let parent = db
        .parent()
        .context("bridge.db has no parent")?
        .canonicalize()?;
    let conn = Connection::open_with_flags(
        parent.join(DB_FILE),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(HOOK_BUSY)?;
    list_terms_conn(&conn, room)
}

fn same_lead(a: &LeadTermRow, b: &LeadTermRow) -> bool {
    a.session == b.session || (a.seat_lane.is_some() && a.seat_lane == b.seat_lane)
}

fn median(vals: &[f64]) -> Option<f64> {
    let mut clean: Vec<f64> = vals
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| if v == 0.0 { 0.0 } else { v })
        .collect();
    if clean.is_empty() {
        return None;
    }
    clean.sort_by(f64::total_cmp);
    let mid = clean.len() / 2;
    let out = if clean.len() % 2 == 1 {
        clean[mid]
    } else {
        (clean[mid - 1] + clean[mid]) / 2.0
    };
    Some(if out == 0.0 { 0.0 } else { out })
}

/// Compute DESIGN 16.3 outcome metrics from a slice of term rows.
pub(crate) fn compute_stats(
    room: &str,
    rows: &[LeadTermRow],
    min_term_secs: f64,
    window_secs: Option<f64>,
) -> RoomStats {
    let mut sorted: Vec<&LeadTermRow> = rows.iter().collect();
    sorted.sort_by(|a, b| a.term.cmp(&b.term).then_with(|| a.at.total_cmp(&b.at)));

    let no_lead_secs: f64 = sorted
        .iter()
        .filter_map(|r| r.gap_secs.filter(|g| g.is_finite() && *g > 0.0))
        .fold(0.0_f64, |acc, g| acc + g);
    let no_lead_minutes = if no_lead_secs <= 0.0 {
        0.0
    } else {
        no_lead_secs / 60.0
    };

    let lead_changes_per_day = if sorted.is_empty() {
        0.0
    } else if let Some(w) = window_secs.filter(|w| w.is_finite() && *w > 0.0) {
        let changes = sorted.iter().filter(|r| r.term > 1).count() as f64;
        changes / (w / 86_400.0)
    } else if sorted.len() <= 1 {
        0.0
    } else {
        let first_at = sorted[0].at;
        let last_at = sorted[sorted.len() - 1].at;
        let span = last_at - first_at;
        if !span.is_finite() || span <= 0.0 {
            0.0
        } else {
            ((sorted.len() - 1) as f64) / (span / 86_400.0)
        }
    };

    let reversed_in_min_term = sorted
        .windows(3)
        .filter(|w| {
            let (prev, mid, next) = (w[0], w[1], w[2]);
            !same_lead(prev, mid)
                && same_lead(prev, next)
                && next.at.is_finite()
                && mid.at.is_finite()
                && (next.at - mid.at) < min_term_secs
        })
        .count();

    let mut handoff_samples = 0usize;
    let mut handoff_total_tokens: i128 = 0;
    let mut handoff_total_cache_read: i128 = 0;
    let mut total_runs_finished: u64 = 0;
    let mut all_accepts = Vec::new();
    let mut per_term = Vec::with_capacity(sorted.len());

    for r in &sorted {
        total_runs_finished = total_runs_finished.saturating_add(r.runs_finished);
        all_accepts.extend(
            r.accept_secs
                .iter()
                .copied()
                .filter(|v| v.is_finite() && *v >= 0.0),
        );
        let term_cache_share = match r.handoff_tokens {
            Some(tok) if tok > 0 => {
                let cr = r.handoff_cache_read_tokens.unwrap_or(0).max(0);
                handoff_samples += 1;
                handoff_total_tokens += i128::from(tok);
                handoff_total_cache_read += i128::from(cr);
                Some((cr as f64 / tok as f64).clamp(0.0, 1.0))
            }
            _ => None,
        };
        per_term.push(TermMetric {
            term: r.term,
            provider: r.provider,
            mode: r.mode,
            how: r.how.clone(),
            runs_finished: r.runs_finished,
            median_accept_secs: median(&r.accept_secs),
            handoff_tokens: r.handoff_tokens,
            handoff_cache_read_share: term_cache_share,
        });
    }

    let avg_handoff_tokens =
        (handoff_samples > 0).then(|| handoff_total_tokens as f64 / handoff_samples as f64);
    let handoff_cache_read_share = (handoff_samples > 0 && handoff_total_tokens > 0)
        .then(|| (handoff_total_cache_read as f64 / handoff_total_tokens as f64).clamp(0.0, 1.0));

    RoomStats {
        room: room.to_string(),
        terms: sorted.len(),
        no_lead_minutes,
        lead_changes_per_day,
        reversed_in_min_term,
        handoff_samples,
        avg_handoff_tokens,
        handoff_cache_read_share,
        total_runs_finished,
        overall_median_accept_secs: median(&all_accepts),
        per_term,
    }
}

/// Load `room`'s terms from `store` and compute DESIGN 16.3 outcome metrics.
pub(crate) fn room_stats(
    store: &BridgeStore,
    room: &str,
    min_term_secs: f64,
    window_secs: Option<f64>,
) -> Result<RoomStats> {
    let rows = store.list_lead_terms(room)?;
    Ok(compute_stats(room, &rows, min_term_secs, window_secs))
}

/// Format DESIGN 16.3 outcome metrics for `bridge lead elect --stats`.
pub(crate) fn format_stats(stats: &RoomStats) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Lead outcome stats (room: {}, terms: {}):",
        stats.room, stats.terms
    );
    let _ = writeln!(
        out,
        "  minutes with no lead able to act: {:.1} min",
        stats.no_lead_minutes
    );
    let _ = writeln!(
        out,
        "  lead changes per day: {:.2}/day",
        stats.lead_changes_per_day
    );
    let _ = writeln!(
        out,
        "  changes reversed inside minimum term: {}",
        stats.reversed_in_min_term
    );
    match (stats.avg_handoff_tokens, stats.handoff_cache_read_share) {
        (Some(avg_tok), Some(share)) => {
            let _ = writeln!(
                out,
                "  hand-off cost ({} samples): {:.0} tokens avg, {:.1}% cache-read share",
                stats.handoff_samples,
                avg_tok,
                share * 100.0
            );
        }
        _ => {
            let _ = writeln!(out, "  hand-off cost: unknown (no samples)");
        }
    }
    let overall_med = stats
        .overall_median_accept_secs
        .map_or_else(|| "n/a".to_string(), |s| format!("{s:.1}s"));
    let _ = writeln!(
        out,
        "  runs finished: {} (median accept: {overall_med})",
        stats.total_runs_finished
    );
    if !stats.per_term.is_empty() {
        let _ = writeln!(out, "  per term:");
        for t in &stats.per_term {
            let med = t
                .median_accept_secs
                .map_or_else(|| "n/a".to_string(), |s| format!("{s:.1}s"));
            let handoff = match (t.handoff_tokens, t.handoff_cache_read_share) {
                (Some(tok), Some(share)) => {
                    format!("{tok} tok ({:.1}% cache-read)", share * 100.0)
                }
                _ => "unknown".to_string(),
            };
            let _ = writeln!(
                out,
                "    term {:>2} ({:<6} {:<11} {:<10}): runs={}, median_accept={}, handoff={handoff}",
                t.term,
                t.provider.as_str(),
                t.mode.as_str(),
                t.how,
                t.runs_finished,
                med
            );
        }
    }
    out
}

#[cfg(test)]
#[path = "store_lead_tests.rs"]
mod store_lead_tests;

//! S8 assertions: one table that says which claims later evidence retired.
//!
//! Four feeds write it, none of them with a model:
//!
//! * `user_decision`: a frozen seed file of owner decisions. One `claim` row each.
//! * `csr_resolve`: the latest `resolution_ledger` row per chunk.
//! * `witness`: the latest live `witness_verdicts` event per witness, expanded to
//!   its chunks through `witness_chunk_bindings`.
//! * `task`: every `resolution_proposals` row, state `proposed` (annotate only,
//!   never sinks: proposals stay invisible until a human promotes one), and the
//!   memory-link rows below, state `annotate`.
//!
//! The memory-link rows are the only mark that needs no seed file. A memory
//! file that a later session wrote and that links exactly one older memory (by
//! slug, one way only) says the older memory was overtaken. The older memory was
//! written in one conversation: the one conversation of its project with
//! chunks on both sides of the memory's `modified_ts`. Its assistant chunks in
//! the ten minutes before that write get one annotate-only row, which
//! renders as `[evolved]`. It never supersedes and never sinks. Every step
//! abstains: no link, a hub memory with several links, a link both ways, same-session link, two candidate
//! conversations, or a link written before the old memory all write nothing.
//!
//! A row with no receipt is never written; it is counted in `skipped_no_receipt`.
//! The table is additive and derived. [`Storage::rebuild_assertions`] deletes and
//! refills every source in one transaction; the csr_resolve write path upserts its
//! own row in the transaction that appends the ledger row. Both readers fail open:
//! a database without the table answers with nothing.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::witness_verdicts::LIVE_EVENT_FLOOR_SQL;
use super::Storage;

/// Receipt text cut for ledger evidence and proposals.
const EVIDENCE_RECEIPT_CHARS: usize = 80;
/// Receipt text cut for commit ids.
const OID_RECEIPT_CHARS: usize = 7;
/// Most bound parameters per batched read statement.
const MAX_PARAMS: usize = 500;
/// Seconds either side of a memory's `modified_ts` searched for the
/// conversation that wrote it.
const MEMORY_WRITE_SLACK_SECS: i64 = 120;
/// Seconds before the memory write whose assistant chunks get the mark.
const MEMORY_LOOKBACK_SECS: i64 = 600;
/// Receipt text cut for the memory-link rows (two slugs and a date).
const MEMORY_RECEIPT_CHARS: usize = 160;

/// Additive migration: table and lookup index. Safe to run twice.
pub fn migrate_assertions(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS assertions (
            id INTEGER PRIMARY KEY,
            source TEXT NOT NULL
                CHECK(source IN ('user_decision','csr_resolve','witness','task')),
            target_kind TEXT NOT NULL CHECK(target_kind IN ('chunk','session','claim')),
            target_id TEXT NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('superseded','annotate','proposed')),
            claim TEXT,
            pattern_json TEXT,
            receipt TEXT NOT NULL CHECK(length(receipt)>0),
            asserted_at TEXT,
            source_row TEXT,
            UNIQUE(source,target_kind,target_id)
         );
         CREATE INDEX IF NOT EXISTS idx_assertions_target
            ON assertions(target_kind, target_id);",
    )?;
    Ok(())
}

/// One assertion as a reader sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    pub source: String,
    pub target_kind: String,
    pub target_id: String,
    pub state: String,
    pub claim: Option<String>,
    pub receipt: String,
}

/// One owner decision from the frozen seed file.
#[derive(Debug, Clone, Deserialize)]
pub struct UserDecision {
    pub key: String,
    pub subject_terms: Vec<String>,
    pub superseded_phrases: Vec<String>,
    pub current_phrases: Vec<String>,
    pub current_claim: String,
    pub decided_at: String,
    pub receipt: String,
}

#[derive(Deserialize)]
struct DecisionFile {
    decisions: Vec<UserDecision>,
}

/// Read the `decisions` array of a seed file.
pub fn load_decisions(path: &Path) -> Result<Vec<UserDecision>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("read decisions file {}", path.display()))?;
    let file: DecisionFile = serde_json::from_str(&raw)
        .with_context(|| format!("parse decisions file {}", path.display()))?;
    Ok(file.decisions)
}

/// Meta key: fingerprint of the inputs the last rebuild read.
const META_FINGERPRINT: &str = "assertions_fingerprint";
/// Meta key: rows the last rebuild wrote.
const META_BUILT_ROWS: &str = "assertions_built_rows";

/// Where the owner-decision seed lives: `CSR_USER_DECISIONS` when set, else
/// `user-decisions.json` beside the database. `None` when the file does not
/// exist, so a data dir without one builds from the DB feeds alone.
pub fn default_decisions_path(db_path: &Path) -> Option<PathBuf> {
    let env = std::env::var("CSR_USER_DECISIONS")
        .ok()
        .filter(|v| !v.trim().is_empty());
    default_decisions_path_from(env.as_deref(), db_path)
}

/// [`default_decisions_path`] with the env value passed in.
pub fn default_decisions_path_from(env: Option<&str>, db_path: &Path) -> Option<PathBuf> {
    let candidate = match env {
        Some(path) => PathBuf::from(path),
        None => db_path.parent()?.join("user-decisions.json"),
    };
    candidate.is_file().then_some(candidate)
}

/// A `claim` row read back: the match rule of one user decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimAssertion {
    pub key: String,
    pub subject_terms: Vec<String>,
    pub superseded_phrases: Vec<String>,
    pub current_phrases: Vec<String>,
    pub receipt: String,
}

impl ClaimAssertion {
    /// The frozen rule: every subject term, at least one superseded phrase, no
    /// current phrase. Case-insensitive, no date bound. Empty phrases are ignored.
    pub fn matches(&self, text: &str) -> bool {
        let hay = text.to_lowercase();
        let has = |p: &String| {
            let p = p.trim().to_lowercase();
            !p.is_empty() && hay.contains(&p)
        };
        let blank = |p: &String| p.trim().is_empty();
        self.subject_terms.iter().filter(|t| !blank(t)).all(has)
            && self.superseded_phrases.iter().any(has)
            && !self.current_phrases.iter().any(has)
    }
}

/// What one rebuild wrote.
#[derive(Debug, Clone, Serialize, Default)]
pub struct AssertionBuildReport {
    /// Keyed `<source>/<state>`.
    pub by_source_state: BTreeMap<String, i64>,
    pub skipped_no_receipt: i64,
    pub elapsed_ms: u64,
}

/// A row to insert, before the receipt check.
struct Row {
    source: &'static str,
    target_kind: &'static str,
    target_id: String,
    state: &'static str,
    claim: Option<String>,
    pattern_json: Option<String>,
    receipt: String,
    asserted_at: Option<String>,
    source_row: Option<String>,
}

fn cut(text: &str, chars: usize) -> String {
    text.trim().chars().take(chars).collect()
}

/// Assertion state for a ledger verdict. Only an owner-confirmed `resolved`
/// supersedes (and so can sink a chunk); an agent's claim of resolution stays an
/// annotation, the same gate `apply_resolutions` applies.
fn resolve_state(status: &str, ledger_source: &str) -> &'static str {
    match status {
        "resolved"
            if ledger_source == crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED =>
        {
            "superseded"
        }
        _ => "annotate",
    }
}

/// True for a `csr_resolve` row that claims `superseded` without an owner
/// confirmation behind it. Tables built before the confirmation gate hold such
/// rows; a reader must not let them rank anything. A row with no readable
/// `ledger_source` counts as unconfirmed.
fn unconfirmed_resolve_supersession(source: &str, state: &str, pattern_json: Option<&str>) -> bool {
    if source != "csr_resolve" || state != "superseded" {
        return false;
    }
    let ledger_source = pattern_json
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|v| {
            v.get("ledger_source")
                .and_then(|s| s.as_str().map(str::to_owned))
        });
    ledger_source.as_deref() != Some(crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED)
}

fn table_exists(conn: &Connection) -> bool {
    conn.prepare("SELECT 1 FROM assertions LIMIT 0").is_ok()
}

fn insert_row(tx: &Transaction<'_>, row: &Row, report: &mut AssertionBuildReport) -> Result<()> {
    if row.receipt.trim().is_empty() {
        report.skipped_no_receipt += 1;
        return Ok(());
    }
    tx.execute(
        "INSERT INTO assertions
            (source, target_kind, target_id, state, claim, pattern_json, receipt,
             asserted_at, source_row)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            row.source,
            row.target_kind,
            row.target_id,
            row.state,
            row.claim,
            row.pattern_json,
            row.receipt,
            row.asserted_at,
            row.source_row
        ],
    )?;
    *report
        .by_source_state
        .entry(format!("{}/{}", row.source, row.state))
        .or_insert(0) += 1;
    Ok(())
}

fn feed_user_decisions(
    tx: &Transaction<'_>,
    decisions: &[UserDecision],
    report: &mut AssertionBuildReport,
) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for d in decisions {
        if !seen.insert(d.key.as_str()) {
            anyhow::bail!("duplicate decision key '{}'", d.key);
        }
        let pattern = serde_json::json!({
            "subject_terms": d.subject_terms,
            "superseded_phrases": d.superseded_phrases,
            "current_phrases": d.current_phrases,
        });
        insert_row(
            tx,
            &Row {
                source: "user_decision",
                target_kind: "claim",
                target_id: d.key.clone(),
                state: "superseded",
                claim: Some(d.current_claim.clone()),
                pattern_json: Some(pattern.to_string()),
                receipt: d.receipt.clone(),
                asserted_at: Some(d.decided_at.clone()),
                source_row: None,
            },
            report,
        )?;
    }
    Ok(())
}

fn feed_csr_resolve(tx: &Transaction<'_>, report: &mut AssertionBuildReport) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT id, chunk_id, status, evidence, claim, source, created_at
         FROM resolution_ledger
         WHERE id IN (SELECT MAX(id) FROM resolution_ledger GROUP BY chunk_id)
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (id, chunk_id, status, evidence, claim, ledger_source, created_at) in rows {
        insert_row(
            tx,
            &resolve_row(
                id,
                chunk_id,
                &status,
                &evidence,
                claim,
                &ledger_source,
                created_at,
            ),
            report,
        )?;
    }
    Ok(())
}

fn resolve_row(
    id: i64,
    chunk_id: String,
    status: &str,
    evidence: &str,
    claim: Option<String>,
    ledger_source: &str,
    created_at: Option<String>,
) -> Row {
    Row {
        source: "csr_resolve",
        target_kind: "chunk",
        target_id: chunk_id,
        state: resolve_state(status, ledger_source),
        claim,
        pattern_json: Some(
            serde_json::json!({ "status": status, "ledger_source": ledger_source }).to_string(),
        ),
        receipt: cut(evidence, EVIDENCE_RECEIPT_CHARS),
        asserted_at: created_at,
        source_row: Some(format!("resolution_ledger:{id}")),
    }
}

fn feed_witness(tx: &Transaction<'_>, report: &mut AssertionBuildReport) -> Result<()> {
    // Latest live event per witness; a chunk bound to several witnesses takes
    // the event with the highest id.
    let sql = format!(
        "SELECT b.chunk_id, v.id, v.witness_id, v.verdict,
                COALESCE(NULLIF(TRIM(v.receipt_oid), ''), v.observed_head_oid),
                v.created_at
         FROM witness_verdicts v
         JOIN witness_chunk_bindings b ON b.witness_id = v.witness_id
         WHERE v.id IN (
                SELECT MAX(id) FROM witness_verdicts
                WHERE id > {LIVE_EVENT_FLOOR_SQL} GROUP BY witness_id)
           AND v.verdict IN ('anchor_obsolete','superseded_by')
         ORDER BY v.id, b.chunk_id"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    // Rows arrive in ascending event id: the last event for a chunk wins.
    type Event = (i64, i64, String, Option<String>, Option<String>);
    let mut latest: BTreeMap<String, Event> = BTreeMap::new();
    for (chunk_id, vid, witness_id, verdict, oid, created_at) in rows {
        latest.insert(chunk_id, (vid, witness_id, verdict, oid, created_at));
    }
    for (chunk_id, (vid, witness_id, verdict, oid, created_at)) in latest {
        let state = if verdict == "anchor_obsolete" {
            "superseded"
        } else {
            "annotate"
        };
        insert_row(
            tx,
            &Row {
                source: "witness",
                target_kind: "chunk",
                target_id: chunk_id,
                state,
                claim: None,
                pattern_json: Some(
                    serde_json::json!({ "witness_id": witness_id, "verdict": verdict }).to_string(),
                ),
                receipt: cut(oid.as_deref().unwrap_or(""), OID_RECEIPT_CHARS),
                asserted_at: created_at,
                source_row: Some(format!("witness_verdicts:{vid}")),
            },
            report,
        )?;
    }
    Ok(())
}

fn feed_task(tx: &Transaction<'_>, report: &mut AssertionBuildReport) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT id, chunk_id, claim, evidence, session_id, created_at
         FROM resolution_proposals
         WHERE id IN (SELECT MAX(id) FROM resolution_proposals GROUP BY chunk_id)
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (id, chunk_id, claim, evidence, session_id, created_at) in rows {
        insert_row(
            tx,
            &Row {
                source: "task",
                target_kind: "chunk",
                target_id: chunk_id,
                state: "proposed",
                claim,
                pattern_json: Some(serde_json::json!({ "session_id": session_id }).to_string()),
                receipt: cut(&evidence, EVIDENCE_RECEIPT_CHARS),
                asserted_at: created_at,
                source_row: Some(format!("resolution_proposals:{id}")),
            },
            report,
        )?;
    }
    Ok(())
}

/// The `task` / `annotate` rows: chunks whose session wrote a memory that a
/// later session's memory links. Annotate only, `INSERT OR IGNORE` so a
/// proposal on the same chunk keeps the one `task` slot. Fails open when the
/// memory registry or the chunk tables are missing.
fn feed_memory_evolved(tx: &Transaction<'_>, report: &mut AssertionBuildReport) -> Result<()> {
    struct Pair {
        old_slug: String,
        old_project: String,
        t_old: String,
        new_slug: String,
        t_new: String,
        new_session: String,
    }
    let pairs = {
        let Ok(mut stmt) = tx.prepare(
            "SELECT o.slug, o.project, o.modified_ts, n.slug, n.modified_ts,
                    COALESCE(n.origin_session_id, '')
             FROM memory_registry n, json_each(n.links_json) l
             JOIN memory_registry o ON o.slug = l.value
             WHERE json_array_length(n.links_json) = 1
               AND o.file_path <> n.file_path
               AND o.project = n.project
               AND o.mem_type = n.mem_type
               AND o.modified_ts < n.modified_ts
               AND NOT EXISTS (SELECT 1 FROM json_each(o.links_json) b
                               WHERE b.value = n.slug)
             ORDER BY n.modified_ts DESC, n.slug, o.slug",
        ) else {
            return Ok(());
        };
        let rows = stmt.query_map([], |r| {
            Ok(Pair {
                old_slug: r.get(0)?,
                old_project: r.get(1)?,
                t_old: r.get(2)?,
                new_slug: r.get(3)?,
                t_new: r.get(4)?,
                new_session: r.get(5)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for pair in pairs {
        // The memory dir name is `-` plus the project path with `/` as `-`; a
        // chunk's project name is that path's last component(s).
        let project_matches = |name: &str| {
            !name.is_empty()
                && pair.old_project.len() > name.len()
                && pair.old_project.ends_with(name)
                && pair.old_project.as_bytes()[pair.old_project.len() - name.len() - 1] == b'-'
        };
        let writers = {
            let mut stmt = tx.prepare_cached(
                "SELECT conversation_id, project_name, MIN(timestamp), MAX(timestamp)
                 FROM chunks
                 WHERE timestamp BETWEEN strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?2)
                                     AND strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?3)
                   AND is_sidechain = 0 AND source = 'conversation'
                 GROUP BY conversation_id, project_name",
            )?;
            let rows = stmt.query_map(
                params![
                    pair.t_old,
                    format!("-{MEMORY_WRITE_SLACK_SECS} seconds"),
                    format!("+{MEMORY_WRITE_SLACK_SECS} seconds")
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut candidates = writers
            .into_iter()
            .filter(|(_, project, _, _)| project_matches(project));
        let (Some((conv, project, first, last)), None) = (candidates.next(), candidates.next())
        else {
            continue;
        };
        // The conversation straddles the write, and the link comes from a
        // different conversation that began after this one ended.
        if !(first <= pair.t_old && pair.t_old <= last) || pair.new_session == conv {
            continue;
        }
        let conv_last: Option<String> = tx.query_row(
            "SELECT MAX(timestamp) FROM chunks WHERE conversation_id = ?1",
            [&conv],
            |r| r.get(0),
        )?;
        if conv_last.is_none_or(|t| t >= pair.t_new) {
            continue;
        }
        let targets = {
            let mut stmt = tx.prepare_cached(
                "SELECT c.id
                 FROM chunks c JOIN chunk_provenance p ON p.chunk_id = c.id
                 WHERE c.project_name = ?1 AND c.conversation_id = ?2
                   AND c.timestamp BETWEEN strftime('%Y-%m-%dT%H:%M:%fZ', ?3, ?4) AND ?3
                   AND p.author = 'assistant'
                 ORDER BY c.timestamp, c.id",
            )?;
            let rows = stmt.query_map(
                params![
                    project,
                    conv,
                    pair.t_old,
                    format!("-{MEMORY_LOOKBACK_SECS} seconds")
                ],
                |r| r.get::<_, String>(0),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let day: String = pair.t_new.chars().take(10).collect();
        let receipt = cut(
            &format!("memory {} ({day}) links {}", pair.new_slug, pair.old_slug),
            MEMORY_RECEIPT_CHARS,
        );
        let pattern = serde_json::json!({
            "kind": "memory_link",
            "old_memory": pair.old_slug,
            "new_memory": pair.new_slug,
            "session": conv,
        })
        .to_string();
        for chunk_id in targets {
            let n = tx.execute(
                "INSERT OR IGNORE INTO assertions
                    (source, target_kind, target_id, state, claim, pattern_json, receipt,
                     asserted_at, source_row)
                 VALUES ('task', 'chunk', ?1, 'annotate', NULL, ?2, ?3, ?4, ?5)",
                params![
                    chunk_id,
                    pattern,
                    receipt,
                    pair.t_new,
                    format!("memory_registry:{}", pair.new_slug)
                ],
            )?;
            if n > 0 {
                *report
                    .by_source_state
                    .entry("task/annotate".to_string())
                    .or_insert(0) += 1;
            }
        }
    }
    Ok(())
}

/// Re-derive the csr_resolve assertion of each chunk from its newest ledger row,
/// inside the caller's transaction. The write path of csr_resolve calls this
/// after it appends ledger rows. No-op when the table is missing. A newest row
/// with no receipt removes the old assertion, as a rebuild would.
pub(crate) fn upsert_resolution_assertions(conn: &Connection, chunk_ids: &[String]) -> Result<()> {
    if chunk_ids.is_empty() || !table_exists(conn) {
        return Ok(());
    }
    for chunk_id in chunk_ids {
        let newest = conn.query_row(
            "SELECT id, status, evidence, claim, source, created_at
             FROM resolution_ledger WHERE chunk_id = ?1 ORDER BY id DESC LIMIT 1",
            [chunk_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        );
        let (id, status, evidence, claim, ledger_source, created_at) = match newest {
            Ok(v) => v,
            Err(rusqlite::Error::QueryReturnedNoRows) => continue,
            Err(e) => return Err(e.into()),
        };
        let row = resolve_row(
            id,
            chunk_id.clone(),
            &status,
            &evidence,
            claim,
            &ledger_source,
            created_at,
        );
        if row.receipt.is_empty() {
            conn.execute(
                "DELETE FROM assertions
                 WHERE source='csr_resolve' AND target_kind='chunk' AND target_id=?1",
                [chunk_id],
            )?;
            continue;
        }
        conn.execute(
            "INSERT INTO assertions
                (source, target_kind, target_id, state, claim, pattern_json, receipt,
                 asserted_at, source_row)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(source, target_kind, target_id) DO UPDATE SET
                state = excluded.state, claim = excluded.claim,
                pattern_json = excluded.pattern_json, receipt = excluded.receipt,
                asserted_at = excluded.asserted_at, source_row = excluded.source_row",
            params![
                row.source,
                row.target_kind,
                row.target_id,
                row.state,
                row.claim,
                row.pattern_json,
                row.receipt,
                row.asserted_at,
                row.source_row
            ],
        )?;
    }
    Ok(())
}

fn state_rank(state: &str) -> u8 {
    match state {
        "superseded" => 0,
        "annotate" => 1,
        _ => 2,
    }
}

fn source_rank(source: &str) -> u8 {
    match source {
        "user_decision" => 0,
        "csr_resolve" => 1,
        "witness" => 2,
        _ => 3,
    }
}

impl Storage {
    /// Delete and refill every source in one transaction.
    pub fn rebuild_assertions(&self, decisions: &[UserDecision]) -> Result<AssertionBuildReport> {
        let started = Instant::now();
        self.with_connection(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            tx.execute("DELETE FROM assertions", [])?;
            let mut report = AssertionBuildReport::default();
            feed_user_decisions(&tx, decisions, &mut report)?;
            feed_csr_resolve(&tx, &mut report)?;
            feed_witness(&tx, &mut report)?;
            feed_task(&tx, &mut report)?;
            feed_memory_evolved(&tx, &mut report)?;
            tx.commit()?;
            report.elapsed_ms = started.elapsed().as_millis() as u64;
            Ok(report)
        })
    }

    /// Rebuild the assertions only when an input changed. The fingerprint is
    /// `max(resolution_ledger.id)`, `max(witness_verdicts.id)`,
    /// `count(resolution_proposals)`, the memory registry's row count and newest
    /// file mtime, and the blake3 of the decisions file bytes
    /// (empty when there is none), kept in the `assertions_fingerprint` meta
    /// row. A missing table is created first; an empty table is rebuilt unless
    /// the last build wrote no rows (then the same inputs would write none
    /// again). `Ok(None)` means nothing was due. An unreadable or unparsable
    /// decisions file is an error and leaves the table as it was.
    pub fn ensure_assertions_fresh(
        &self,
        decisions: Option<&Path>,
    ) -> Result<Option<AssertionBuildReport>> {
        let (decisions_hash, parsed) = match decisions {
            Some(path) => {
                let bytes = std::fs::read(path)
                    .with_context(|| format!("read decisions file {}", path.display()))?;
                let hash = blake3::hash(&bytes).to_hex().to_string();
                let file: DecisionFile = serde_json::from_slice(&bytes)
                    .with_context(|| format!("parse decisions file {}", path.display()))?;
                (hash, file.decisions)
            }
            None => (String::new(), Vec::new()),
        };
        let (fingerprint, stored, built_rows, empty) = self.with_connection(|conn| {
            let missing = !table_exists(conn);
            if missing {
                migrate_assertions(conn)?;
            }
            // A table an older build never had reads as -1, not as an error.
            let scalar = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(-1) };
            let fingerprint = format!(
                "v1|ledger={}|verdicts={}|proposals={}|decisions={}|memories={}.{}",
                scalar("SELECT COALESCE(MAX(id),0) FROM resolution_ledger"),
                scalar("SELECT COALESCE(MAX(id),0) FROM witness_verdicts"),
                scalar("SELECT COUNT(*) FROM resolution_proposals"),
                decisions_hash,
                scalar("SELECT COUNT(*) FROM memory_registry"),
                scalar("SELECT COALESCE(MAX(file_mtime),0) FROM memory_registry"),
            );
            let empty = missing || scalar("SELECT EXISTS(SELECT 1 FROM assertions)") == 0;
            Ok((
                fingerprint,
                crate::storage::queries::get_meta(conn, META_FINGERPRINT)?,
                crate::storage::queries::get_meta(conn, META_BUILT_ROWS)?,
                empty,
            ))
        })?;
        let wiped = empty && built_rows.as_deref() != Some("0");
        if stored.as_deref() == Some(fingerprint.as_str()) && !wiped {
            return Ok(None);
        }
        let report = self.rebuild_assertions(&parsed)?;
        let rows: i64 = report.by_source_state.values().sum();
        self.set_meta(META_FINGERPRINT, &fingerprint)?;
        self.set_meta(META_BUILT_ROWS, &rows.to_string())?;
        Ok(Some(report))
    }

    /// Assertions on the given chunks and sessions, keyed by target id. When
    /// several sources hit one target the strongest state wins (superseded, then
    /// annotate, then proposed), ties broken by source order. Fails open.
    pub fn assertions_for_targets(
        &self,
        chunk_ids: &[&str],
        session_ids: &[&str],
    ) -> Result<HashMap<String, Assertion>> {
        self.with_connection(|conn| {
            let mut out: HashMap<String, Assertion> = HashMap::new();
            if !table_exists(conn) {
                return Ok(out);
            }
            for (kind, ids) in [("chunk", chunk_ids), ("session", session_ids)] {
                for batch in ids.chunks(MAX_PARAMS - 1) {
                    let marks = (0..batch.len())
                        .map(|i| format!("?{}", i + 2))
                        .collect::<Vec<_>>()
                        .join(",");
                    let sql = format!(
                        "SELECT source, target_kind, target_id, state, claim, receipt, pattern_json
                         FROM assertions
                         WHERE target_kind = ?1 AND target_id IN ({marks})"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let mut args: Vec<&dyn rusqlite::ToSql> = vec![&kind];
                    args.extend(batch.iter().map(|s| s as &dyn rusqlite::ToSql));
                    let rows = stmt.query_map(args.as_slice(), |r| {
                        let row = Assertion {
                            source: r.get(0)?,
                            target_kind: r.get(1)?,
                            target_id: r.get(2)?,
                            state: r.get(3)?,
                            claim: r.get(4)?,
                            receipt: r.get(5)?,
                        };
                        let pattern_json: Option<String> = r.get(6)?;
                        Ok((row, pattern_json))
                    })?;
                    for row in rows {
                        let (row, pattern_json) = row?;
                        if unconfirmed_resolve_supersession(
                            &row.source,
                            &row.state,
                            pattern_json.as_deref(),
                        ) {
                            continue;
                        }
                        let better = match out.get(&row.target_id) {
                            None => true,
                            Some(cur) => {
                                (state_rank(&row.state), source_rank(&row.source))
                                    < (state_rank(&cur.state), source_rank(&cur.source))
                            }
                        };
                        if better {
                            out.insert(row.target_id.clone(), row);
                        }
                    }
                }
            }
            Ok(out)
        })
    }

    /// The match rule of every user decision. Fails open.
    pub fn claim_assertions(&self) -> Result<Vec<ClaimAssertion>> {
        self.with_connection(|conn| {
            if !table_exists(conn) {
                return Ok(Vec::new());
            }
            let mut stmt = conn.prepare(
                "SELECT target_id, pattern_json, receipt FROM assertions
                 WHERE source = 'user_decision' AND target_kind = 'claim'
                 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            #[derive(Deserialize, Default)]
            struct Pattern {
                #[serde(default)]
                subject_terms: Vec<String>,
                #[serde(default)]
                superseded_phrases: Vec<String>,
                #[serde(default)]
                current_phrases: Vec<String>,
            }
            let mut out = Vec::with_capacity(rows.len());
            for (key, pattern, receipt) in rows {
                let p: Pattern = pattern
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                out.push(ClaimAssertion {
                    key,
                    subject_terms: p.subject_terms,
                    superseded_phrases: p.superseded_phrases,
                    current_phrases: p.current_phrases,
                    receipt,
                });
            }
            Ok(out)
        })
    }

    /// Rows for `assertions list`, newest first. Fails open.
    pub fn list_assertions(
        &self,
        source: Option<&str>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>> {
        self.with_connection(|conn| {
            if !table_exists(conn) {
                return Ok(Vec::new());
            }
            let mut stmt = conn.prepare(
                "SELECT id, source, target_kind, target_id, state, claim, receipt,
                        asserted_at, source_row
                 FROM assertions WHERE (?1 IS NULL OR source = ?1)
                 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![source, limit as i64], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, i64>(0)?,
                    "source": r.get::<_, String>(1)?,
                    "target_kind": r.get::<_, String>(2)?,
                    "target_id": r.get::<_, String>(3)?,
                    "state": r.get::<_, String>(4)?,
                    "claim": r.get::<_, Option<String>>(5)?,
                    "receipt": r.get::<_, String>(6)?,
                    "asserted_at": r.get::<_, Option<String>>(7)?,
                    "source_row": r.get::<_, Option<String>>(8)?,
                }))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }
}

/// `csr-engine assertions build`: rebuild and return the report as JSON text.
pub fn cli_build(db_path: &Path, decisions: &Path, out: Option<&Path>) -> Result<String> {
    let decisions = load_decisions(decisions)?;
    let storage = Storage::open(db_path)?;
    storage.set_busy_timeout(std::time::Duration::from_secs(30))?;
    let report = storage.rebuild_assertions(&decisions)?;
    let text = serde_json::to_string_pretty(&report)?;
    if let Some(out) = out {
        std::fs::write(out, &text).with_context(|| format!("write {}", out.display()))?;
    }
    Ok(text)
}

/// `csr-engine assertions list`.
pub fn cli_list(db_path: &Path, source: Option<&str>, limit: usize) -> Result<String> {
    let storage = Storage::open(db_path)?;
    let rows = storage.list_assertions(source, limit)?;
    Ok(serde_json::to_string_pretty(&rows)?)
}

/// Build or refresh the assertions before anything reads them. Fails open:
/// a failure is one line on stderr (stdout may be the JSON-RPC channel) and the
/// run goes on with the table as it was.
pub fn refresh_at_startup(storage: &Storage, db_path: &Path) {
    let decisions = default_decisions_path(db_path);
    match storage.ensure_assertions_fresh(decisions.as_deref()) {
        Ok(Some(report)) => {
            let rows: i64 = report.by_source_state.values().sum();
            eprintln!(
                "CSR: assertions built at startup: {rows} rows in {} ms",
                report.elapsed_ms
            );
        }
        Ok(None) => {}
        Err(e) => eprintln!("CSR: assertions not refreshed (failing open): {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(s: &Storage, sql: &str) {
        s.with_connection(|c| Ok(c.execute_batch(sql)?)).unwrap();
    }

    // ---- F1b: assertions are built at startup and on the daemon tick ----

    fn f1b_decisions_file(dir: &Path, phrase: &str) -> PathBuf {
        let path = dir.join("user-decisions.json");
        let body = format!(
            r#"{{"decisions":[{{"key":"k1","subject_terms":["fork","PR"],
            "superseded_phrases":["{phrase}"],"current_phrases":["--admin --squash"],
            "current_claim":"merge with --admin","decided_at":"2026-08-18",
            "receipt":"memory file"}}]}}"#
        );
        std::fs::write(&path, body).unwrap();
        path
    }

    fn f1b_count(s: &Storage) -> i64 {
        s.with_connection(|c| Ok(c.query_row("SELECT COUNT(*) FROM assertions", [], |r| r.get(0))?))
            .unwrap()
    }

    #[test]
    fn f1b_assert_startup_builds_missing_table() {
        let dir = tempfile::tempdir().unwrap();
        let decisions = f1b_decisions_file(dir.path(), "unmergeable");
        let s = Storage::open_memory().unwrap();
        exec(&s, "DROP TABLE assertions");
        let report = s
            .ensure_assertions_fresh(Some(&decisions))
            .unwrap()
            .expect("a missing table must be built");
        assert_eq!(report.by_source_state["user_decision/superseded"], 1);
        assert_eq!(f1b_count(&s), 1);
        assert_eq!(s.claim_assertions().unwrap().len(), 1);
        // The seed beside the database is found without a flag.
        let db = dir.path().join("csr-engine.db");
        assert_eq!(
            default_decisions_path_from(None, &db),
            Some(dir.path().join("user-decisions.json"))
        );
        let other = tempfile::tempdir().unwrap();
        let elsewhere = f1b_decisions_file(other.path(), "x");
        assert_eq!(
            default_decisions_path_from(elsewhere.to_str(), &db),
            Some(elsewhere.clone())
        );
        let bare = tempfile::tempdir().unwrap();
        assert_eq!(
            default_decisions_path_from(None, &bare.path().join("csr-engine.db")),
            None
        );
    }
}

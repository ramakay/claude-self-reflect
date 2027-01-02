//! Read-only, project-scoped evidence feeds for session recaps.

use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use rusqlite::params;

use super::dream_delivery::{self, DeliveryChannel, DreamHeadline};
use super::witness_verdicts::LIVE_EVENT_FLOOR_SQL;
use super::Storage;
use crate::hooks::recap::{
    CorrectionIdentity, CorrectionLine, DreamClause, RetiredLine, SettledFact,
};

const LEDGER_FEED_LIMIT: i64 = 5;
const RETIRED_FEED_LIMIT: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumptionMode {
    Off,
    AnnotateOnly,
    Full,
}

/// `CSR_DREAM_CONSUMPTION`, the shared switch for dream-verdict consumers.
/// `off`/`0`/`false`: no `[evolved]`/`[stale anchor]` search notes, no recap
/// clause, no status verdict counters. Unset or `annotate` (the default): the
/// search notes with commit receipts and the status counters, never a rank
/// change. `full`/`1`/`true`: additionally the rank sink and the recap
/// "Learnt-then-retired while away:" clause (see `recap_retired_since_with`).
/// Unrecognised values read as `annotate`. Not yet gated by this switch: the
/// static `dream --report`, the live journal feeds and the unread badge
/// (Codex review 2026-09-14, open).
pub fn dream_consumption_mode_from(value: Option<&str>) -> ConsumptionMode {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("0" | "false" | "off") => ConsumptionMode::Off,
        Some("1" | "true" | "full") => ConsumptionMode::Full,
        Some("annotate") | None => ConsumptionMode::AnnotateOnly,
        Some(_) => ConsumptionMode::AnnotateOnly,
    }
}

pub fn dream_consumption_mode() -> ConsumptionMode {
    dream_consumption_mode_from(std::env::var("CSR_DREAM_CONSUMPTION").ok().as_deref())
}

static RECEIPT_OID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\b(?:receipt(?:_oid)?|commit|oid|sha(?:-?1)?|verified\s+at)(?:\s*[:=#]\s*|\s+)([0-9a-f]{7,40})\b|\b([0-9a-f]{7,40})\b\s+--|\b([0-9a-f]{40})\b|^([0-9a-f]{7,40})$)",
    )
    .expect("valid receipt OID regex")
});

/// Exclusions for automatic context only. Explicit retrieval keeps the
/// original source and its provenance. A correction can invalidate an exact
/// earlier claim from the same primary transcript, never similar prose in
/// another session or a sibling agent's correction.
pub(crate) fn automatic_exclusions(
    conn: &rusqlite::Connection,
    ids: &[String],
) -> Result<std::collections::HashSet<String>> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let ids = serde_json::to_string(ids)?;
    let mut stmt = conn.prepare_cached(
        "SELECT c.id FROM chunks c WHERE c.id IN (SELECT value FROM json_each(?1))
           AND (c.source = 'native_compact'
             OR EXISTS (SELECT 1 FROM chunk_spans s JOIN provenance_events e ON e.event_id = s.event_id
                         WHERE s.chunk_id = c.id AND e.channel = ?2)
             OR EXISTS (SELECT 1 FROM resolution_ledger r
                         WHERE r.chunk_id = c.id AND r.source = 'user_confirmed'
                           AND r.status = 'resolved' AND r.id = (SELECT MAX(latest.id)
                             FROM resolution_ledger latest WHERE latest.chunk_id = c.id
                               AND latest.source = 'user_confirmed'))
             OR EXISTS (SELECT 1 FROM intent_events i
                         WHERE i.session_id = c.conversation_id AND i.project = c.project_name
                           AND i.kind = 'correction' AND julianday(i.ts) > julianday(c.timestamp)
                           AND instr(i.transcript_path, '/subagents/') = 0
                           AND substr(i.transcript_path, -length(c.conversation_id) - 7)
                               = '/' || c.conversation_id || '.jsonl'
                           AND length(trim(i.prior_claim)) >= 24
                           AND instr(c.content, i.prior_claim) > 0))",
    )?;
    let rows = stmt.query_map(params![ids, crate::import::recall_origin::CHANNEL], |row| {
        row.get(0)
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Keep receipts compact: prefer a git-style short OID, otherwise a short
/// human-readable preview of the evidence text.
pub(super) fn shorten_receipt(evidence: &str) -> String {
    RECEIPT_OID_RE
        .captures_iter(evidence)
        .find_map(|captures| {
            if let Some(contextual_oid) = captures.get(1) {
                return Some(contextual_oid.as_str());
            }
            (2..=4)
                .filter_map(|group| captures.get(group))
                .map(|matched| matched.as_str())
                .find(|candidate| candidate.chars().any(|c| c.is_ascii_alphabetic()))
        })
        .map(|oid| oid.chars().take(7).collect())
        .unwrap_or_else(|| evidence.chars().take(24).collect())
}

impl Storage {
    /// Corrections from the episode's own primary transcript. This narrow
    /// join is safe after the host verifies the root belongs to its workspace.
    pub(crate) fn scoped_host_corrections(
        &self,
        project: &str,
        session_id: &str,
        since: &str,
    ) -> Result<Vec<CorrectionLine>> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT quote, turn, substr(datetime(ts),1,10) FROM intent_events
                 WHERE project=?1 AND session_id=?2 AND kind='correction'
                   AND julianday(ts) >= julianday(?3)
                   AND instr(transcript_path, '/subagents/')=0
                   AND substr(transcript_path, -length(?2)-7) = '/' || ?2 || '.jsonl'
                 ORDER BY julianday(ts) DESC, id DESC LIMIT 2",
            )?;
            let rows = stmt
                .query_map(params![project, session_id, since], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u32>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows
                .into_iter()
                .filter_map(|(quote, turn, date)| {
                    let decoded =
                        serde_json::from_str::<String>(&format!("\"{quote}\"")).unwrap_or(quote);
                    let quote = crate::extraction::provenance::extractable(&decoded)?;
                    Some(CorrectionLine {
                        quote,
                        session8: session_id.chars().take(8).collect(),
                        turn,
                        date,
                    })
                })
                .collect())
        })
    }

    /// Newest correction/redirect receipts for the project since `since_ts`.
    pub fn recap_corrections(
        &self,
        project: &str,
        since_ts: &str,
        limit: usize,
    ) -> Result<Vec<CorrectionLine>> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        let mut statement = conn.prepare(
            "SELECT quote, session_id, turn, SUBSTR(datetime(ts), 1, 10)
             FROM intent_events
             WHERE project = ?1
               AND kind IN ('correction', 'redirect')
               AND julianday(ts) >= julianday(?2)
             ORDER BY julianday(ts) DESC, id DESC
             LIMIT ?3",
        )?;
        let rows = statement
            .query_map(params![project, since_ts, i64::try_from(limit)?], |row| {
                let quote: String = row.get(0)?;
                let session_id: String = row.get(1)?;
                let turn: i64 = row.get(2)?;
                Ok(CorrectionLine {
                    quote: quote.chars().take(90).collect(),
                    session8: session_id.chars().take(8).collect(),
                    turn: u32::try_from(turn).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?,
                    date: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Record correction entries selected structurally by the recap composer.
    pub fn record_correction_deliveries(
        &self,
        target_session_id: &str,
        corrections: &[CorrectionIdentity],
    ) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        let mut recorded = 0;
        for line in corrections {
            recorded += conn.execute(
                "INSERT OR IGNORE INTO correction_deliveries
                        (source_session8, source_turn, source_date, target_session_id)
                     VALUES (?1, ?2, ?3, ?4)",
                params![line.session8, line.turn, line.date, target_session_id],
            )?;
        }
        Ok(recorded)
    }

    /// User-confirmed resolution evidence for the previous conversation and
    /// current project. The highest confirmed ledger id is current; agent
    /// observations are suppressed under the recap's abstention-first policy.
    pub fn recap_ledger_feeds(
        &self,
        project: &str,
        conversation_id: &str,
    ) -> Result<(Vec<SettledFact>, Vec<SettledFact>)> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;

        // The caller passes the session file id, which IS the main transcript's
        // conversation_id. Facts authored inside this session's sidechains live
        // on chunks with their own conversation_id but point back to the parent
        // via chunk_provenance.source_conv_id — the second UNION arm credits
        // them through idx_chunk_provenance_source_conv (no scans either way).
        let mut settled_statement = conn.prepare(
            "SELECT claim, evidence, status, source FROM (
                 SELECT COALESCE(r.claim, '') AS claim, r.evidence AS evidence,
                        r.status AS status, r.source AS source, r.id AS rid
                 FROM chunks c INDEXED BY idx_chunks_conversation
                 JOIN resolution_ledger r ON r.chunk_id = c.id
                 WHERE c.conversation_id = ?1
                   AND c.project_name = ?2
                   AND r.status = 'resolved'
                   AND r.source = 'user_confirmed'
                   AND r.id = (
                       SELECT MAX(latest.id)
                       FROM resolution_ledger latest
                       WHERE latest.chunk_id = r.chunk_id
                         AND latest.source = 'user_confirmed'
                   )
                 UNION
                 SELECT COALESCE(r.claim, ''), r.evidence, r.status, r.source, r.id
                 FROM chunk_provenance p INDEXED BY idx_chunk_provenance_source_conv
                 JOIN chunks c ON c.id = p.chunk_id
                 JOIN resolution_ledger r ON r.chunk_id = c.id
                 WHERE p.source_conv_id = ?1
                   AND c.project_name = ?2
                   AND r.status = 'resolved'
                   AND r.source = 'user_confirmed'
                   AND r.id = (
                       SELECT MAX(latest.id)
                       FROM resolution_ledger latest
                       WHERE latest.chunk_id = r.chunk_id
                         AND latest.source = 'user_confirmed'
                   )
             )
             ORDER BY rid DESC
             LIMIT ?3",
        )?;
        let settled = settled_statement
            .query_map(
                params![conversation_id, project, LEDGER_FEED_LIMIT],
                settled_fact_from_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut open_statement = conn.prepare(
            "SELECT COALESCE(r.claim, ''), r.evidence, r.status, r.source
             FROM resolution_ledger r INDEXED BY idx_resolution_open_recent
             JOIN chunks c ON c.id = r.chunk_id
             WHERE r.status IN ('still_open', 'regressed')
               AND r.source = 'user_confirmed'
               AND c.project_name = ?1
               AND NOT EXISTS (
                   SELECT 1
                   FROM resolution_ledger latest
                   WHERE latest.chunk_id = r.chunk_id
                     AND latest.source = 'user_confirmed'
                     AND latest.id > r.id
               )
             ORDER BY r.id DESC
             LIMIT ?2",
        )?;
        let still_open = open_statement
            .query_map(params![project, LEDGER_FEED_LIMIT], settled_fact_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        Ok((settled, still_open))
    }

    /// Negative dream verdicts recorded strictly after `since_ts`, scoped by
    /// the project carried directly on their witness ledger rows.
    /// `CSR_DREAM_CONSUMPTION` gates this feed (see `dream_consumption_mode`):
    /// only `full` emits the "Learnt-then-retired while away:" recap clause;
    /// `off` and the default `annotate` return an empty feed, so the composer
    /// drops the clause. A negative verdict injected at session start has a
    /// larger blast radius than a search note, hence the stricter gate.
    pub fn recap_retired_since(&self, project: &str, since_ts: &str) -> Result<Vec<RetiredLine>> {
        self.recap_retired_since_with(project, since_ts, dream_consumption_mode())
    }

    /// Core of [`recap_retired_since`] with the dream-consumption opt-in
    /// passed in as a parameter — mirrors `active_forgetting_enabled_from`'s
    /// pattern in `mcp::tools` (tests drive this directly instead of
    /// mutating the process env). `consumption_enabled = false` returns an
    /// empty vector WITHOUT ever touching `witness_verdicts` (the early
    /// return below is before the connection lock and the query) — the
    /// recap composer already drops the "Learnt-then-retired while away:"
    /// clause when its feed is empty, so no composer/grammar change is
    /// needed anywhere.
    pub fn recap_retired_since_with(
        &self,
        project: &str,
        since_ts: &str,
        consumption_mode: ConsumptionMode,
    ) -> Result<Vec<RetiredLine>> {
        if consumption_mode != ConsumptionMode::Full {
            return Ok(Vec::new());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        let mut statement = conn.prepare(&format!(
            "SELECT COALESCE(NULLIF(wl.symbol, ''), wl.file),
                    COALESCE(v.receipt_oid, ''),
                    SUBSTR(COALESCE(v.receipt_committed_at, datetime(v.created_at)), 1, 10)
             FROM witness_verdicts v INDEXED BY idx_witness_verdicts_recap_created
             JOIN witness_ledger wl ON wl.id = v.witness_id
             WHERE julianday(v.created_at) > julianday(?1)
               AND wl.project = ?2
               AND v.verdict IN ('superseded_by', 'anchor_obsolete')
               AND v.id > {LIVE_EVENT_FLOOR_SQL}
             ORDER BY julianday(v.created_at) DESC, v.id DESC
             LIMIT ?3"
        ))?;
        let rows = statement
            .query_map(params![since_ts, project, RETIRED_FEED_LIMIT], |row| {
                let receipt: String = row.get(1)?;
                Ok(RetiredLine {
                    label: row.get(0)?,
                    receipt_oid: shorten_receipt(&receipt),
                    date: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The top **undelivered** dream for `project`, ready for the recap's
    /// `Dreamt:` clause (Journal v4 P5, delivery channel (b)).
    ///
    /// Gating, in order:
    ///
    /// 1. `CSR_DREAM_CONSUMPTION=off` suppresses it entirely, like every
    ///    other verdict-derived surface.
    /// 2. A cheap existence probe short-circuits a project with no
    ///    receipt-bearing verdict at all, so the common case costs one
    ///    indexed count.
    /// 3. Only conclusions carrying a receipt are candidates
    ///    (`dream_delivery::receipted_conclusions` cannot return others).
    /// 4. The first candidate not already delivered on the recap channel is
    ///    returned. Nothing is returned when every candidate has been shown
    ///    before — the clause then drops rather than repeating itself.
    ///
    /// This does **not** record the delivery: the composer may still drop
    /// the clause for its character budget, and a delivery must only be
    /// recorded for a clause that actually reached the user. The caller
    /// records it after checking the composed text (see
    /// `hooks::recap::DREAM_CLAUSE_PREFIX`).
    ///
    /// Deliberately NOT the `dream_clusters` ranking: that feed parses every
    /// v2 episode in the corpus, which is far more than a SessionStart hook
    /// can spend. This is the same tier-2 ordering (adverse before
    /// restorative, newest first) applied to single receipt-bearing rows.
    pub fn recap_top_dream(&self, project: &str) -> Result<Option<DreamClause>> {
        self.recap_top_dream_with(project, dream_consumption_mode())
    }

    /// Core of [`Storage::recap_top_dream`] with the consumption mode passed
    /// in — same testing idiom as [`Storage::recap_retired_since_with`].
    pub fn recap_top_dream_with(
        &self,
        project: &str,
        consumption_mode: ConsumptionMode,
    ) -> Result<Option<DreamClause>> {
        if consumption_mode == ConsumptionMode::Off {
            return Ok(None);
        }
        Ok(self
            .top_undelivered_dream(project, DeliveryChannel::Recap)?
            .map(|headline| DreamClause {
                label: headline.qualified_label(),
                verdict: headline.verdict_phrase().to_string(),
                receipt: shorten_receipt(&headline.receipt_oid),
                date: headline.witnessed_date.clone(),
                file: headline.file.clone(),
                symbol: headline.symbol.clone(),
            }))
    }

    /// The newest receipt-bearing conclusion for `project` that has not been
    /// delivered on `channel`. Shared by the recap clause and the
    /// prompt-time match.
    pub fn top_undelivered_dream(
        &self,
        project: &str,
        channel: DeliveryChannel,
    ) -> Result<Option<DreamHeadline>> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        if !dream_delivery::has_receipted_conclusion(&conn, project)? {
            return Ok(None);
        }
        Ok(dream_delivery::receipted_conclusions(&conn, project)?
            .into_iter()
            .find(|headline| !dream_delivery::already_delivered(&conn, &headline.id, channel)))
    }

    /// Count project proposals that have not received any promoted ledger
    /// verdict. Project scope is resolved through the proposal's chunk id.
    pub fn recap_open_proposals(&self, project: &str) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*)
             FROM resolution_proposals p
             CROSS JOIN chunks c ON c.id = p.chunk_id
             WHERE c.project_name = ?1
               AND NOT EXISTS (
                   SELECT 1
                   FROM resolution_ledger r
                   WHERE r.chunk_id = p.chunk_id
                     AND r.source = 'user_confirmed'
                     AND julianday(r.created_at) > julianday(p.created_at)
               )",
            [project],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// The newest compact summary Claude Code wrote for `session_id`, as
    /// PostCompact stored it (`hooks::post_compact`). `None` when none was
    /// stored. One indexed lookup by conversation.
    pub fn newest_native_summary(&self, session_id: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        let mut stmt = conn.prepare_cached(
            "SELECT content FROM chunks INDEXED BY idx_chunks_conversation
             WHERE conversation_id = ?1 AND source = 'native_compact'
             ORDER BY timestamp DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([session_id])?;
        Ok(match rows.next()? {
            Some(row) => Some(row.get(0)?),
            None => None,
        })
    }

    /// [`Self::newest_native_summary`] only while nothing has happened since it: no
    /// conversation chunk of the session is newer than the summary. Work after the compact
    /// may have closed what the summary left pending, so its list would be stale.
    pub fn newest_native_summary_unanswered(&self, session_id: &str) -> Result<Option<String>> {
        Ok(self.native_summary_state(session_id)?.flatten())
    }

    /// Outer None means no persisted summary. Some(None) means it exists but
    /// later work superseded it, so the caller must not retry via a raw tail.
    pub(crate) fn native_summary_state(&self, session_id: &str) -> Result<Option<Option<String>>> {
        let conn = self
            .conn
            .lock()
            .map_err(|error| anyhow::anyhow!("lock: {error}"))?;
        let mut stmt = conn.prepare_cached(
            "SELECT CASE WHEN EXISTS (SELECT 1 FROM chunks c INDEXED BY idx_chunks_conversation
                   WHERE c.conversation_id = ?1 AND c.source IN ('conversation', 'codex_rollout')
                     AND julianday(c.timestamp) >= julianday(s.timestamp)
                     AND (julianday(c.timestamp) > julianday(s.timestamp) OR c.seq > s.seq))
                   THEN NULL ELSE s.content END
             FROM chunks s INDEXED BY idx_chunks_conversation
             WHERE s.conversation_id = ?1 AND s.source = 'native_compact'
             ORDER BY julianday(s.timestamp) DESC, s.seq DESC LIMIT 1",
        )?;
        // A chunk newer than the newest summary is newer than every older one too, so the
        // newest summary is either this one or not shown at all.
        let mut rows = stmt.query([session_id])?;
        Ok(match rows.next()? {
            Some(row) => Some(row.get::<_, Option<String>>(0)?),
            None => None,
        })
    }
}

fn settled_fact_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SettledFact> {
    let evidence: String = row.get(1)?;
    Ok(SettledFact {
        claim: row.get(0)?,
        receipt: shorten_receipt(&evidence),
        status: row.get(2)?,
        source: row.get(3)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Storage;
    use crate::transcript::intent_events::{IntentEvent, IntentEventKind};
    use std::path::PathBuf;

    fn intent_event(
        session: &str,
        project: &str,
        turn: u32,
        kind: IntentEventKind,
        quote: &str,
        ts: &str,
    ) -> IntentEvent {
        IntentEvent {
            session_id: session.into(),
            project: project.into(),
            turn,
            kind,
            quote: quote.into(),
            transcript_path: PathBuf::from(format!("/tmp/{session}.jsonl")),
            byte_start: 1,
            byte_end: 2,
            prior_claim: String::new(),
            symbol: None,
            file: None,
            classifier_hash: "v1".into(),
            detector: None,
            classifier_score: None,
            marker: None,
            ts: ts.into(),
        }
    }

    #[test]
    fn correction_feed_is_project_scoped_recent_bounded_and_newest_first() {
        let storage = Storage::open_memory().unwrap();
        let events = vec![
            intent_event(
                "aaaaaaaa-old",
                "p",
                1,
                IntentEventKind::Correction,
                "old",
                "2026-08-20T00:00:00Z",
            ),
            intent_event(
                "bbbbbbbb-new",
                "p",
                2,
                IntentEventKind::Redirect,
                &"q".repeat(120),
                "2026-09-01T12:00:00Z",
            ),
            intent_event(
                "cccccccc-next",
                "p",
                3,
                IntentEventKind::Correction,
                "second",
                "2026-08-31T12:00:00Z",
            ),
            intent_event(
                "dddddddd-drop",
                "p",
                4,
                IntentEventKind::Abandoned,
                "abandoned",
                "2026-09-01T13:00:00Z",
            ),
            intent_event(
                "eeeeeeee-other",
                "other",
                5,
                IntentEventKind::Correction,
                "other",
                "2026-09-01T14:00:00Z",
            ),
        ];
        storage.insert_intent_events(&events).unwrap();

        let got = storage
            .recap_corrections("p", "2026-08-25T00:00:00Z", 2)
            .unwrap();

        assert_eq!(got.len(), 2);
        assert_eq!(got[0].session8, "bbbbbbbb");
        assert_eq!(got[0].turn, 2);
        assert_eq!(got[0].date, "2026-09-01");
        assert_eq!(got[0].quote.chars().count(), 90);
        assert_eq!(got[1].session8, "cccccccc");
    }

    fn seed_chunk(storage: &Storage, id: &str, conversation: &str, project: &str) {
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO chunks
                        (id, conversation_id, project_name, timestamp, content, message_count)
                     VALUES (?1, ?2, ?3, '2026-08-01T00:00:00Z', 'fixture', 1)",
                    rusqlite::params![id, conversation, project],
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn seed_resolution(
        storage: &Storage,
        chunk_id: &str,
        status: &str,
        evidence: &str,
        claim: &str,
    ) {
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO resolution_ledger
                        (chunk_id, status, evidence, claim, source, created_at)
                     VALUES (?1, ?2, ?3, ?4, 'user_confirmed',
                             '2026-08-02T00:00:00Z')",
                    rusqlite::params![chunk_id, status, evidence, claim],
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn seed_witness_verdict(
        storage: &Storage,
        project: &str,
        file: &str,
        symbol: Option<&str>,
        verdict: &str,
        receipt: &str,
        created_at: &str,
    ) {
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO witness_ledger
                        (project, file, symbol, stamp, tier, at_oid, source_kind)
                     VALUES (?1, ?2, ?3, ?4, 'committed', ?5, 'fixture')",
                    rusqlite::params![project, file, symbol, format!("b3:{receipt}"), receipt],
                )?;
                let witness_id = conn.last_insert_rowid();
                conn.execute(
                    "INSERT INTO witness_verdicts
                        (witness_id, verdict, receipt_oid, observed_head_oid, created_at)
                     VALUES (?1, ?2, ?3, 'head000', ?4)",
                    rusqlite::params![witness_id, verdict, receipt, created_at],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn receipt_shortening_prefers_first_oid_and_falls_back_to_preview() {
        assert_eq!(
            shorten_receipt("T2 backfill 2026-07-27: 73878dd -- chore(done)"),
            "73878dd"
        );
        assert_eq!(
            shorten_receipt("receipt deadbeefcafebabe complete"),
            "deadbee"
        );
        assert_eq!(
            shorten_receipt("no oid receipt needs a compact preview"),
            "no oid receipt needs a c"
        );
        assert_eq!(
            shorten_receipt("session 31cb2889-e122-474f-9451-38a79406a1f7"),
            "session 31cb2889-e122-47"
        );
        assert_eq!(
            shorten_receipt("numeric id 123456789 and b3 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
            "numeric id 123456789 and"
        );
        assert_eq!(
            shorten_receipt("commit: abcdef1234567890 finished"),
            "abcdef1"
        );
        assert_eq!(shorten_receipt("commit 1234567 completed"), "1234567");
        // Keyword fused to the hex run is NOT an OID context — separator required.
        assert_eq!(
            shorten_receipt("receipt1234567 pending review here"),
            "receipt1234567 pending r"
        );
        assert_eq!(
            shorten_receipt("commitdeadbeef was not a real commit"),
            "commitdeadbeef was not a"
        );
    }

    #[test]
    fn ledger_feeds_split_latest_verdicts_and_scope_by_project_and_conversation() {
        let storage = Storage::open_memory().unwrap();
        seed_chunk(&storage, "settled", "current", "alpha");
        seed_chunk(&storage, "open", "older", "alpha");
        seed_chunk(&storage, "other-project", "current", "beta");
        seed_chunk(&storage, "other-conversation", "different", "alpha");

        seed_resolution(&storage, "settled", "still_open", "old receipt", "old");
        seed_resolution(
            &storage,
            "settled",
            "resolved",
            "verified at abcdef123456",
            "settled claim",
        );
        seed_resolution(
            &storage,
            "open",
            "regressed",
            "receipt 123abcd9",
            "open claim",
        );
        seed_resolution(
            &storage,
            "other-project",
            "resolved",
            "receipt fedcba9",
            "wrong project",
        );
        seed_resolution(
            &storage,
            "other-conversation",
            "resolved",
            "receipt 7654321",
            "wrong conversation",
        );

        let (settled, still_open) = storage.recap_ledger_feeds("alpha", "current").unwrap();

        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].claim, "settled claim");
        assert_eq!(settled[0].receipt, "abcdef1");
        assert_eq!(settled[0].status, "resolved");
        assert_eq!(still_open.len(), 1);
        assert_eq!(still_open[0].claim, "open claim");
        assert_eq!(still_open[0].status, "regressed");
    }

    #[test]
    fn recap_suppresses_agent_rows_and_carries_user_confirmed_source() {
        let storage = Storage::open_memory().unwrap();
        seed_chunk(&storage, "agent-settled", "current", "alpha");
        seed_chunk(&storage, "agent-open", "older", "alpha");
        seed_chunk(&storage, "confirmed", "current", "alpha");
        storage
            .with_connection(|conn| {
                for (chunk_id, status, source) in [
                    ("agent-settled", "resolved", "agent"),
                    ("agent-open", "still_open", "agent"),
                    ("confirmed", "resolved", "user_confirmed"),
                ] {
                    conn.execute(
                        "INSERT INTO resolution_ledger
                            (chunk_id, status, evidence, claim, source, created_at)
                         VALUES (?1, ?2, 'receipt abcdef1', ?1, ?3,
                                 '2026-08-02T00:00:00Z')",
                        rusqlite::params![chunk_id, status, source],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        storage
            .insert_resolutions(
                &["confirmed".to_string()],
                "regressed",
                "later agent assertion",
                Some("confirmed"),
                "agent",
            )
            .unwrap();

        let (settled, still_open) = storage.recap_ledger_feeds("alpha", "current").unwrap();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].claim, "confirmed");
        assert_eq!(settled[0].source, "user_confirmed");
        assert!(still_open.is_empty());
    }

    #[test]
    fn settled_feed_credits_sidechain_chunks_via_provenance_parent() {
        let storage = Storage::open_memory().unwrap();
        // Sidechain chunk: own conversation_id, parented to "current" via provenance.
        seed_chunk(&storage, "side", "agent-child-conv", "alpha");
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO chunk_provenance (chunk_id, author, source_conv_id)
                     VALUES ('side', 'sidechain', 'current')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        seed_resolution(
            &storage,
            "side",
            "resolved",
            "receipt abc9876",
            "sidechain claim",
        );

        let (settled, _) = storage.recap_ledger_feeds("alpha", "current").unwrap();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].claim, "sidechain claim");
        assert_eq!(settled[0].receipt, "abc9876");
    }

    #[test]
    fn ledger_feeds_cap_each_bucket_at_five_newest_rows() {
        let storage = Storage::open_memory().unwrap();
        for n in 0..6 {
            let settled_id = format!("settled-{n}");
            seed_chunk(&storage, &settled_id, "current", "alpha");
            seed_resolution(
                &storage,
                &settled_id,
                "resolved",
                &format!("receipt aaaaaa{n}"),
                &format!("settled {n}"),
            );
            let open_id = format!("open-{n}");
            seed_chunk(&storage, &open_id, "older", "alpha");
            seed_resolution(
                &storage,
                &open_id,
                "still_open",
                &format!("receipt bbbbbb{n}"),
                &format!("open {n}"),
            );
        }

        let (settled, still_open) = storage.recap_ledger_feeds("alpha", "current").unwrap();

        assert_eq!(settled.len(), 5);
        assert_eq!(still_open.len(), 5);
        assert_eq!(settled[0].claim, "settled 5");
        assert_eq!(still_open[0].claim, "open 5");
    }

    #[test]
    fn retired_feed_scopes_since_boundary_and_caps_newest_three() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/boundary.rs",
            Some("boundary"),
            "anchor_obsolete",
            "0000000f",
            "2026-08-01T00:00:00Z",
        );
        seed_witness_verdict(
            &storage,
            "beta",
            "/repo/src/other.rs",
            Some("other"),
            "anchor_obsolete",
            "1111111f",
            "2026-08-06T00:00:00Z",
        );
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/reinstated.rs",
            Some("live_again"),
            "anchor_reinstated",
            "2222222f",
            "2026-08-06T00:00:00Z",
        );
        for n in 0..4 {
            seed_witness_verdict(
                &storage,
                "alpha",
                &format!("/repo/src/file-{n}.rs"),
                (n != 0).then_some("retired_symbol"),
                if n % 2 == 0 {
                    "anchor_obsolete"
                } else {
                    "superseded_by"
                },
                &format!("abcde{n}f999"),
                &format!("2026-08-0{}T00:00:00Z", n + 2),
            );
        }

        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Full)
            .unwrap();

        assert_eq!(retired.len(), 3);
        assert_eq!(retired[0].label, "retired_symbol");
        assert_eq!(retired[0].receipt_oid, "abcde3f");
        assert_eq!(retired[0].date, "2026-08-05");
        assert_eq!(retired[2].label, "retired_symbol");
        assert!(retired.iter().all(|line| line.label != "boundary"));
        assert!(retired.iter().all(|line| line.label != "other"));
        assert!(retired.iter().all(|line| line.label != "live_again"));
    }

    #[test]
    fn retired_feed_ignores_events_at_or_below_the_floor() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/old.rs",
            Some("old_fn"),
            "anchor_obsolete",
            "0ldoid1",
            "2026-08-05T00:00:00Z",
        );
        assert_eq!(
            storage
                .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Full)
                .unwrap()
                .len(),
            1
        );
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO meta(key, value)
                     VALUES ('witness_verdicts_v2_floor',
                             (SELECT CAST(MAX(id) AS TEXT) FROM witness_verdicts))
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Full)
            .unwrap()
            .is_empty());
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/new.rs",
            Some("new_fn"),
            "anchor_obsolete",
            "neWoid2",
            "2026-08-06T00:00:00Z",
        );
        let live = storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Full)
            .unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].label, "new_fn");
    }

    #[test]
    fn retired_feed_normalizes_sqlite_and_rfc3339_timestamps() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/mixed.rs",
            Some("mixed_timestamp"),
            "anchor_obsolete",
            "abcdef1234567890",
            "2026-08-02 00:00:01",
        );

        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-02T00:00:00Z", ConsumptionMode::Full)
            .unwrap();

        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].label, "mixed_timestamp");
    }

    #[test]
    fn retired_feed_preserves_rfc3339_fractional_second_ordering() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/fractional.rs",
            Some("fractionally_later"),
            "anchor_obsolete",
            "abcdef1234567890",
            "2026-08-02T00:00:00.900Z",
        );

        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-02T00:00:00.100Z", ConsumptionMode::Full)
            .unwrap();

        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].label, "fractionally_later");
    }

    #[test]
    fn retired_feed_orders_by_normalized_timestamp_before_id() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/newer.rs",
            Some("newer_by_time"),
            "anchor_obsolete",
            "abcdef1234567890",
            "2026-08-03 00:00:00",
        );
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/older.rs",
            Some("older_by_time"),
            "anchor_obsolete",
            "fedcba1234567890",
            "2026-08-02T00:00:00Z",
        );

        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Full)
            .unwrap();

        assert_eq!(retired[0].label, "newer_by_time");
    }

    #[test]
    fn dream_consumption_mode_parsing_matrix() {
        for (value, expected) in [
            (None, ConsumptionMode::AnnotateOnly),
            (Some("0"), ConsumptionMode::Off),
            (Some("false"), ConsumptionMode::Off),
            (Some("FALSE"), ConsumptionMode::Off),
            (Some("OFF"), ConsumptionMode::Off),
            (Some("1"), ConsumptionMode::Full),
            (Some("true"), ConsumptionMode::Full),
            (Some("full"), ConsumptionMode::Full),
            (Some("FULL"), ConsumptionMode::Full),
            (Some("annotate"), ConsumptionMode::AnnotateOnly),
            (Some("ANNOTATE"), ConsumptionMode::AnnotateOnly),
            (Some("garbage"), ConsumptionMode::AnnotateOnly),
        ] {
            assert_eq!(
                dream_consumption_mode_from(value),
                expected,
                "value {value:?}"
            );
        }
    }

    #[test]
    fn retired_feed_off_returns_empty_without_touching_witness_verdicts() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/file.rs",
            Some("retired_symbol"),
            "anchor_obsolete",
            "abcdef1",
            "2026-08-05T00:00:00Z",
        );

        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Off)
            .unwrap();

        assert!(
            retired.is_empty(),
            "CSR_DREAM_CONSUMPTION default OFF must suppress the feed even \
             with a populated witness_verdicts table"
        );
    }

    #[test]
    fn retired_feed_off_never_queries_witness_verdicts_table_at_all() {
        // Stronger than the sibling test above: proves the query itself never
        // fires, not just that its result happens to be empty. If
        // `recap_retired_since_with(..., false)` executed the real query
        // against a DB missing `witness_verdicts` entirely, it would return
        // `Err`, not `Ok(vec![])` — the early return in the function must
        // land before the connection lock / query, exactly as documented.
        let storage = Storage::open_memory().unwrap();
        storage
            .with_connection(|conn| {
                conn.execute_batch("DROP TABLE witness_verdicts")?;
                Ok(())
            })
            .unwrap();

        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Off)
            .unwrap();
        assert!(retired.is_empty());
    }

    #[test]
    fn retired_feed_off_empties_the_composer_clause_with_no_grammar_change() {
        use crate::hooks::recap::{compose_recap, RecapFeeds};
        use crate::hooks::stop::Episode;

        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/file.rs",
            Some("retired_symbol"),
            "anchor_obsolete",
            "abcdef1",
            "2026-08-05T00:00:00Z",
        );
        let retired_while_away = storage
            .recap_retired_since_with(
                "alpha",
                "2026-08-01T00:00:00Z",
                ConsumptionMode::AnnotateOnly,
            )
            .unwrap();
        assert!(retired_while_away.is_empty());

        let ep = Episode {
            schema: "session_episode/v2".into(),
            session_id: "session-1".into(),
            project: "alpha".into(),
            timestamp: "2026-08-07T10:00:00Z".into(),
            request: "Fix the recap composer".into(),
            investigated: vec![],
            completed: "Implemented deterministic recap output".into(),
            next_steps: None,
            blockers: None,
            outcome: "partial".into(),
            error_signatures: vec![],
            tools_used: vec![],
            files_modified: vec![],
            message_count: 4,
            duration_minutes: 12,
            todos: vec![],
            approved_plan: None,
            prev_episode_id: None,
            error_count: None,
            top_errors: vec![],
            steer_count: None,
            steers: vec![],
            instrumentation_version: None,
            correction_count: None,
            recap_evidence_version: None,
            anchor_request: None,
            completions: vec![],
            completions_untied: false,
            anchor_receipts: None,
            compact_anchor: None,
            late_errors: false,
            closing_success: false,
            closing_ended: false,
            final_failed: false,
            closing_receipt: false,
            outcome_version: None,
            latest_ask: None,
            watermark: None,
            recap_extras: Default::default(),
            anchors: vec![],
        };
        let feeds = RecapFeeds {
            settled: vec![],
            still_open: vec![],
            retired_while_away,
            corrections: vec![],
            open_proposals: 0,
            native_warn: None,
            top_dream: None,
        };

        let got = compose_recap(&ep, &feeds, "1h ago").unwrap();
        assert!(
            !got.contains("Learnt-then-retired while away:"),
            "clause must drop when its feed is empty (composer grammar \
             untouched): {got}"
        );
    }

    #[test]
    fn open_proposals_count_excludes_promoted_and_other_projects() {
        let storage = Storage::open_memory().unwrap();
        seed_chunk(&storage, "alpha-open", "a", "alpha");
        seed_chunk(&storage, "alpha-promoted", "a", "alpha");
        seed_chunk(&storage, "beta-open", "b", "beta");
        storage
            .with_connection(|conn| {
                for (chunk_id, session_id) in [
                    ("alpha-open", "s1"),
                    ("alpha-promoted", "s2"),
                    ("beta-open", "s3"),
                ] {
                    conn.execute(
                        "INSERT INTO resolution_proposals
                            (chunk_id, claim, evidence, session_id, created_at)
                         VALUES (?1, 'claim', 'evidence', ?2, '2026-08-01 00:00:00')",
                        rusqlite::params![chunk_id, session_id],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        seed_resolution(&storage, "alpha-promoted", "resolved", "promoted", "claim");

        assert_eq!(storage.recap_open_proposals("alpha").unwrap(), 1);
        assert_eq!(storage.recap_open_proposals("beta").unwrap(), 1);
    }

    #[test]
    fn open_proposal_ignores_prerequisite_ledger_row_but_not_later_promotion() {
        let storage = Storage::open_memory().unwrap();
        seed_chunk(&storage, "proposal", "a", "alpha");
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO resolution_ledger
                        (chunk_id, status, evidence, claim, created_at)
                     VALUES ('proposal', 'still_open', 'prerequisite', 'claim',
                             '2026-08-01 00:00:00')",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO resolution_proposals
                        (chunk_id, claim, evidence, session_id, created_at)
                     VALUES ('proposal', 'claim', 'candidate', 'session',
                             '2026-08-02 00:00:00')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        assert_eq!(storage.recap_open_proposals("alpha").unwrap(), 1);

        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO resolution_ledger
                        (chunk_id, status, evidence, claim, source, created_at)
                     VALUES ('proposal', 'resolved', 'agent assertion', 'claim', 'agent',
                             '2026-08-02T12:00:00Z')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            storage.recap_open_proposals("alpha").unwrap(),
            1,
            "an agent observation must not promote or hide a proposal"
        );

        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO resolution_ledger
                        (chunk_id, status, evidence, claim, source, created_at)
                     VALUES ('proposal', 'resolved', 'promoted', 'claim', 'user_confirmed',
                             '2026-08-03T00:00:00Z')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();

        assert_eq!(storage.recap_open_proposals("alpha").unwrap(), 0);
    }

    #[test]
    fn recap_query_indexes_match_capped_feed_order_and_join_direction() {
        let storage = Storage::open_memory().unwrap();
        storage
            .with_connection(|conn| {
                let retired_plan = conn
                    .prepare(&format!(
                        "EXPLAIN QUERY PLAN
                         SELECT v.witness_id
                         FROM witness_verdicts v INDEXED BY idx_witness_verdicts_recap_created
                         JOIN witness_ledger wl ON wl.id = v.witness_id
                         WHERE julianday(v.created_at) > julianday(?1)
                           AND wl.project = ?2
                           AND v.verdict IN ('superseded_by', 'anchor_obsolete')
                           AND v.id > {LIVE_EVENT_FLOOR_SQL}
                         ORDER BY julianday(v.created_at) DESC, v.id DESC
                         LIMIT 3"
                    ))?
                    .query_map(rusqlite::params!["2026-08-01T00:00:00Z", "alpha"], |row| {
                        row.get::<_, String>(3)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .join("\n");
                assert!(retired_plan.contains("idx_witness_verdicts_recap_created"));
                assert!(!retired_plan.contains("USE TEMP B-TREE FOR ORDER BY"));

                let open_plan = conn
                    .prepare(
                        "EXPLAIN QUERY PLAN
                         SELECT r.id
                         FROM resolution_ledger r INDEXED BY idx_resolution_open_recent
                         JOIN chunks c ON c.id = r.chunk_id
                         WHERE r.status IN ('still_open', 'regressed')
                           AND r.source = 'user_confirmed'
                           AND c.project_name = ?1
                           AND NOT EXISTS (
                               SELECT 1 FROM resolution_ledger latest
                               WHERE latest.chunk_id = r.chunk_id
                                 AND latest.source = 'user_confirmed'
                                 AND latest.id > r.id
                           )
                         ORDER BY r.id DESC
                         LIMIT 5",
                    )?
                    .query_map(["alpha"], |row| row.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .join("\n");
                assert!(open_plan.contains("idx_resolution_open_recent"));
                assert!(!open_plan.contains("idx_chunks_project"));

                let proposal_plan = conn
                    .prepare(
                        "EXPLAIN QUERY PLAN
                         SELECT COUNT(*)
                         FROM resolution_proposals p
                         CROSS JOIN chunks c ON c.id = p.chunk_id
                         WHERE c.project_name = ?1
                           AND NOT EXISTS (
                               SELECT 1 FROM resolution_ledger r
                               WHERE r.chunk_id = p.chunk_id
                                 AND r.source = 'user_confirmed'
                                 AND julianday(r.created_at) > julianday(p.created_at)
                           )",
                    )?
                    .query_map(["alpha"], |row| row.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .join("\n");
                let proposal_first = proposal_plan.lines().next().unwrap_or_default();
                assert!(proposal_first.contains("SCAN p"));
                assert!(!proposal_plan.contains("idx_chunks_project"));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn retired_feed_shows_the_commit_date_when_recorded_and_created_at_otherwise() {
        let storage = Storage::open_memory().unwrap();
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/a.rs",
            Some("with_commit_time"),
            "superseded_by",
            "aaaaaaa1",
            "2026-10-08T01:00:00Z",
        );
        seed_witness_verdict(
            &storage,
            "alpha",
            "/repo/src/b.rs",
            Some("without_commit_time"),
            "superseded_by",
            "bbbbbbb2",
            "2026-10-07T01:00:00Z",
        );
        storage
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE witness_verdicts SET receipt_committed_at = '2026-09-12T22:57:11-07:00'
                     WHERE receipt_oid = 'aaaaaaa1'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let retired = storage
            .recap_retired_since_with("alpha", "2026-08-01T00:00:00Z", ConsumptionMode::Full)
            .unwrap();
        // Still ordered by when the dreamer learned it...
        assert_eq!(retired[0].label, "with_commit_time");
        assert_eq!(retired[1].label, "without_commit_time");
        // ...but dated by when the change happened, where that is known.
        assert_eq!(retired[0].date, "2026-09-12");
        assert_eq!(retired[1].date, "2026-10-07");
    }

    #[test]
    fn a_compact_summary_with_work_after_it_is_not_offered_as_open() {
        let storage = Storage::open_memory().unwrap();
        let add = |id: &str, ts: &str, source: &str| {
            let chunk = crate::import::ConversationChunk {
                id: id.into(),
                conversation_id: "s1".into(),
                project_name: "p".into(),
                timestamp: ts.into(),
                content: format!("{id} text"),
                message_count: 1,
                summary: None,
                author: crate::provenance::Speaker::User,
                seq: 0,
                is_sidechain: false,
            };
            storage
                .with_connection(|conn| {
                    crate::storage::queries::insert_chunk_with_source(conn, &chunk, &[0.1], source)
                })
                .unwrap();
        };
        add("before", "2026-11-12T00:00:00Z", "conversation");
        add("summary", "2026-11-12T01:00:00Z", "native_compact");
        assert_eq!(
            storage
                .newest_native_summary_unanswered("s1")
                .unwrap()
                .as_deref(),
            Some("summary text")
        );
        add("after", "2026-11-12T02:00:00Z", "conversation");
        assert_eq!(
            storage.newest_native_summary_unanswered("s1").unwrap(),
            None
        );
        assert_eq!(storage.native_summary_state("s1").unwrap(), Some(None));
        assert_eq!(storage.native_summary_state("other").unwrap(), None);
    }
}

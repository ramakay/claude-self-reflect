use std::path::PathBuf;

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::transcript::intent_events::{IntentDetector, IntentEvent, IntentEventKind};

#[path = "intent_clean.rs"]
mod clean;

pub const MIGRATION_ID: &str = "intent_events_v3";

fn parse_kind(value: &str) -> rusqlite::Result<IntentEventKind> {
    match value {
        "correction" => Ok(IntentEventKind::Correction),
        "redirect" => Ok(IntentEventKind::Redirect),
        "abandoned" => Ok(IntentEventKind::Abandoned),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown intent event kind: {other}").into(),
        )),
    }
}

fn parse_detector(value: Option<String>) -> rusqlite::Result<Option<IntentDetector>> {
    match value.as_deref() {
        None => Ok(None),
        Some("lexical") => Ok(Some(IntentDetector::Lexical)),
        Some("classifier") => Ok(Some(IntentDetector::Classifier)),
        Some("both") => Ok(Some(IntentDetector::Both)),
        Some(other) => Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown intent detector: {other}").into(),
        )),
    }
}

pub(crate) fn insert_with_inputs(
    conn: &Connection,
    events: &[IntentEvent],
    inputs: &[super::artifact_provenance::InputEnvelope],
) -> Result<usize> {
    // Versions before 10.1.7 stored this text as typed. A failure here must not lose new events.
    if let Err(error) = clean::stored_text_once(conn) {
        eprintln!("CSR: cleaning stored corrections failed, will retry: {error}");
    }
    let mut inserted = 0usize;
    {
        let mut statement = conn.prepare_cached(
            "INSERT OR IGNORE INTO intent_events
             (session_id, project, turn, kind, quote, transcript_path,
              byte_start, byte_end, prior_claim, symbol, file, classifier_hash,
              detector, classifier_score, marker, ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                     ?13, ?14, ?15, ?16)",
        )?;
        for (index, event) in events.iter().enumerate() {
            let canonical_path = event
                .transcript_path
                .canonicalize()
                .unwrap_or_else(|_| event.transcript_path.clone());
            let added = statement.execute(params![
                event.session_id,
                event.project,
                i64::from(event.turn),
                event.kind.as_str(),
                event.quote,
                canonical_path.to_string_lossy(),
                i64::try_from(event.byte_start)?,
                i64::try_from(event.byte_end)?,
                event.prior_claim,
                event.symbol,
                event.file,
                event.classifier_hash,
                event.detector.map(IntentDetector::as_str),
                event.classifier_score,
                event.marker,
                event.ts,
            ])?;
            inserted += added;
            if let Some(input) = inputs.get(index).filter(|_| added > 0) {
                super::artifact_backfill::record_intent(conn, event, input)?;
            }
        }
    }
    Ok(inserted)
}

pub(crate) fn list(
    conn: &Connection,
    project: Option<&str>,
    since: Option<&str>,
) -> Result<Vec<IntentEvent>> {
    let mut statement = conn.prepare(
        "SELECT session_id, project, turn, kind, quote, transcript_path,
                byte_start, byte_end, prior_claim, symbol, file, classifier_hash,
                detector, classifier_score, marker, ts
         FROM intent_events
         WHERE (?1 IS NULL OR project = ?1)
           AND (?2 IS NULL OR julianday(ts) >= julianday(?2))
         ORDER BY julianday(ts) ASC, id ASC",
    )?;
    let rows = statement.query_map(params![project, since], |row| {
        let turn: i64 = row.get(2)?;
        let byte_start: i64 = row.get(6)?;
        let byte_end: i64 = row.get(7)?;
        Ok(IntentEvent {
            session_id: row.get(0)?,
            project: row.get(1)?,
            turn: u32::try_from(turn).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Integer,
                    Box::new(error),
                )
            })?,
            kind: parse_kind(&row.get::<_, String>(3)?)?,
            quote: row.get(4)?,
            transcript_path: PathBuf::from(row.get::<_, String>(5)?),
            byte_start: usize::try_from(byte_start).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Integer,
                    Box::new(error),
                )
            })?,
            byte_end: usize::try_from(byte_end).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Integer,
                    Box::new(error),
                )
            })?,
            prior_claim: row.get(8)?,
            symbol: row.get(9)?,
            file: row.get(10)?,
            classifier_hash: row.get(11)?,
            detector: parse_detector(row.get(12)?)?,
            classifier_score: row.get(13)?,
            marker: row.get(14)?,
            ts: row.get(15)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub(crate) fn count(
    conn: &Connection,
    project: Option<&str>,
    since: Option<&str>,
) -> Result<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM intent_events
         WHERE (?1 IS NULL OR project = ?1)
           AND (?2 IS NULL OR julianday(ts) >= julianday(?2))",
        params![project, since],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(count)?)
}

pub(crate) fn count_session_kind(
    conn: &Connection,
    session_id: &str,
    kind: IntentEventKind,
) -> Result<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM intent_events WHERE session_id = ?1 AND kind = ?2",
        params![session_id, kind.as_str()],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(count)?)
}

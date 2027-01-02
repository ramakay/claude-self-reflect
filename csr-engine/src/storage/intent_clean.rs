//! One pass over what 10.1.6 and earlier stored as typed: the correction quotes, the claims before
//! them, and the last messages the Stop hook carries between runs. Runs once, inside the first
//! insert after an upgrade, so it needs no daemon.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::storage::migrations::INTENT_EVENTS_NO_UPDATE_SCOPED;
use crate::storage::queries;
use crate::transcript::intent_events::{encoded_text, storable, IntentHighWater};

const DONE: &str = "intent_text_cleaned_v1";
/// How far back from a quote its message is searched for an open `<private>`.
const LOOK_BACK: u64 = 1 << 20;

struct Row {
    id: i64,
    quote: String,
    prior_claim: String,
    path: String,
    byte_start: i64,
    symbol: Option<String>,
    file: Option<String>,
}

/// Clean the stored text once. The caller holds the transaction: a failure in the savepoint leaves
/// the rows, the append-only trigger and the marker as they were.
pub(super) fn stored_text_once(conn: &Connection) -> Result<()> {
    if crate::redact::scrub_disabled() || queries::get_meta(conn, DONE)?.is_some() {
        return Ok(());
    }
    conn.execute_batch("SAVEPOINT clean_intent_text")?;
    match clean(conn) {
        Ok(()) => conn.execute_batch("RELEASE clean_intent_text")?,
        Err(error) => {
            conn.execute_batch("ROLLBACK TO clean_intent_text; RELEASE clean_intent_text")?;
            return Err(error);
        }
    }
    Ok(())
}

fn clean(conn: &Connection) -> Result<()> {
    let changed: Vec<Row> = rows(conn)?.into_iter().filter_map(cleaned).collect();
    if !changed.is_empty() {
        conn.execute_batch("DROP TRIGGER IF EXISTS intent_events_no_update")?;
        for row in &changed {
            conn.execute(
                "UPDATE intent_events SET quote=?2, prior_claim=?3, symbol=?4, file=?5 WHERE id=?1",
                params![row.id, row.quote, row.prior_claim, row.symbol, row.file],
            )?;
        }
        conn.execute_batch(INTENT_EVENTS_NO_UPDATE_SCOPED)?;
    }
    let carried: Vec<(String, String)> = conn
        .prepare("SELECT key, value FROM meta WHERE key LIKE 'intent_high_water:%'")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (key, value) in carried {
        // A value that no longer parses is unusable to the hook, which then starts from zero.
        let next = serde_json::from_str::<IntentHighWater>(&value)
            .ok()
            .map(|mut state| {
                state.prior_user = storable(&state.prior_user);
                state.prior_assistant = storable(&state.prior_assistant);
                state
            })
            .unwrap_or_default();
        let next = serde_json::to_string(&next)?;
        if next != value {
            queries::set_meta(conn, &key, &next)?;
        }
    }
    queries::set_meta(conn, DONE, "1")
}

fn rows(conn: &Connection) -> Result<Vec<Row>> {
    let mut statement = conn.prepare(
        "SELECT id, quote, prior_claim, transcript_path, byte_start, symbol, file FROM intent_events",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(Row {
            id: row.get(0)?,
            quote: row.get(1)?,
            prior_claim: row.get(2)?,
            path: row.get(3)?,
            byte_start: row.get(4)?,
            symbol: row.get(5)?,
            file: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The row with its text cleaned, or `None` when nothing in it changes.
fn cleaned(mut row: Row) -> Option<Row> {
    let said = serde_json::from_str::<String>(&format!("\"{}\"", row.quote))
        .unwrap_or_else(|_| row.quote.clone());
    let kept = if starts_inside_private(Path::new(&row.path), row.byte_start) {
        "[private]".to_string()
    } else {
        storable(&said)
    };
    let claim = storable(&row.prior_claim);
    if kept == said && claim == row.prior_claim {
        return None;
    }
    if kept != said {
        row.quote = encoded_text(&kept)?;
        // Both were read out of the quote, so one that is no longer in it goes too.
        row.symbol = row.symbol.filter(|name| kept.contains(name.as_str()));
        row.file = row.file.filter(|name| kept.contains(name.as_str()));
    }
    row.prior_claim = claim;
    Some(row)
}

/// Whether the byte sits in a `<private>` span of its own transcript line. A transcript that is
/// gone cannot say, so that quote keeps only the pattern scrub.
fn starts_inside_private(path: &Path, byte_start: i64) -> bool {
    let Ok(at) = u64::try_from(byte_start) else {
        return false;
    };
    let from = at.saturating_sub(LOOK_BACK);
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(at - from).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let Ok(bytes) = read() else {
        return false;
    };
    let line = bytes.rsplit(|byte| *byte == b'\n').next().unwrap_or(&[]);
    let line = String::from_utf8_lossy(line).to_ascii_lowercase();
    match (line.rfind("<private>"), line.rfind("</private>")) {
        (Some(open), Some(close)) => open > close,
        (Some(_), None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Storage;

    /// Built at run time, so no credential-shaped text sits in the source.
    fn key() -> String {
        format!("ghp_{}", "A1b2C3d4".repeat(5))
    }

    fn raw_row(conn: &Connection, turn: i64, quote: &str, claim: &str, path: &str, at: usize) {
        conn.execute(
            "INSERT INTO intent_events (session_id, project, turn, kind, quote, transcript_path,
             byte_start, byte_end, prior_claim, symbol, classifier_hash, ts)
             VALUES ('s','p',?1,'correction',?2,?3,?4,?5,?6,'new_parser','h','2026-12-01T00:00:00Z')",
            params![turn, quote, path, at as i64, (at + quote.len()) as i64, claim],
        )
        .unwrap();
    }

    #[test]
    fn an_upgrade_cleans_old_quotes_claims_and_carried_messages_once() {
        let storage = Storage::open_memory().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("s.jsonl");
        let line = r#"{"type":"user","message":{"content":"<Private>Northstar. No, bill Northstar</private> ok"}}"#;
        std::fs::write(&path, format!("{{}}\n{line}\n")).unwrap();
        let inside = 3 + line.find("No, bill").unwrap();
        let key = key();
        let carried = serde_json::json!({"byte_offset": 9, "last_turn": 4,
            "prior_user": format!("use {key}"),
            "prior_assistant": "ok <private>Northstar</private>"})
        .to_string();
        storage
            .with_connection(|conn| {
                raw_row(conn, 1, &format!("No, use {key}"), "", "/gone", 0);
                raw_row(
                    conn,
                    2,
                    "No, bill Northstar",
                    "",
                    &path.to_string_lossy(),
                    inside,
                );
                raw_row(
                    conn,
                    3,
                    "No, use `new_parser`",
                    &format!("I set {key}"),
                    "/gone",
                    0,
                );
                raw_row(
                    conn,
                    4,
                    "No, use `new_parser`",
                    "I used the old one.",
                    "/gone",
                    0,
                );
                queries::set_meta(conn, "intent_high_water:s", &carried)?;
                Ok(())
            })
            .unwrap();

        storage.insert_intent_events(&[]).unwrap();

        let rows = storage.list_intent_events(None, None).unwrap();
        let all = format!("{rows:?}");
        assert!(!all.contains(&key) && !all.contains("Northstar"), "{all}");
        assert!(
            rows[0].quote.starts_with("No, use [secret redacted"),
            "{all}"
        );
        assert_eq!(rows[1].quote, "[private]");
        assert_eq!(rows[1].symbol, None);
        assert_eq!(rows[2].quote, "No, use `new_parser`");
        assert_eq!(rows[3].quote, "No, use `new_parser`");
        assert_eq!(rows[3].symbol.as_deref(), Some("new_parser"));
        assert_eq!(rows[3].prior_claim, "I used the old one.");
        let state = storage.get_meta("intent_high_water:s").unwrap().unwrap();
        assert!(
            !state.contains(&key) && !state.contains("Northstar"),
            "{state}"
        );
        let state: IntentHighWater = serde_json::from_str(&state).unwrap();
        assert_eq!((state.byte_offset, state.last_turn), (9, 4));

        // The rows are append-only again, and the pass does not run twice.
        storage
            .with_connection(|conn| {
                let update = conn.execute("UPDATE intent_events SET quote='x'", []);
                assert!(update.unwrap_err().to_string().contains("append-only"));
                raw_row(conn, 5, &format!("No, use {key}"), "", "/gone", 0);
                Ok(())
            })
            .unwrap();
        storage.insert_intent_events(&[]).unwrap();
        let rows = storage.list_intent_events(None, None).unwrap();
        assert!(rows[4].quote.contains(&key), "the marker did not hold");
    }

    #[test]
    fn with_the_scrub_off_nothing_is_rewritten_and_the_pass_waits() {
        let storage = Storage::open_memory().unwrap();
        let key = key();
        storage
            .with_connection(|conn| {
                raw_row(conn, 1, &format!("No, use {key}"), "", "/gone", 0);
                Ok(())
            })
            .unwrap();
        {
            let _off = crate::redact::DisabledForTest::set(true);
            storage.insert_intent_events(&[]).unwrap();
            assert!(storage.list_intent_events(None, None).unwrap()[0]
                .quote
                .contains(&key));
        }
        storage.insert_intent_events(&[]).unwrap();
        assert!(!storage.list_intent_events(None, None).unwrap()[0]
            .quote
            .contains(&key));
    }
}

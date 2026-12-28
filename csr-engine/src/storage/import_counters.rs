//! Running totals the importer keeps in `meta`, fed by each file's growth.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

use super::{get_meta, set_meta};

/// Add `delta` to the running total under `key`. Nothing is written when the
/// file's count did not grow.
pub(super) fn add_to_total(tx: &Connection, key: &str, delta: i64) -> Result<()> {
    if delta <= 0 {
        return Ok(());
    }
    let current = get_meta(tx, key)?
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    set_meta(tx, key, &(current + delta).to_string())
}

/// A file's stored count of suppressed skill bodies, read before its
/// `import_state` row is replaced. `Some(0)` for a file never imported;
/// `None` for a row written before this count existed.
pub(super) fn previous_skill_bodies(tx: &Connection, file_path: &str) -> Result<Option<i64>> {
    let stored = tx
        .query_row(
            "SELECT skill_bodies_suppressed FROM import_state WHERE file_path = ?1",
            params![file_path],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?;
    Ok(stored.unwrap_or(Some(0)))
}

/// Persist a file's cumulative count and add only its growth to the total.
/// The parse counts the whole file on every pass, so the larger of the stored
/// and the current count is kept. A `None` previous is a file first imported
/// before the count existed: its earlier bodies are still in stored chunks, so
/// this pass only sets the baseline.
pub(super) fn record_skill_bodies(
    tx: &Connection,
    file_path: &str,
    previous: Option<i64>,
    current: i64,
) -> Result<()> {
    let (persisted, delta) = previous.map_or((current, 0), |previous| {
        let persisted = previous.max(current);
        (persisted, persisted - previous)
    });
    tx.execute(
        "UPDATE import_state SET skill_bodies_suppressed = ?2 WHERE file_path = ?1",
        params![file_path, persisted],
    )?;
    add_to_total(tx, crate::import::SKILL_BODIES_SUPPRESSED_KEY, delta)
}

#[cfg(test)]
mod tests {
    use crate::import::SKILL_BODIES_SUPPRESSED_KEY;
    use crate::storage::Storage;

    fn skill_body(name: &str) -> serde_json::Value {
        serde_json::json!({
            "type": "user",
            "isMeta": true,
            "message": {"content": [{"type": "text", "text": format!(
                "Base directory for this skill: /Users/x/.claude/skills/{name}\n\n# {name}\n\nBody text."
            )}]}
        })
    }

    fn total(storage: &Storage) -> i64 {
        storage
            .get_meta_counter(SKILL_BODIES_SUPPRESSED_KEY)
            .unwrap()
            .unwrap_or(0)
    }

    /// The parse counts the whole file on every pass; the total grows only by
    /// what is new in the file.
    #[test]
    fn a_reparse_of_the_same_file_does_not_count_its_skill_bodies_twice() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("test.db")).unwrap();
        let path = dir.path().join("session.jsonl");
        let mut rows = vec![
            serde_json::json!({"type": "user", "message": {"content": "load the skill"}}),
            skill_body("unwall"),
        ];
        let import = |rows: &[serde_json::Value]| {
            let lines = rows
                .iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>();
            std::fs::write(&path, lines.join("\n")).unwrap();
            let parsed = crate::import::parse_jsonl_file_with_stats(&path, "test").unwrap();
            storage
                .mark_file_imported_with_suppression(&path, parsed.chunks.len(), parsed.suppression)
                .unwrap();
        };

        import(&rows);
        assert_eq!(total(&storage), 1);
        import(&rows);
        assert_eq!(total(&storage), 1, "the same file again");

        rows.push(serde_json::json!({"type": "user", "message": {"content": "now the next one"}}));
        import(&rows);
        assert_eq!(total(&storage), 1, "ordinary rows appended");

        rows.push(skill_body("pigment"));
        import(&rows);
        assert_eq!(total(&storage), 2, "one more skill loaded");
    }
}

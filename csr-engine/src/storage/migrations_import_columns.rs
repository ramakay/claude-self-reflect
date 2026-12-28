//! Per-file cumulative totals on `import_state`.

use anyhow::Result;
use rusqlite::Connection;

/// Columns an older database lacks, with their SQL type.
///
/// Per-file cumulative totals make the global counters idempotent across the
/// full-file reparses used by incremental transcript imports: a reparse of a
/// growing transcript sees the same CSR tool blocks, hook wrappers, secrets
/// and skill bodies again and must not count them twice. Legacy rows stay
/// NULL until their first reparse establishes a baseline; fresh databases use
/// the defaults in CREATE TABLE where it names the column.
///
/// `secrets_redacted` is JSON `{kind: n}`, NULL = none.
const COLUMNS: [(&str, &str); 4] = [
    ("csr_tool_blocks_suppressed", "INTEGER"),
    ("csr_hook_wrappers_scrubbed", "INTEGER"),
    ("secrets_redacted", "TEXT"),
    ("skill_bodies_suppressed", "INTEGER"),
];

/// Add each per-file total column that `import_state` does not have yet.
pub(super) fn ensure(conn: &Connection) -> Result<()> {
    for (column, sql_type) in COLUMNS {
        let has_column = conn
            .prepare(&format!("SELECT {column} FROM import_state LIMIT 0"))
            .is_ok();
        if !has_column {
            super::add_column(
                conn,
                "import_state",
                column,
                &format!("ALTER TABLE import_state ADD COLUMN {column} {sql_type};"),
            )?;
        }
    }
    Ok(())
}

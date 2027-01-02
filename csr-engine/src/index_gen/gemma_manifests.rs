use super::{gemma_store::QUERY_SHARDS, GenManifest};
use anyhow::Result;
use rusqlite::Connection;

pub(super) struct Selection {
    // None marks the explicit, canonical evaluation arm.
    pub revision: Option<i64>,
    pub manifests: Vec<GenManifest>,
}

pub(super) fn ready_revision(conn: &Connection) -> Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT revision FROM gemma_window_state WHERE singleton=1 AND ready",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

/// Called inside a read transaction, so the manifests and revision agree
/// even if the writer starts replacing slots while this query opens files.
pub(super) fn query(conn: &Connection, dims: usize) -> Result<Option<Selection>> {
    #[cfg(test)]
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='gemma_dev_uncapped')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(Some(Selection {
            revision: None,
            manifests: canonical(conn, dims)?,
        }));
    }
    let Some(revision) = ready_revision(conn)? else {
        return Ok(None);
    };
    let sql = if dims == 256 {
        "SELECT m256 FROM gemma_window_slots WHERE pending=0 ORDER BY slot LIMIT ?1"
    } else {
        "SELECT m768 FROM gemma_window_slots WHERE pending=0 ORDER BY slot LIMIT ?1"
    };
    let manifests = decode(conn, sql, [QUERY_SHARDS as i64])?;
    Ok(Some(Selection {
        revision: Some(revision),
        manifests,
    }))
}

fn decode(conn: &Connection, sql: &str, args: impl rusqlite::Params) -> Result<Vec<GenManifest>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(args, |r| r.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

#[cfg(test)]
pub(super) fn canonical(conn: &Connection, dims: usize) -> Result<Vec<GenManifest>> {
    let col = if dims == 256 { "m256" } else { "m768" };
    let sql = format!(
        "SELECT s.{col} FROM gemma_shards s
         WHERE EXISTS(SELECT 1 FROM gemma_chunks g WHERE g.shard=s.shard)
         ORDER BY s.shard DESC"
    );
    decode(conn, &sql, [])
}

#[cfg(test)]
pub(super) fn legacy_capped(conn: &Connection, dims: usize) -> Result<Vec<GenManifest>> {
    let col = if dims == 256 { "m256" } else { "m768" };
    // Each MAX is a seek on gemma_by_shard. Walk distinct live shard IDs
    // without scanning either the empty manifests or the vectors they list.
    let sql = format!(
        "WITH RECURSIVE live(shard, rank) AS (
          SELECT (SELECT max(shard) FROM gemma_chunks WHERE shard > 0), 1
          UNION ALL
          SELECT (SELECT max(c.shard) FROM gemma_chunks c WHERE c.shard > 0 AND c.shard < live.shard), rank + 1
          FROM live WHERE shard IS NOT NULL AND rank < ?1
        )
        SELECT s.{col} FROM live JOIN gemma_shards s ON s.shard=live.shard ORDER BY live.rank"
    );
    let mut manifests = decode(conn, &sql, [(QUERY_SHARDS + 1) as i64])?;
    manifests.truncate(QUERY_SHARDS);
    Ok(manifests)
}

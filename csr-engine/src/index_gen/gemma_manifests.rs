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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn r6_manifest_selection_skips_empty_manifests_in_bounded_steps() -> Result<()> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE chunks (id TEXT PRIMARY KEY, content TEXT, timestamp TEXT);",
        )?;
        super::super::gemma_store::init(&conn)?;
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (
                VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<8193
             ) INSERT INTO gemma_shards SELECT i,'unused','unused' FROM n;",
        )?;
        let manifest = serde_json::json!({
            "generation": 1, "basename": super::super::basename(1),
            "count": 1, "dims": 768, "scalar": "f16", "m": 16,
            "seq": 0, "usearch_blake3": "", "ids_blake3": ""
        });
        conn.execute(
            "INSERT INTO gemma_shards VALUES(1,?1,?1)",
            [manifest.to_string()],
        )?;
        conn.execute("INSERT INTO gemma_chunks(id,shard) VALUES('live',1)", [])?;

        let steps = Arc::new(AtomicUsize::new(0));
        let count = steps.clone();
        conn.progress_handler(
            1,
            Some(move || {
                count.fetch_add(1, Ordering::Relaxed);
                false
            }),
        )?;
        let legacy: String = conn.query_row(
            "SELECT m768 FROM gemma_shards s WHERE EXISTS
              (SELECT 1 FROM gemma_chunks c WHERE c.shard=s.shard)
              ORDER BY shard DESC LIMIT ?1",
            [(QUERY_SHARDS + 1) as i64],
            |r| r.get(0),
        )?;
        let before = steps.swap(0, Ordering::Relaxed);
        let selected = legacy_capped(&conn, 768)?;
        let after = steps.load(Ordering::Relaxed);
        assert_eq!(selected, [serde_json::from_str::<GenManifest>(&legacy)?]);
        println!("D6 SQLite VM instructions with 8192 empty manifests: {before} -> {after}");
        assert!(before > 20_000);
        assert!(after < 500);
        conn.execute(
            "INSERT INTO gemma_window_slots(pending,slot,generation,m256,m768) VALUES(0,0,1,?1,?1)",
            [manifest.to_string()],
        )?;
        steps.store(0, Ordering::Relaxed);
        let selected = query(&conn, 768)?.unwrap();
        assert_eq!(
            selected.manifests,
            [serde_json::from_str::<GenManifest>(&legacy)?]
        );
        let capped_steps = steps.load(Ordering::Relaxed);
        println!("Gemma replica manifest selection SQLite VM instructions: {capped_steps}");
        assert!(capped_steps < 500);
        Ok(())
    }
}

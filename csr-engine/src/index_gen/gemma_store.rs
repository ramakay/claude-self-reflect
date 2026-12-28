//! Restartable backfill, independent of the MiniLM vector watermark.
use super::{gemma_model::GRAPH, GenManifest};
use crate::embeddings::onnx_embed::{truncate_mrl, Kind, OnnxEmbedder};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

// At full size the query window covers 32 * 8,192 = 262,144 published rows.
pub(super) const QUERY_SHARDS: usize = 32;
pub(super) const SHARD_ROWS: usize = 8192;

pub(super) fn index_dir(db: &Path, dims: usize) -> PathBuf {
    let mut dir = db.as_os_str().to_owned();
    dir.push(".gemma-q8-v1");
    PathBuf::from(dir).join(dims.to_string())
}

pub(super) fn init(conn: &Connection) -> Result<()> {
    super::gemma_queue::configure(conn, true)?;
    super::gemma_window_schema::init(conn)
}

#[derive(Debug)]
struct Row {
    id: String,
    text: String,
    stamp: String,
}

fn pending(conn: &Connection) -> Result<(Vec<Row>, bool)> {
    // Imports and edits since the scan began take priority over historical rows.
    let decode = |r: &rusqlite::Row<'_>| {
        Ok(Row {
            id: r.get(0)?,
            text: r.get(1)?,
            stamp: r.get(2)?,
        })
    };
    // An off edit may supersede a queued timestamp. Merge by the latest marker.
    let mut changes = conn.prepare(
        "SELECT c.id,c.content,c.timestamp FROM (
           SELECT id,stamp FROM gemma_delta d
           WHERE NOT EXISTS(SELECT 1 FROM gemma_dirty m WHERE m.id=d.id)
           UNION ALL SELECT id,stamp FROM gemma_dirty
           ORDER BY stamp DESC,id DESC LIMIT 128
         ) d CROSS JOIN chunks c ON c.id=d.id ORDER BY d.stamp DESC,d.id DESC",
    )?;
    let mut delta = changes
        .query_map([], decode)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let cursor: Option<(Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT stamp,id FROM gemma_cursor WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let base = "SELECT c.id,c.content,c.timestamp FROM chunks c
        WHERE NOT EXISTS (SELECT 1 FROM gemma_chunks g WHERE g.id=c.id)
          AND NOT EXISTS (SELECT 1 FROM gemma_dirty m WHERE m.id=c.id)";
    let condition = match &cursor {
        Some((Some(_), Some(_))) => " AND (c.timestamp,c.id)<(?1,?2)",
        // A NULL cursor records an exhausted historical scan across restarts.
        Some(_) => return Ok((delta, false)),
        None => "",
    };
    let mut stmt = conn.prepare(&format!(
        "{base}{condition} ORDER BY c.timestamp DESC,c.id DESC LIMIT 128"
    ))?;
    let mut rows: Vec<Row> = match cursor {
        Some((ts, id)) => stmt
            .query_map(params![ts, id], decode)?
            .collect::<rusqlite::Result<_>>()?,
        None => stmt
            .query_map([], decode)?
            .collect::<rusqlite::Result<_>>()?,
    };
    let Some(first) = rows.first() else {
        conn.execute(
            "INSERT OR REPLACE INTO gemma_cursor VALUES(1,NULL,NULL)",
            [],
        )?;
        return Ok((delta, false));
    };
    // A newly imported old transcript cannot jump the recent-history scan.
    // Take one ordered prefix so the scan cursor never crosses unprocessed rows.
    if let Some(change) = delta.first() {
        if first.stamp <= change.stamp {
            delta.retain(|r| r.stamp >= first.stamp);
            return Ok((delta, false));
        }
        rows.retain(|r| r.stamp > change.stamp);
    }
    Ok((rows, true))
}

fn store(conn: &mut Connection, rows: &[Row], vectors: Vec<Vec<f32>>, advance: bool) -> Result<()> {
    ensure!(rows.len() == vectors.len(), "embedding row count changed");
    let tx = conn.transaction()?;
    for (row, v) in rows.iter().zip(vectors) {
        ensure!(
            v.len() == 768 && v.iter().all(|f| f.is_finite()),
            "invalid Gemma embedding"
        );
        let blob: Vec<_> = v.into_iter().flat_map(f32::to_le_bytes).collect();
        // A concurrent edit keeps its queue entry or marker for the next batch.
        tx.execute(
            "INSERT OR IGNORE INTO gemma_chunks(id,shard,vector,version)
            SELECT id,0,?4,random() FROM chunks WHERE id=?1 AND content=?2 AND timestamp=?3",
            params![row.id, row.text, row.stamp, blob],
        )?;
        tx.execute("DELETE FROM gemma_delta WHERE id=?1 AND EXISTS(SELECT 1 FROM chunks WHERE id=?1 AND content=?2 AND timestamp=?3)",params![row.id,row.text,row.stamp])?;
        tx.execute("DELETE FROM gemma_dirty WHERE id=?1 AND EXISTS(SELECT 1 FROM chunks WHERE id=?1 AND content=?2 AND timestamp=?3)",params![row.id,row.text,row.stamp])?;
    }
    if let Some(last) = rows.last().filter(|_| advance) {
        tx.execute(
            "INSERT OR REPLACE INTO gemma_cursor VALUES(1,?1,?2)",
            params![last.stamp, last.id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn retire_empty(conn: &mut Connection, db: &Path) -> Result<()> {
    let needed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM gemma_retired) OR
        EXISTS(SELECT 1 FROM gemma_shards s WHERE NOT EXISTS
          (SELECT 1 FROM gemma_chunks c WHERE c.shard=s.shard))",
        [],
        |r| r.get(0),
    )?;
    if !needed {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO gemma_retired SELECT shard FROM gemma_shards s
                WHERE NOT EXISTS (SELECT 1 FROM gemma_chunks c WHERE c.shard=s.shard)",
        [],
    )?;
    tx.execute(
        "DELETE FROM gemma_shards WHERE shard IN (SELECT shard FROM gemma_retired)",
        [],
    )?;
    tx.commit()?;
    // A crash after this commit leaves the deletion queued. Generation numbers
    // are never reused. Existing readers can finish with their open mappings.
    let mut stmt = conn.prepare("SELECT shard FROM gemma_retired")?;
    let retired = stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for shard in retired {
        let name = super::basename(shard.try_into()?);
        for dims in [256, 768] {
            let dir = index_dir(db, dims);
            for path in [
                super::usearch_path(&dir, &name),
                super::ids_path(&dir, &name),
                super::manifest_path(&dir, &name),
                super::stamp_path(&dir, &name),
            ] {
                match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        conn.execute("DELETE FROM gemma_retired WHERE shard=?1", [shard])?;
    }
    Ok(())
}

fn publish_canonical(conn: &mut Connection, db: &Path, idle: bool) -> Result<()> {
    let count: i64 =
        conn.query_row("SELECT count(*) FROM gemma_chunks WHERE shard=0", [], |r| {
            r.get(0)
        })?;
    if count == 0 {
        return retire_empty(conn, db);
    }
    let latest: i64 = conn.query_row(
        "SELECT last_shard FROM gemma_sequence WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    ensure!(latest >= 0, "invalid Gemma shard counter");
    let target = 128_i64 << latest.min(6);
    if (!idle && count < target) || (latest > 0 && count < 128) {
        return if idle { retire_empty(conn, db) } else { Ok(()) };
    }
    // Snapshot only a bounded shard. Writers may invalidate a row during the build.
    let mut stmt = conn.prepare(
        "SELECT g.id,g.vector,g.version FROM gemma_order o
         CROSS JOIN gemma_chunks g ON g.id=o.id
         WHERE o.shard=0 ORDER BY o.stamp DESC,o.id DESC LIMIT ?1",
    )?;
    let pending = stmt
        .query_map([SHARD_ROWS as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    if pending.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = pending.iter().map(|(id, _, _)| id.clone()).collect();
    let mut native = Vec::with_capacity(ids.len() * 768);
    let mut narrow = Vec::with_capacity(ids.len() * 256);
    for (_, bytes, _) in &pending {
        ensure!(bytes.len() == 768 * 4, "corrupt staged Gemma vector");
        let v: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        narrow.extend(truncate_mrl(&v, 256));
        native.extend(v);
    }
    let shard = latest
        .checked_add(1)
        .context("Gemma shard counter exhausted")?;
    let build = |dims, values: &[f32]| -> Result<GenManifest> {
        super::build(values, dims, &ids, &index_dir(db, dims), shard as u64, 0, 1)
    };
    let m256 = build(256, &narrow)?;
    let m768 = build(768, &native)?;
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE gemma_sequence SET last_shard=?1 WHERE singleton=1",
        [shard],
    )?;
    tx.execute(
        "INSERT INTO gemma_shards VALUES(?1,?2,?3)",
        params![
            shard,
            serde_json::to_string(&m256)?,
            serde_json::to_string(&m768)?
        ],
    )?;
    for (id, _, version) in pending {
        // An edit, deletion or replacement during the build must not
        // publish the snapshotted vector as the current one.
        tx.execute(
            "UPDATE gemma_chunks SET shard=?1,vector=NULL,version=0
             WHERE id=?2 AND shard=0 AND version=?3",
            params![shard, id, version],
        )?;
    }
    tx.commit()?;
    retire_empty(conn, db)
}

fn recover_missing(conn: &mut Connection, db: &Path) -> Result<()> {
    let mut stmt = conn.prepare("SELECT shard,m256,m768 FROM gemma_shards")?;
    let shards = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (shard, m256, m768) in shards {
        let generation = u64::try_from(shard)?;
        let name = super::basename(generation);
        for (dims, encoded) in [(256, m256), (768, m768)] {
            let dir = index_dir(db, dims);
            let valid = serde_json::from_str::<GenManifest>(&encoded).is_ok_and(|manifest| {
                manifest.generation == generation
                    && manifest.basename == name
                    && manifest.dims == dims
                    && (super::stamp_is_current(&dir, &manifest)
                        || super::Generation::open(&dir, &manifest).is_ok())
            });
            if valid {
                continue;
            }
            tracing::warn!(
                shard,
                dims,
                "Gemma shard failed validation; requeuing live rows"
            );
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO gemma_delta SELECT c.id,c.timestamp FROM gemma_chunks g
                JOIN chunks c ON c.id=g.id WHERE g.shard=?1",
                [shard],
            )?;
            tx.execute("DELETE FROM gemma_chunks WHERE shard=?1", [shard])?;
            tx.commit()?;
            break;
        }
    }
    retire_empty(conn, db)
}

#[cfg(test)]
pub(super) fn publish(conn: &mut Connection, db: &Path, idle: bool) -> Result<()> {
    publish_canonical(conn, db, idle)?;
    ensure!(
        !super::gemma_window::refresh(conn, db, || false)?,
        "test fixture mutated the Gemma window during publication"
    );
    Ok(())
}

const DEFAULT_DUTY_PCT: u32 = 50;
const REST_SLICE: std::time::Duration = std::time::Duration::from_millis(50);

/// Share of wall time the backfill may spend embedding, 5 to 100.
/// `CSR_GEMMA_DUTY_PCT` overrides it; junk or out-of-range gets the default
/// (5 to 100 is accepted as written, so `100` means no rest).
fn duty_percent(env: Option<&str>) -> u32 {
    env.and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|n| (5..=100).contains(n))
        .unwrap_or(DEFAULT_DUTY_PCT)
}

/// Rest that keeps `worked` at `duty` percent of the cycle.
fn rest_after(worked: std::time::Duration, duty: u32) -> std::time::Duration {
    if duty >= 100 {
        return std::time::Duration::ZERO;
    }
    worked.mul_f64((100 - duty) as f64 / duty as f64)
}

/// Sleep `total` in short slices; return early when `give_way` turns true.
/// Returns whether the full rest was taken.
fn rest(total: std::time::Duration, give_way: impl Fn() -> bool) -> bool {
    let end = std::time::Instant::now() + total;
    loop {
        if give_way() {
            return false;
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(REST_SLICE));
    }
}

pub(super) fn worker(db: &Path, stop: &std::sync::atomic::AtomicBool) -> Result<()> {
    use std::{sync::atomic::Ordering, thread, time::Duration};
    let _priority = crate::runtime::raise_thread_qos(crate::runtime::Qos::Background);
    let data_dir = db.parent().context("Gemma database parent")?;
    let _writer = super::regen::try_build_lock(&index_dir(db, 768))?;
    let mut conn = {
        let _operation = crate::maintenance::shared(data_dir)?;
        let conn = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        init(&conn)?;
        conn
    };
    let mut model = None;
    let mut last_check = None::<std::time::Instant>;
    let should_yield = || stop.load(Ordering::Acquire) || super::keepwarm::prompt_busy();
    while !stop.load(Ordering::Acquire) {
        if super::keepwarm::prompt_busy() {
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        let (rows, advance) = {
            let _operation = crate::maintenance::shared(data_dir)?;
            if last_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
                recover_missing(&mut conn, db)?;
                super::gemma_window::check(&mut conn, db)?;
                last_check = Some(std::time::Instant::now());
            }
            if super::gemma_window::refresh(&mut conn, db, should_yield)? {
                continue;
            }
            pending(&conn)?
        };
        if !rows.is_empty() {
            let model = match &mut model {
                Some(model) => model,
                None => model.insert(OnnxEmbedder::load(&super::gemma_model::dir(), GRAPH, 2)?),
            };
            // Yield between batches so interactive work waits at most one
            // low-thread-count inference, including during the initial backfill.
            // The batch size stays 16: a different split changes padding and
            // so the stored vectors. The duty rest below bounds CPU instead.
            let duty = duty_percent(std::env::var("CSR_GEMMA_DUTY_PCT").ok().as_deref());
            for batch in rows.chunks(16) {
                if stop.load(Ordering::Acquire) || super::keepwarm::prompt_busy() {
                    break;
                }
                let texts: Vec<_> = batch.iter().map(|r| r.text.as_str()).collect();
                let began = std::time::Instant::now();
                let vectors = model.embed(&texts, Kind::Doc)?;
                let worked = began.elapsed();
                {
                    let _operation = crate::maintenance::shared(data_dir)?;
                    store(&mut conn, batch, vectors, advance)?;
                }
                // Rest with no maintenance guard held. Stop and prompts end it.
                rest(rest_after(worked, duty), should_yield);
            }
        }
        if !stop.load(Ordering::Acquire) && !super::keepwarm::prompt_busy() {
            let _operation = crate::maintenance::shared(data_dir)?;
            publish_canonical(&mut conn, db, rows.is_empty())?;
            if super::gemma_window::refresh(&mut conn, db, should_yield)? {
                continue;
            }
        }
        if rows.is_empty() {
            thread::sleep(Duration::from_secs(2));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "gemma_queue_tests.rs"]
mod queue_tests;

#[cfg(test)]
#[path = "gemma_repair_tests.rs"]
mod repair_tests;

#[cfg(test)]
#[path = "gemma_window_tests.rs"]
mod window_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT,timestamp TEXT);
            INSERT INTO chunks VALUES('old','earlier','2025-01-01'),('new','latest','2026-12-01');",
        )
        .unwrap();
        init(&conn).unwrap();
        conn
    }

    #[test]
    fn duty_cycle_bounds_cpu_and_rest_yields_at_once() {
        use std::time::{Duration, Instant};
        assert_eq!(duty_percent(None), 50);
        assert_eq!(duty_percent(Some(" 25 ")), 25);
        assert_eq!(duty_percent(Some("100")), 100);
        for bad in ["0", "4", "101", "x", ""] {
            assert_eq!(duty_percent(Some(bad)), 50, "{bad}");
        }
        let one = Duration::from_millis(400);
        assert_eq!(rest_after(one, 50), one);
        assert_eq!(rest_after(one, 25), one * 3);
        assert_eq!(rest_after(one, 100), Duration::ZERO);
        // A stop or prompt ends a long rest within one slice, nothing dropped.
        let began = Instant::now();
        assert!(!rest(Duration::from_secs(30), || true));
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(rest(Duration::ZERO, || false));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let early = rest(Duration::from_secs(30), || {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 2
        });
        assert!(!early && began.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn r2_reembedding_an_edit_changes_its_staged_version() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut conn = setup(&temp.path().join("test.db"));
        let version = |conn: &Connection| {
            conn.query_row(
                "SELECT shard,version FROM gemma_chunks WHERE id='new'",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
        };
        let (rows, advance) = pending(&conn)?;
        store(&mut conn, &rows, vec![vec![1.0; 768]; rows.len()], advance)?;
        let first = version(&conn)?;
        conn.execute("UPDATE chunks SET content='edited' WHERE id='new'", [])?;
        let (rows, advance) = pending(&conn)?;
        store(&mut conn, &rows, vec![vec![0.0; 768]; rows.len()], advance)?;
        let second = version(&conn)?;
        assert_eq!((first.0, second.0), (0, 0));
        assert_ne!(first, second);
        Ok(())
    }

    #[test]
    fn r2_four_publications_search_one_live_shard() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = tmp.path().join("fixture.db");
        let mut conn = setup(&db);
        conn.execute("DELETE FROM chunks", [])?;
        for i in 0..128 {
            conn.execute(
                "INSERT INTO chunks VALUES(?1,'first','2026')",
                [format!("id{i}")],
            )?;
        }
        for round in 0..4 {
            conn.execute("UPDATE chunks SET content=?1", [round.to_string()])?;
            let (rows, advance) = pending(&conn)?;
            assert_eq!(rows.len(), 128);
            store(&mut conn, &rows, vec![vec![1.0; 768]; 128], advance)?;
            publish(&mut conn, &db, true)?;
        }
        let count: i64 = conn.query_row("SELECT count(*) FROM gemma_shards", [], |r| r.get(0))?;
        assert_eq!(count, 1);
        for dims in [256, 768] {
            let manifests = super::super::gemma_manifests::canonical(&conn, dims)?;
            assert_eq!(manifests.len(), 1);
            assert_eq!(manifests[0].generation, 4);
            let window = super::super::gemma_manifests::query(&conn, dims)?.unwrap();
            assert_eq!(window.manifests.len(), 1);
            assert_eq!(window.manifests[0].generation, 4);
            let dir = index_dir(&db, dims);
            for dead in 1..4 {
                assert!(!super::super::usearch_path(&dir, &super::super::basename(dead)).exists());
            }
        }
        std::fs::remove_file(super::super::ids_path(
            &index_dir(&db, 256),
            &super::super::basename(4),
        ))?;
        recover_missing(&mut conn, &db)?;
        assert_eq!(pending(&conn)?.0.len(), 128);
        assert!(!super::super::gemma_window::refresh(
            &mut conn,
            &db,
            || false
        )?);
        assert!(super::super::gemma_manifests::query(&conn, 768)?
            .unwrap()
            .manifests
            .is_empty());
        Ok(())
    }

    #[test]
    fn recent_first_and_concurrent_edits_survive_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = tmp.path().join("fixture.db");
        let mut conn = setup(&db);
        let (batch, advance) = pending(&conn)?;
        assert_eq!(
            batch.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["new", "old"]
        );
        conn.execute("UPDATE chunks SET content='replacement' WHERE id='new'", [])?;
        store(&mut conn, &batch, vec![vec![1.0; 768]; 2], advance)?;
        drop(conn);
        let mut conn = Connection::open(&db)?;
        let (retry, advance) = pending(&conn)?;
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].text, "replacement");
        store(&mut conn, &retry, vec![vec![0.5; 768]], advance)?;
        assert!(pending(&conn)?.0.is_empty());
        publish(&mut conn, &db, true)?;
        for dims in [256, 768] {
            let col = if dims == 256 { "m256" } else { "m768" };
            let text: String =
                conn.query_row(&format!("SELECT {col} FROM gemma_shards"), [], |r| r.get(0))?;
            let m: GenManifest = serde_json::from_str(&text)?;
            assert_eq!((m.count, m.dims), (2, dims));
            super::super::Generation::open(&index_dir(&db, dims), &m)?;
        }
        conn.execute("DELETE FROM chunks WHERE id='new'", [])?;
        assert_eq!(
            conn.query_row("SELECT count(*) FROM gemma_chunks", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }
}

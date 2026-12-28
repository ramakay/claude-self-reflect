use super::super::{gemma_manifests, gemma_queue, gemma_window, gemma_window_schema, Generation};
use super::*;
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

const TOTAL: usize = 300_000;
const CAPACITY: usize = QUERY_SHARDS * SHARD_ROWS;
const WEEK: &str = "2026-12-22";

fn print_source() {
    println!(
        "W2 Studio source {} dirty={}",
        env!("CSR_BUILD_GIT_SHA"),
        env!("CSR_BUILD_GIT_DIRTY")
    );
}

fn setup(db: &Path) -> Result<Connection> {
    let conn = Connection::open(db)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT NOT NULL,timestamp TEXT NOT NULL);
         CREATE INDEX chunks_timestamp ON chunks(timestamp,id);
         CREATE TABLE writer_probe(value INTEGER);",
    )?;
    Ok(conn)
}

fn id(n: usize) -> String {
    format!("row-{n:07}")
}

fn seed(
    conn: &mut Connection,
    first: usize,
    count: usize,
    timestamp: impl Fn(usize) -> String,
) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut insert = tx.prepare("INSERT INTO chunks VALUES(?1,'synthetic',?2)")?;
        for n in first..first + count {
            insert.execute(params![id(n), timestamp(n)])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn initial_stamp(n: usize) -> String {
    // Coprime permutation gives each ID-packed shard the same date range.
    format!("2026-12-{:02}", (n * 17 % 28) + 1)
}

fn vector(id: &str) -> Vec<f32> {
    let n: usize = id[4..].parse().unwrap();
    let mut v = vec![0.0; 768];
    v[n % 256] = 0.8;
    v[(n + 17) % 256] = ((n % 127) + 1) as f32 / 512.0;
    v[256 + (n / 256) % 512] = 0.6;
    v
}

fn read_membership(
    db: &Path,
    manifests: &[GenManifest],
    directory: impl Fn(&Path, usize) -> PathBuf,
    dims: usize,
) -> Result<HashSet<String>> {
    let mut actual = HashSet::new();
    for manifest in manifests {
        assert_eq!(manifest.dims, dims);
        let shard = Generation::open(&directory(db, dims), manifest)?;
        for id in shard.ids().iter() {
            assert!(
                actual.insert(id.clone()),
                "duplicate in query membership: {id}"
            );
        }
    }
    Ok(actual)
}

fn assert_exact(conn: &Connection, db: &Path, label: &str) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT c.id,c.timestamp FROM chunks c JOIN gemma_chunks g ON g.id=c.id
         WHERE g.shard>0 ORDER BY c.timestamp DESC,c.id DESC LIMIT ?1",
    )?;
    let expected = stmt
        .query_map([CAPACITY as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    let week: i64 = conn.query_row(
        "SELECT count(*) FROM chunks WHERE timestamp>=?1",
        [WEEK],
        |r| r.get(0),
    )?;
    for dims in [256, 768] {
        let start = Instant::now();
        let selection = gemma_manifests::query(conn, dims)?.context("window not ready")?;
        let select = start.elapsed();
        assert!(selection.manifests.len() <= QUERY_SHARDS);
        assert!(selection.manifests.iter().all(|m| m.count <= SHARD_ROWS));
        let actual = read_membership(db, &selection.manifests, gemma_window::dir, dims)?;
        assert_eq!(actual.len(), expected.len());
        assert!(actual.iter().all(|id| expected.contains_key(id)));
        assert_eq!(
            actual
                .iter()
                .filter(|id| expected[*id].as_str() >= WEEK)
                .count() as i64,
            week
        );
        println!(
            "W2 {label} d{dims}: {} shards {} members {week} recent; select {select:?}; open and enumerate {:?}",
            selection.manifests.len(),
            actual.len(),
            start.elapsed()
        );
    }
    Ok(())
}

fn slot_generations(conn: &Connection, pending: bool) -> Result<BTreeMap<i64, String>> {
    let mut stmt = conn.prepare(
        "SELECT slot,m768 FROM gemma_window_slots WHERE pending=?1 AND generation IS NOT NULL",
    )?;
    let rows = stmt.query_map([pending], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn replica_bytes(db: &Path) -> Result<u64> {
    let mut bytes = 0;
    for dims in [256, 768] {
        let dir = gemma_window::dir(db, dims);
        if dir.exists() {
            for entry in std::fs::read_dir(dir)? {
                bytes += entry?.metadata()?.len();
            }
        }
    }
    Ok(bytes)
}

fn slot_bytes(db: &Path, manifest: &str) -> Result<u64> {
    let m: GenManifest = serde_json::from_str(manifest)?;
    let mut bytes = 0;
    for dims in [256, 768] {
        let dir = gemma_window::dir(db, dims);
        for path in [
            super::super::usearch_path(&dir, &m.basename),
            super::super::ids_path(&dir, &m.basename),
            super::super::manifest_path(&dir, &m.basename),
            super::super::stamp_path(&dir, &m.basename),
        ] {
            bytes += path.metadata()?.len();
        }
    }
    Ok(bytes)
}

fn drain(conn: &mut Connection, db: &Path) -> Result<()> {
    loop {
        let (rows, advance) = pending(conn)?;
        let idle = rows.is_empty();
        let vectors = rows.iter().map(|row| vector(&row.id)).collect();
        store(conn, &rows, vectors, advance)?;
        publish_canonical(conn, db, idle)?;
        assert!(!gemma_window::refresh(conn, db, || false)?);
        // An idle publish can flush up to one full shard.
        if idle {
            let remainder: i64 =
                conn.query_row("SELECT count(*) FROM gemma_chunks WHERE shard=0", [], |r| {
                    r.get(0)
                })?;
            assert_eq!(remainder, 0);
            return Ok(());
        }
    }
}

#[test]
#[ignore = "Studio synthetic 300k fixture"]
fn w2_native_backfill_and_bulk_insert() -> Result<()> {
    print_source();
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("native.db");
    let mut conn = setup(&db)?;
    seed(&mut conn, 0, TOTAL, initial_stamp)?;
    init(&conn)?;
    let start = Instant::now();
    drain(&mut conn, &db)?;
    println!("W2 native synthetic backfill: {:?}", start.elapsed());
    assert_exact(&conn, &db, "native 300000")?;

    let canonical = gemma_manifests::canonical(&conn, 768)?;
    let first = canonical.last().unwrap();
    let first_shard = Generation::open(&index_dir(&db, 768), first)?;
    let mut stmt =
        conn.prepare("SELECT id FROM chunks ORDER BY timestamp DESC,id DESC LIMIT ?1")?;
    let expected = stmt
        .query_map([first.count as i64], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(first_shard.ids().iter().collect::<Vec<_>>(), expected);
    drop(stmt);

    let before = slot_generations(&conn, false)?;
    seed(&mut conn, TOTAL, SHARD_ROWS, |_| "2025-01-01".into())?;
    let start = Instant::now();
    drain(&mut conn, &db)?;
    let old_only = start.elapsed();
    assert_eq!(before, slot_generations(&conn, false)?);
    assert_exact(&conn, &db, "after old-only bulk insert")?;

    let reader = Connection::open(&db)?;
    let snapshot = reader.unchecked_transaction()?;
    let selected = gemma_manifests::query(&snapshot, 768)?.unwrap();
    let active_bytes = replica_bytes(&db)?;
    let pinned = selected
        .manifests
        .iter()
        .map(|m| Generation::open(&gemma_window::dir(&db, 768), m))
        .collect::<Result<Vec<_>>>()?;
    let start = Instant::now();
    seed(&mut conn, TOTAL + SHARD_ROWS, 2 * SHARD_ROWS, |n| {
        if n % 2 == 0 {
            "2027-01-01".into()
        } else {
            "2025-01-02".into()
        }
    })?;
    drain(&mut conn, &db)?;
    let mixed = start.elapsed();
    let after = slot_generations(&conn, false)?;
    let unchanged = before
        .iter()
        .filter(|(slot, m)| after.get(*slot) == Some(*m))
        .count();
    assert!((1..QUERY_SHARDS).contains(&unchanged));
    assert_eq!(
        gemma_manifests::ready_revision(&snapshot)?,
        selected.revision
    );
    assert_ne!(gemma_manifests::ready_revision(&conn)?, selected.revision);
    let removed = pinned
        .iter()
        .find(|shard| {
            !super::super::usearch_path(&gemma_window::dir(&db, 768), &shard.manifest().basename)
                .exists()
        })
        .context("no retired generation remained mapped")?;
    let mut values = vec![0.0_f32; 768];
    assert_eq!(removed.index.get(0, &mut values).unwrap(), 1);
    snapshot.commit()?;
    assert_exact(&conn, &db, "after mixed bulk insert")?;
    let steady = replica_bytes(&db)?;
    let staged_bytes = after
        .iter()
        .filter(|(slot, m)| before.get(*slot) != Some(*m))
        .try_fold(0, |sum, (_, m)| {
            Ok::<_, anyhow::Error>(sum + slot_bytes(&db, m)?)
        })?;
    println!("W2 old update {old_only:?}, mixed {mixed:?}, mixed reused {unchanged}/32 slots, replica bytes steady {steady}, mixed peak {}", active_bytes + staged_bytes);
    for dims in [256, 768] {
        let m = gemma_manifests::query(&conn, dims)?.unwrap().manifests;
        let shards = m
            .iter()
            .map(|m| Generation::open(&gemma_window::dir(&db, dims), m))
            .collect::<Result<Vec<_>>>()?;
        let q = truncate_mrl(&vector("row-0150000"), dims);
        let start = Instant::now();
        let count: usize = shards.iter().map(|shard| shard.search(&q, 20).len()).sum();
        assert_eq!(count, QUERY_SHARDS * 20);
        println!(
            "W2 d{dims} 32 mapped ANN searches, k=20 each: {:?}",
            start.elapsed()
        );
    }
    Ok(())
}

#[test]
fn active_files_survive_a_dirty_checkpoint_and_stale_plan() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("revision.db");
    let mut conn = setup(&db)?;
    seed(&mut conn, 0, 128, initial_stamp)?;
    init(&conn)?;
    drain(&mut conn, &db)?;
    let active = slot_generations(&conn, false)?;
    let first = gemma_manifests::query(&conn, 768)?
        .unwrap()
        .manifests
        .remove(0);
    let path = super::super::usearch_path(&gemma_window::dir(&db, 768), &first.basename);
    seed(&mut conn, 128, 128, |_| "2027-01-01".into())?;
    let (rows, advance) = pending(&conn)?;
    store(
        &mut conn,
        &rows,
        rows.iter().map(|r| vector(&r.id)).collect(),
        advance,
    )?;
    publish_canonical(&mut conn, &db, true)?;
    assert!(gemma_manifests::query(&conn, 768)?.is_none());
    let other = Connection::open(&db)?;
    let mut injected = false;
    assert!(gemma_window::refresh(&mut conn, &db, || {
        assert!(path.exists());
        assert_eq!(slot_generations(&other, false).unwrap(), active);
        assert!(gemma_manifests::query(&other, 256).unwrap().is_none());
        other
            .execute(
                "UPDATE chunks SET content='edited' WHERE id='row-0000128'",
                [],
            )
            .unwrap();
        other
            .execute("DELETE FROM chunks WHERE id='row-0000129'", [])
            .unwrap();
        injected = true;
        false
    })?);
    assert!(injected);
    assert_eq!(slot_generations(&conn, false)?, active);
    assert!(path.exists());
    assert!(!gemma_window::refresh(&mut conn, &db, || false)?);
    assert!(!path.exists());
    let selection = gemma_manifests::query(&conn, 768)?.unwrap();
    let actual = read_membership(&db, &selection.manifests, gemma_window::dir, 768)?;
    assert_eq!(actual.len(), 254);
    assert!(!actual.contains("row-0000128"));
    assert!(!actual.contains("row-0000129"));
    assert!(pending(&conn)?.0.iter().any(|r| r.id == "row-0000128"));
    Ok(())
}

#[test]
fn missing_replica_recovers_from_intact_canonical_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("replica.db");
    let mut conn = setup(&db)?;
    seed(&mut conn, 0, 128, initial_stamp)?;
    init(&conn)?;
    drain(&mut conn, &db)?;
    let original = gemma_manifests::canonical(&conn, 256)?;
    let first = gemma_manifests::query(&conn, 256)?
        .unwrap()
        .manifests
        .remove(0);
    std::fs::remove_file(super::super::usearch_path(
        &gemma_window::dir(&db, 256),
        &first.basename,
    ))?;
    gemma_window::check(&mut conn, &db)?;
    assert!(gemma_manifests::query(&conn, 768)?.is_none());
    assert!(!gemma_window::refresh(&mut conn, &db, || false)?);
    let narrow = gemma_manifests::query(&conn, 256)?
        .unwrap()
        .manifests
        .remove(0);
    let native = gemma_manifests::query(&conn, 768)?
        .unwrap()
        .manifests
        .remove(0);
    assert_ne!(first.generation, narrow.generation);
    assert_eq!(narrow.generation, native.generation);
    assert_eq!(gemma_manifests::canonical(&conn, 256)?, original);
    assert!(pending(&conn)?.0.is_empty());
    readback_parity(&conn, &db)?;
    Ok(())
}

#[test]
fn window_trigger_upgrade_preserves_active_revision() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("trigger-upgrade.db");
    let mut conn = setup(&db)?;
    seed(&mut conn, 0, 128, initial_stamp)?;
    init(&conn)?;
    drain(&mut conn, &db)?;
    let active = slot_generations(&conn, false)?;
    let revision = gemma_manifests::ready_revision(&conn)?;
    conn.execute_batch(
        "DROP TRIGGER gemma_order_delete_v2;
         CREATE TRIGGER gemma_order_delete AFTER DELETE ON gemma_chunks BEGIN
           SELECT RAISE(ABORT,'legacy trigger was not replaced');
         END;",
    )?;
    gemma_window_schema::init(&conn)?;
    assert_eq!(slot_generations(&conn, false)?, active);
    assert_eq!(gemma_manifests::ready_revision(&conn)?, revision);

    assert_eq!(conn.execute("DELETE FROM chunks WHERE id=?1", [id(0)])?, 1);
    assert!(!gemma_window::refresh(&mut conn, &db, || false)?);
    assert_exact(&conn, &db, "after trigger upgrade and delete")?;
    Ok(())
}

fn legacy_publish(conn: &mut Connection, db: &Path) -> Result<()> {
    let mut first = 0;
    let mut generation = 1_u64;
    while first < TOTAL {
        let count = if generation == 1 { 128 } else { SHARD_ROWS }.min(TOTAL - first);
        let ids: Vec<_> = (first..first + count).map(id).collect();
        let build = |dims| {
            let data: Vec<_> = ids
                .iter()
                .flat_map(|id| {
                    let v = vector(id);
                    if dims == 768 {
                        v
                    } else {
                        truncate_mrl(&v, dims)
                    }
                })
                .collect();
            super::super::build(&data, dims, &ids, &index_dir(db, dims), generation, 0, 1)
        };
        let narrow = build(256)?;
        let native = build(768)?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO gemma_shards VALUES(?1,?2,?3)",
            params![
                generation as i64,
                serde_json::to_string(&narrow)?,
                serde_json::to_string(&native)?
            ],
        )?;
        {
            let mut stmt = tx.prepare("INSERT INTO gemma_chunks(id,shard) VALUES(?1,?2)")?;
            for id in &ids {
                stmt.execute(params![id, generation as i64])?;
            }
        }
        tx.execute(
            "UPDATE gemma_sequence SET last_shard=?1",
            [generation as i64],
        )?;
        tx.commit()?;
        generation += 1;
        first += count;
    }
    Ok(())
}

fn bootstrap_measure(conn: &mut Connection, db: &Path) -> Result<()> {
    use std::sync::mpsc;
    let (start_probe, start) = mpsc::sync_channel(0);
    let (finish_read, read) = mpsc::sync_channel(0);
    let contender = Connection::open(db)?;
    contender.busy_timeout(Duration::from_secs(30))?;
    let mut signal = Some(start_probe);
    conn.progress_handler(
        1000,
        Some(move || {
            if let Some(send) = signal.take() {
                send.send(()).unwrap();
                read.recv().unwrap();
            }
            false
        }),
    )?;
    let thread = std::thread::spawn(move || -> Result<Duration> {
        start.recv()?;
        let count: i64 =
            contender.query_row("SELECT count(*) FROM gemma_chunks", [], |r| r.get(0))?;
        assert_eq!(count, TOTAL as i64);
        let visible: bool = contender.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='gemma_window_state')",
            [],
            |r| r.get(0),
        )?;
        assert!(!visible);
        let start = Instant::now();
        finish_read.send(())?;
        contender.execute("INSERT INTO writer_probe VALUES(1)", [])?;
        Ok(start.elapsed())
    });
    let start = Instant::now();
    gemma_window_schema::init(conn)?;
    let elapsed = start.elapsed();
    conn.progress_handler(0, None::<fn() -> bool>)?;
    let blocked = thread.join().unwrap()?;
    assert!(blocked > Duration::from_millis(1));
    println!("W2 legacy bootstrap under BEGIN IMMEDIATE: {elapsed:?}; concurrent writer {blocked:?}; reader saw all {TOTAL} canonical rows, no uncommitted window");
    Ok(())
}

fn readback_parity(conn: &Connection, db: &Path) -> Result<()> {
    for dims in [256, 768] {
        let canon = gemma_manifests::canonical(conn, dims)?;
        let recent = gemma_manifests::query(conn, dims)?.unwrap();
        let mut checked = 0;
        for manifest in recent.manifests {
            let shard = Generation::open(&gemma_window::dir(db, dims), &manifest)?;
            for key in [0, shard.len() / 2, shard.len() - 1] {
                let id = &shard.ids().get(key).unwrap();
                let source: i64 =
                    conn.query_row("SELECT shard FROM gemma_chunks WHERE id=?1", [id], |r| {
                        r.get(0)
                    })?;
                let input = canon
                    .iter()
                    .find(|m| m.generation == source as u64)
                    .unwrap();
                let input = Generation::open(&index_dir(db, dims), input)?;
                let src_key = input.ids().row_of(id).unwrap();
                let mut values = vec![0.0_f32; dims];
                let mut original = vec![0.0_f32; dims];
                assert_eq!(input.index.get(src_key as u64, &mut original).unwrap(), 1);
                assert_eq!(shard.index.get(key as u64, &mut values).unwrap(), 1);
                assert!(original
                    .iter()
                    .zip(values)
                    .all(|(a, b)| a.to_bits() == b.to_bits()));
                checked += 1;
            }
        }
        println!("W2 d{dims} canonical-to-window vector parity: {checked} bit-identical samples");
    }
    Ok(())
}

fn assert_shifted_cutoff(conn: &mut Connection, db: &Path) -> Result<()> {
    let start = Instant::now();
    let active = slot_generations(conn, false)?;
    let (old_stamp, old_id): (String, String) = conn.query_row(
        "SELECT cutoff_stamp,cutoff_id FROM gemma_window_state",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (stamp, promoted_id, old_source): (String, String, i64) = conn.query_row(
        "SELECT stamp,id,shard FROM gemma_order WHERE shard>0 AND (stamp,id)<(?1,?2)
         ORDER BY stamp DESC,id DESC LIMIT 1",
        params![old_stamp, old_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    assert_eq!(stamp, old_stamp, "promotion must cross the ID tie-break");
    assert!(promoted_id < old_id);
    assert_eq!(
        conn.execute("DELETE FROM chunks WHERE id=?1", [&old_id])?,
        1
    );

    let mut other = Connection::open(db)?;
    let mut edited = false;
    assert!(gemma_window::refresh(conn, db, || {
        assert!(!edited, "the edit must invalidate the first checkpoint");
        assert_eq!(
            other
                .execute(
                    "UPDATE chunks SET content='edited' WHERE id=?1",
                    [&promoted_id],
                )
                .unwrap(),
            1
        );
        edited = true;
        false
    })?);
    assert!(edited);
    assert!(slot_generations(conn, true)?.is_empty());
    assert_eq!(slot_generations(conn, false)?, active);

    let mut changed_vector = vector(&promoted_id);
    changed_vector.rotate_right(1);
    let row = Row {
        id: promoted_id,
        text: "edited".into(),
        stamp,
    };
    // The writer publishes at least 128 rows once there are canonical shards.
    // Fill the rest of the batch with rows colder than either cutoff.
    let cold_stamp = "2025-01-01";
    seed(&mut other, TOTAL, 127, |_| cold_stamp.into())?;
    let mut batch = vec![row];
    let mut vectors = vec![changed_vector];
    for n in TOTAL..TOTAL + 127 {
        let id = id(n);
        vectors.push(vector(&id));
        batch.push(Row {
            id,
            text: "synthetic".into(),
            stamp: cold_stamp.into(),
        });
    }
    store(&mut other, &batch, vectors, false)?;
    let mut published = false;
    assert!(gemma_window::refresh(conn, db, || {
        assert!(
            !published,
            "the promotion must invalidate the first checkpoint"
        );
        publish_canonical(&mut other, db, true).unwrap();
        published = true;
        false
    })?);
    assert!(published);
    assert!(slot_generations(conn, true)?.is_empty());
    assert_eq!(slot_generations(conn, false)?, active);
    for dims in [256, 768] {
        assert!(gemma_manifests::query(conn, dims)?.is_none());
    }

    assert!(!gemma_window::refresh(conn, db, || false)?);
    assert_exact(
        conn,
        db,
        "after cutoff shifted and edited row was republished",
    )?;
    let (source, selected_source): (i64, i64) = conn.query_row(
        "SELECT g.shard,m.source FROM gemma_chunks g
         JOIN gemma_window_members m ON m.id=g.id WHERE g.id=?1 AND m.pending=0",
        [&batch[0].id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_ne!(source, old_source);
    assert_eq!(selected_source, source);
    readback_parity(conn, db)?;
    println!(
        "W2 cutoff moved below the prior active cutoff: retried after an edit and a publication, then selected the new source in {:?}",
        start.elapsed()
    );
    Ok(())
}

#[test]
#[ignore = "Studio synthetic 300k fixture"]
fn w2_legacy_id_packing_regression_and_resumable_upgrade() -> Result<()> {
    print_source();
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("legacy.db");
    let mut conn = setup(&db)?;
    seed(&mut conn, 0, TOTAL, initial_stamp)?;
    gemma_queue::configure(&conn, true)?;
    let start = Instant::now();
    legacy_publish(&mut conn, &db)?;
    println!("W2 legacy ID packing: {:?}", start.elapsed());
    let baseline = gemma_manifests::legacy_capped(&conn, 768)?;
    let old = read_membership(&db, &baseline, index_dir, 768)?;
    let week_total = (0..TOTAL)
        .filter(|&n| initial_stamp(n).as_str() >= WEEK)
        .count();
    let week_found = old
        .iter()
        .filter(|id| initial_stamp(id[4..].parse().unwrap()).as_str() >= WEEK)
        .count();
    assert!(week_found < week_total);
    println!(
        "W2 unfixed generation-order window: {} members, {week_found}/{week_total} recent",
        old.len()
    );
    let canonical = gemma_manifests::canonical(&conn, 768)?;
    let original = read_membership(&db, &canonical, index_dir, 768)?;
    assert_eq!(original.len(), TOTAL);
    bootstrap_measure(&mut conn, &db)?;
    assert!(gemma_manifests::query(&conn, 768)?.is_none());
    let no_cutoff: bool = conn.query_row(
        "SELECT cutoff_stamp IS NULL AND cutoff_id IS NULL FROM gemma_window_state",
        [],
        |row| row.get(0),
    )?;
    assert!(no_cutoff);
    let other = Connection::open(&db)?;
    let target_floor: String = other.query_row(
        "SELECT stamp FROM gemma_order WHERE shard>0 ORDER BY stamp DESC,id DESC LIMIT 1 OFFSET ?1",
        [(CAPACITY - 1) as i64],
        |row| row.get(0),
    )?;
    assert!(target_floor.as_str() > "2026-12-01");
    let mut cold_rows = other.prepare(
        "SELECT id FROM gemma_order WHERE shard>0 AND stamp='2026-12-01' ORDER BY id LIMIT ?1",
    )?;
    let cold_rows = cold_rows
        .query_map([(QUERY_SHARDS + 5) as i64], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(cold_rows.len(), QUERY_SHARDS + 5);
    let mut writes = 0_usize;
    let mut write_cold_row = || {
        let sql = if writes.is_multiple_of(2) {
            "DELETE FROM chunks WHERE id=?1"
        } else {
            "UPDATE chunks SET content='edited' WHERE id=?1"
        };
        assert_eq!(other.execute(sql, [&cold_rows[writes]]).unwrap(), 1);
        writes += 1;
    };
    let start = Instant::now();
    let mut partial = BTreeMap::new();
    for attempt in 1..=5 {
        let mut built = 0;
        assert!(gemma_window::refresh(&mut conn, &db, || {
            built += 1;
            if built > 2 {
                return true;
            }
            write_cold_row();
            false
        })?);
        partial = slot_generations(&conn, true)?;
        println!(
            "W2 legacy upgrade pass {attempt}: {} slots checkpointed",
            partial.len()
        );
        if partial.len() == 2 {
            break;
        }
    }
    assert_eq!(
        partial.len(),
        2,
        "cold writes blocked the upgrade checkpoints"
    );
    assert!(gemma_manifests::query(&conn, 256)?.is_none());
    drop(conn);
    let mut conn = Connection::open(&db)?;
    gemma_window_schema::init(&conn)?;
    gemma_window::check(&mut conn, &db)?;
    assert!(!gemma_window::refresh(&mut conn, &db, || {
        write_cold_row();
        false
    })?);
    assert_eq!(writes, QUERY_SHARDS);
    let upgraded = slot_generations(&conn, false)?;
    assert!(partial
        .iter()
        .all(|(slot, m)| upgraded.get(slot) == Some(m)));
    assert!(slot_generations(&conn, true)?.is_empty());
    println!(
        "W2 legacy upgrade under {writes} cold deletes and edits (including checkpoint/reopen): {:?}",
        start.elapsed()
    );
    assert_exact(&conn, &db, "legacy upgraded 300000")?;
    readback_parity(&conn, &db)?;
    assert_eq!(gemma_manifests::canonical(&conn, 768)?, canonical);
    let start = Instant::now();
    assert!(!gemma_window::refresh(&mut conn, &db, || panic!(
        "unchanged upgrade rebuilt a slot"
    ))?);
    assert_eq!(upgraded, slot_generations(&conn, false)?);
    println!(
        "W2 repeated recovery: {:?}; replica {} bytes",
        start.elapsed(),
        replica_bytes(&db)?
    );
    assert_shifted_cutoff(&mut conn, &db)?;
    Ok(())
}

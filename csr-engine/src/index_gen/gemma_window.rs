//! Bounded Gemma replica of the newest published rows. Canonical shards stay
//! available to uncapped evaluation and provide the vectors for each rebuild.
use super::{gemma_store, GenManifest, Generation};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const SLOTS: usize = gemma_store::QUERY_SHARDS;
const ROWS: usize = gemma_store::SHARD_ROWS;
const CAPACITY: usize = SLOTS * ROWS;

pub(super) fn dir(db: &Path, dims: usize) -> PathBuf {
    gemma_store::index_dir(db, dims).join("recent-v1")
}

#[derive(Debug, PartialEq, Eq)]
struct Member {
    id: String,
    source: i64,
}

type Slots = [Vec<Member>; SLOTS];

fn existing(conn: &Connection, pending: bool) -> Result<Slots> {
    let mut stmt = conn.prepare(
        "SELECT slot,id,source FROM gemma_window_members WHERE pending=?1 ORDER BY slot,key",
    )?;
    let mut rows = stmt.query([pending])?;
    let mut slots = std::array::from_fn(|_| Vec::new());
    while let Some(row) = rows.next()? {
        let slot = usize::try_from(row.get::<_, i64>(0)?)?;
        slots
            .get_mut(slot)
            .context("invalid Gemma window slot")?
            .push(Member {
                id: row.get(1)?,
                source: row.get(2)?,
            });
    }
    Ok(slots)
}

fn newest(conn: &Connection, old: &Slots) -> Result<Slots> {
    let mut stmt = conn.prepare(
        "SELECT id,shard FROM gemma_order WHERE shard>0
         ORDER BY stamp DESC,id DESC LIMIT ?1",
    )?;
    let mut rows = stmt.query([CAPACITY as i64])?;
    let mut old_slots = HashMap::new();
    for (slot, members) in old.iter().enumerate() {
        for member in members {
            old_slots.insert(member.id.as_str(), slot);
        }
    }
    let mut keep: [Vec<_>; SLOTS] = std::array::from_fn(|_| Vec::new());
    let mut incoming = Vec::new();
    let mut rank = 0;
    while let Some(row) = rows.next()? {
        rank += 1;
        let id: String = row.get(0)?;
        let slot = old_slots.get(id.as_str());
        let member = Member {
            id,
            source: row.get(1)?,
        };
        if let Some(&slot) = slot {
            keep[slot].push((rank, member));
        } else {
            incoming.push((rank, member));
        }
    }
    // Preserve each survivor's slot. Pack promotions into the resulting
    // vacancies, so even a collection of partial shards cannot lower capacity.
    let mut incoming = incoming.into_iter();
    let slots = keep.map(|mut slot| {
        slot.extend(incoming.by_ref().take(ROWS - slot.len()));
        slot.sort_unstable_by_key(|(rank, _)| *rank);
        slot.into_iter().map(|(_, member)| member).collect()
    });
    ensure!(incoming.next().is_none(), "Gemma window capacity mismatch");
    Ok(slots)
}

fn manifests(conn: &Connection, source: i64) -> Result<[GenManifest; 2]> {
    let (narrow, native): (String, String) = conn.query_row(
        "SELECT m256,m768 FROM gemma_shards WHERE shard=?1",
        [source],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok([
        serde_json::from_str(&narrow)?,
        serde_json::from_str(&native)?,
    ])
}

fn identity(manifest: &GenManifest, generation: u64, dims: usize) -> bool {
    manifest.generation == generation
        && manifest.basename == super::basename(generation)
        && manifest.dims == dims
}

fn build_slot(
    conn: &Connection,
    db: &Path,
    generation: u64,
    members: &[Member],
) -> Result<[GenManifest; 2]> {
    let ids: Vec<_> = members.iter().map(|m| m.id.clone()).collect();
    let mut sources = BTreeMap::<_, Vec<_>>::new();
    for (row, member) in members.iter().enumerate() {
        sources.entry(member.source).or_default().push(row);
    }
    let build = |dims, index: usize| {
        let mut data = vec![0.0_f32; members.len() * dims];
        for (&source, rows) in &sources {
            let pair = manifests(conn, source)?;
            let manifest = &pair[index];
            ensure!(
                identity(manifest, source.try_into()?, dims),
                "invalid canonical Gemma manifest"
            );
            let shard = Generation::open(&gemma_store::index_dir(db, dims), manifest)?;
            let mut rows_by_id: HashMap<_, _> =
                rows.iter().map(|&row| (ids[row].as_str(), row)).collect();
            for (key, id) in shard.ids().iter().enumerate() {
                if let Some(row) = rows_by_id.remove(id.as_str()) {
                    let out = &mut data[row * dims..(row + 1) * dims];
                    let count = shard
                        .index
                        .get(key as u64, out)
                        .map_err(|e| anyhow::anyhow!("read Gemma vector at key {key}: {e}"))?;
                    ensure!(
                        count == 1 && out.iter().all(|v| v.is_finite()),
                        "invalid Gemma vector at key {key}"
                    );
                }
            }
            ensure!(
                rows_by_id.is_empty(),
                "live row missing from Gemma ID sidecar"
            );
        }
        // Both precisions are read directly. Normalizing a 768d prefix here
        // would change some of the already quantized 256d values.
        super::build(&data, dims, &ids, &dir(db, dims), generation, 0, 1)
    };
    Ok([build(256, 0)?, build(768, 1)?])
}

fn cleanup(conn: &Connection, db: &Path) -> Result<()> {
    let mut stmt = conn.prepare("SELECT generation FROM gemma_window_garbage")?;
    let old = stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for generation in old {
        let name = super::basename(generation.try_into()?);
        for dims in [256, 768] {
            let dir = dir(db, dims);
            let mut removed = false;
            for path in [
                super::usearch_path(&dir, &name),
                super::ids_path(&dir, &name),
                super::manifest_path(&dir, &name),
                super::stamp_path(&dir, &name),
            ] {
                for path in [super::tmp_name(&path), path] {
                    match std::fs::remove_file(path) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                        Ok(()) => removed = true,
                        Err(_) => {}
                    }
                }
            }
            if removed {
                super::sync_file(&dir)?;
            }
        }
        conn.execute(
            "DELETE FROM gemma_window_garbage WHERE generation=?1",
            [generation],
        )?;
    }
    Ok(())
}

fn reserve(conn: &mut Connection) -> Result<i64> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let generation: i64 = tx.query_row(
        "UPDATE gemma_window_state SET last_generation=last_generation+1
         WHERE singleton=1 RETURNING last_generation",
        [],
        |r| r.get(0),
    )?;
    tx.execute("INSERT INTO gemma_window_garbage VALUES(?1)", [generation])?;
    tx.commit()?;
    Ok(generation)
}

fn discard_slot(conn: &Connection, slot: usize, pending: bool) -> Result<()> {
    conn.execute(
        "INSERT INTO gemma_window_garbage
         SELECT generation FROM gemma_window_slots
         WHERE pending=?1 AND slot=?2 AND generation IS NOT NULL",
        params![pending, slot as i64],
    )?;
    conn.execute(
        "DELETE FROM gemma_window_slots WHERE pending=?1 AND slot=?2",
        params![pending, slot as i64],
    )?;
    conn.execute(
        "DELETE FROM gemma_window_members WHERE pending=?1 AND slot=?2",
        params![pending, slot as i64],
    )?;
    Ok(())
}

fn revision(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT revision FROM gemma_window_state WHERE singleton=1",
        [],
        |r| r.get(0),
    )?)
}

fn plan_epoch(conn: &mut Connection) -> Result<Option<i64>> {
    let dirty: bool = conn.query_row(
        "SELECT dirty FROM gemma_window_state WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    if !dirty {
        return Ok(None);
    }
    // Set the cutoff for this epoch before taking the read snapshot. If this
    // prefix loses a selected row, the triggers invalidate the epoch and the
    // next pass recomputes the cutoff. No cutoff means all rows are selected.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let epoch = tx
        .query_row(
            "UPDATE gemma_window_state SET (cutoff_stamp,cutoff_id) = (
               SELECT stamp,id FROM gemma_order WHERE shard>0
               ORDER BY stamp DESC,id DESC LIMIT 1 OFFSET ?1
             ) WHERE singleton=1 AND dirty RETURNING revision",
            [(CAPACITY - 1) as i64],
            |r| r.get(0),
        )
        .optional()?;
    tx.commit()?;
    Ok(epoch)
}

fn checkpoint(
    conn: &mut Connection,
    slot: usize,
    members: &[Member],
    built: Option<(i64, [GenManifest; 2])>,
    epoch: i64,
) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if revision(&tx)? != epoch {
        return Ok(false);
    }
    discard_slot(&tx, slot, true)?;
    if let Some((generation, [m256, m768])) = built {
        tx.execute(
            "INSERT INTO gemma_window_slots(pending,slot,generation,m256,m768) VALUES(1,?1,?2,?3,?4)",
            params![
                slot as i64,
                generation,
                serde_json::to_string(&m256)?,
                serde_json::to_string(&m768)?
            ],
        )?;
        tx.execute(
            "DELETE FROM gemma_window_garbage WHERE generation=?1",
            [generation],
        )?;
        let mut stmt = tx.prepare("INSERT INTO gemma_window_members VALUES(?1,1,?2,?3,?4)")?;
        for (key, member) in members.iter().enumerate() {
            stmt.execute(params![member.id, slot as i64, member.source, key as i64])?;
        }
    } else {
        tx.execute(
            "INSERT INTO gemma_window_slots(pending,slot) VALUES(1,?1)",
            [slot as i64],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

fn activate(conn: &mut Connection, epoch: i64, unwanted: &[usize]) -> Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if revision(&tx)? != epoch {
        return Ok(false);
    }
    for &slot in unwanted {
        discard_slot(&tx, slot, true)?;
    }
    // All readers still see the previous pair until the same commit swaps both
    // dimensions and their members. Only then may cleanup unlink their files.
    tx.execute_batch(
        "INSERT INTO gemma_window_garbage
           SELECT active.generation FROM gemma_window_slots active
           JOIN gemma_window_slots staged ON staged.slot=active.slot AND staged.pending=1
           WHERE active.pending=0;
         DELETE FROM gemma_window_members WHERE pending=0
           AND slot IN (SELECT slot FROM gemma_window_slots WHERE pending=1);
         DELETE FROM gemma_window_slots WHERE pending=0
           AND slot IN (SELECT slot FROM gemma_window_slots WHERE pending=1);
         UPDATE gemma_window_members SET pending=0 WHERE pending=1;
         DELETE FROM gemma_window_slots WHERE pending=1 AND generation IS NULL;
         UPDATE gemma_window_slots SET pending=0 WHERE pending=1;",
    )?;
    tx.execute(
        "UPDATE gemma_window_state SET ready=1,dirty=0,revision=revision+1 WHERE singleton=1",
        [],
    )?;
    tx.commit()?;
    Ok(true)
}

/// Returns true when another pass is needed. The writer can yield between
/// slots. Each finished replacement survives a restart, and the ready bit
/// exposes the entire completed revision in one SQLite commit.
pub(super) fn refresh(
    conn: &mut Connection,
    db: &Path,
    mut should_yield: impl FnMut() -> bool,
) -> Result<bool> {
    cleanup(conn, db)?;
    let Some(epoch) = plan_epoch(conn)? else {
        return Ok(false);
    };
    let tx = conn.transaction()?;
    if revision(&tx)? != epoch {
        return Ok(true);
    }
    let old = existing(&tx, false)?;
    let staged = existing(&tx, true)?;
    let affected = {
        let mut stmt =
            tx.prepare("SELECT pending,slot FROM gemma_window_slots WHERE pending=1 OR invalid=1")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?)))?;
        rows.collect::<rusqlite::Result<HashSet<_>>>()?
    };
    let next = newest(&tx, &old)?;
    tx.commit()?;

    let mut unwanted = Vec::new();
    for (slot, (before, after)) in old.iter().zip(&next).enumerate() {
        let has_staging = affected.contains(&(true, slot as i64));
        if before == after && !affected.contains(&(false, slot as i64)) {
            if has_staging {
                unwanted.push(slot);
            }
            continue;
        }
        if has_staging && &staged[slot] == after {
            continue;
        }
        if should_yield() {
            return Ok(true);
        }
        let built = if after.is_empty() {
            None
        } else {
            let generation = reserve(conn)?;
            Some((
                generation,
                build_slot(conn, db, generation.try_into()?, after)?,
            ))
        };
        if !checkpoint(conn, slot, after, built, epoch)? {
            return Ok(true);
        }
        cleanup(conn, db)?;
    }
    if !activate(conn, epoch, &unwanted)? {
        return Ok(true);
    }
    cleanup(conn, db)?;
    Ok(false)
}

/// Keep the canonical vectors as the repair source if a replica file is lost.
pub(super) fn check(conn: &mut Connection, db: &Path) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT pending,slot,generation,m256,m768 FROM gemma_window_slots
         WHERE generation IS NOT NULL AND NOT invalid",
    )?;
    let slots = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, bool>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (pending, slot, generation, m256, m768) in slots {
        let id = generation.try_into()?;
        let valid = [(256, m256), (768, m768)].into_iter().all(|(dims, raw)| {
            let dir = dir(db, dims);
            serde_json::from_str::<GenManifest>(&raw).is_ok_and(|m| {
                identity(&m, id, dims)
                    && (super::stamp_is_current(&dir, &m) || Generation::open(&dir, &m).is_ok())
            })
        });
        if !valid {
            tracing::warn!(
                slot,
                generation,
                "Gemma recent window slot failed validation"
            );
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE gemma_window_state SET ready=0,dirty=1,revision=revision+1 WHERE singleton=1",
                [],
            )?;
            if pending {
                discard_slot(&tx, slot.try_into()?, true)?;
            } else {
                tx.execute(
                    "UPDATE gemma_window_slots SET invalid=1 WHERE pending=0 AND slot=?1",
                    [slot],
                )?;
            }
            tx.commit()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_cleans_uncommitted_files_and_preserves_sequence() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("recover.db");
        let mut conn = Connection::open(&db)?;
        conn.execute_batch("CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT,timestamp TEXT)")?;
        gemma_store::init(&conn)?;
        let generation = reserve(&mut conn)?;
        let name = super::super::basename(generation.try_into()?);
        let narrow = dir(&db, 256);
        let native = dir(&db, 768);
        std::fs::create_dir_all(&narrow)?;
        std::fs::create_dir_all(&native)?;
        let final_file = super::super::usearch_path(&narrow, &name);
        let temporary = super::super::tmp_name(&super::super::usearch_path(&native, &name));
        std::fs::write(&final_file, b"saved before the crash")?;
        std::fs::write(&temporary, b"incomplete before the crash")?;
        drop(conn);

        let mut conn = Connection::open(&db)?;
        assert!(!refresh(&mut conn, &db, || false)?);
        assert!(!final_file.exists());
        assert!(!temporary.exists());
        assert_eq!(reserve(&mut conn)?, generation + 1);
        Ok(())
    }
}

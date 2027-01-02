//! Dimension-specific lookup alongside the original MiniLM index.
//! Each database owns its shards. MiniLM covers pending rows and is the
//! whole-query fallback on download, mapping or inference failure.
use super::{gemma_manifests, gemma_model, gemma_store, gemma_window, GenManifest, Generation};
use crate::embeddings::onnx_embed::{truncate_mrl, Kind, OnnxEmbedder};
use crate::search::SearchResult;
use crate::storage::Storage;
use anyhow::{ensure, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

#[path = "gemma_snapshot.rs"]
mod snapshot;

pub(crate) fn dimensions() -> Option<usize> {
    #[cfg(test)]
    if let Some(dims) = DEV_DIMS.get() {
        return dims;
    }
    configured_dimensions(std::env::var_os("CSR_GEMMA_DIMS").as_deref())
}

pub(crate) fn configure_storage(conn: &rusqlite::Connection) -> Result<()> {
    super::gemma_queue::configure(conn, dimensions().is_some())
}

/// Gemma is opt-in: only `768` or `256` turns it on. Unset, `off`, `0` and any
/// other value leave MiniLM as the one chunk embedder.
pub(crate) fn configured_dimensions(value: Option<&std::ffi::OsStr>) -> Option<usize> {
    match value?.to_str()? {
        "768" => Some(768),
        "256" => Some(256),
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static DEV_DIMS: std::cell::Cell<Option<Option<usize>>> = const { std::cell::Cell::new(None) };
    pub(crate) static DEV_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn stage_dev(db: &Path, lab: &Path, ids: &[String]) -> Result<()> {
    let mut conn = rusqlite::Connection::open(db)?;
    gemma_store::init(&conn)?;
    let mut manifests = Vec::new();
    for dims in [256, 768] {
        let path = lab.join(format!("gemma-q8-chunks.d{dims}.f32"));
        let vectors = crate::eval::embed_sample::read_vectors(&path, dims)?;
        // Match production's single writer: even with a fixed shuffle,
        // concurrent graph insertion changes candidate order.
        let m = super::build(
            &vectors.into_iter().flatten().collect::<Vec<_>>(),
            dims,
            ids,
            &gemma_store::index_dir(db, dims),
            1,
            0,
            1,
        )?;
        manifests.push(serde_json::to_string(&m)?);
    }
    let tx = conn.transaction()?;
    for id in ids {
        tx.execute("INSERT INTO gemma_chunks(id,shard) VALUES(?1,1)", [id])?;
    }
    tx.execute(
        "INSERT INTO gemma_shards VALUES(1,?1,?2)",
        rusqlite::params![manifests[0], manifests[1]],
    )?;
    tx.execute_batch("CREATE TABLE gemma_dev_uncapped(marker INTEGER)")?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn spawn(db: PathBuf, stop: Arc<AtomicBool>) -> Option<tokio::task::JoinHandle<()>> {
    dimensions()?;
    Some(tokio::spawn(async move {
        let mut deferred = false;
        while !stop.load(Ordering::Acquire) {
            let run = async {
                gemma_model::ensure_model().await?;
                let db = db.clone();
                let stop = stop.clone();
                tokio::task::spawn_blocking(move || gemma_store::worker(&db, &stop)).await?
            }
            .await;
            if let Err(error) = run {
                if !deferred {
                    tracing::warn!(%error,"Gemma backfill deferred");
                    deferred = true;
                }
                retry_delay(&stop).await;
            } else {
                deferred = false;
            }
        }
    }))
}

async fn retry_delay(stop: &AtomicBool) {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
        _ = crate::daemon::wait_for_shutdown(stop) => {}
    }
}

#[derive(Default)]
struct Cache {
    directory: PathBuf,
    shards: HashMap<u64, (super::VerifiedStamp, Arc<Generation>)>,
    model: Option<Arc<OnnxEmbedder>>,
}
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn open(
    dir: &Path,
    manifests: &[GenManifest],
) -> Result<(Arc<OnnxEmbedder>, Vec<Arc<Generation>>)> {
    let mut cache = CACHE
        .lock()
        .map_err(|_| anyhow::anyhow!("Gemma cache poisoned"))?;
    if dir != cache.directory {
        cache.shards.clear();
        cache.directory = dir.to_owned();
    }
    cache
        .shards
        .retain(|generation, _| manifests.iter().any(|m| m.generation == *generation));
    let mut shards = Vec::with_capacity(manifests.len());
    for manifest in manifests {
        ensure!(
            manifest.basename == super::basename(manifest.generation),
            "invalid Gemma shard name"
        );
        let identity = super::current_stamp(dir, manifest)?;
        let shard = cache.shards.entry(manifest.generation);
        match shard {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if e.get().0 != identity || e.get().1.manifest() != manifest {
                    e.insert((identity, Arc::new(Generation::open(dir, manifest)?)));
                }
                shards.push(e.get().1.clone());
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                let (_, generation) =
                    e.insert((identity, Arc::new(Generation::open(dir, manifest)?)));
                shards.push(generation.clone());
            }
        }
    }
    if cache.model.is_none() {
        gemma_model::verify_model()?;
        cache.model = Some(Arc::new(OnnxEmbedder::load(
            &gemma_model::dir(),
            gemma_model::GRAPH,
            4,
        )?));
    }
    Ok((cache.model.as_ref().unwrap().clone(), shards))
}

fn lookup(
    storage: &Storage,
    dims: usize,
    queries: &[&str],
    limit: usize,
    min: f32,
    allowed: Option<&HashSet<String>>,
) -> Result<Option<Vec<Option<snapshot::Lookup>>>> {
    let window = storage.with_connection(|conn| {
        let db = PathBuf::from(
            conn.path()
                .filter(|p| !p.is_empty())
                .context("in-memory store")?,
        );
        let tx = conn.unchecked_transaction()?;
        let Some(selection) = gemma_manifests::query(&tx, dims)? else {
            return Ok(None);
        };
        // Below the publication floor, search the small tail directly. A
        // quiet database with one final batch need never wait for more imports.
        let large: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM gemma_chunks WHERE shard=0 LIMIT 1 OFFSET 127)",
            [],
            |r| r.get(0),
        )?;
        let tail = if large {
            Vec::new()
        } else {
            let mut stmt =
                tx.prepare("SELECT id,vector,version FROM gemma_chunks WHERE shard=0 LIMIT 127")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        tx.commit()?;
        Ok(Some((db, selection, tail)))
    })?;
    let Some((db, selection, tail)) = window else {
        return Ok(None);
    };
    let manifests = selection.manifests;
    if manifests.is_empty() && tail.is_empty() {
        return Ok(None);
    }
    ensure!(
        manifests.iter().all(|m| m.dims == dims),
        "mixed Gemma dimensions"
    );
    let dir = if selection.revision.is_some() {
        gemma_window::dir(&db, dims)
    } else {
        gemma_store::index_dir(&db, dims)
    };
    let (model, shards) = open(&dir, &manifests)?;
    let vectors = model.embed(queries, Kind::Query)?;
    ensure!(
        vectors.len() == queries.len(),
        "unexpected Gemma embedding count"
    );
    let mut pages = Vec::with_capacity(vectors.len());
    for vector in vectors {
        let vector = truncate_mrl(&vector, dims);
        let hits = shard_hits(&shards, &tail, &vector, limit, min, allowed)?;
        pages.push(snapshot::validate(
            storage,
            hits,
            manifests.clone(),
            selection.revision,
            limit,
        )?);
    }
    Ok(Some(pages))
}

fn shard_hits(
    shards: &[Arc<Generation>],
    tail: &[(String, Vec<u8>, i64)],
    vector: &[f32],
    limit: usize,
    min: f32,
    allowed: Option<&HashSet<String>>,
) -> Result<Vec<snapshot::ScoredHit>> {
    let mut hits = Vec::new();
    for (id, bytes, version) in tail {
        if allowed.is_some_and(|set| !set.contains(id)) {
            continue;
        }
        ensure!(bytes.len() == 768 * 4, "corrupt staged Gemma vector");
        let prefix: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .take(vector.len())
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let unit = truncate_mrl(&prefix, vector.len());
        let score = unit.iter().zip(vector).map(|(a, b)| a * b).sum();
        if score >= min {
            hits.push((id.clone(), score, (0, *version)));
        }
    }
    for shard in shards {
        let k = limit.min(shard.len());
        let found = if let Some(allowed) = allowed {
            shard.index.filtered_search(vector, k, |key| {
                shard
                    .ids
                    .get(key as usize)
                    .is_some_and(|id| allowed.contains(&id))
            })
        } else {
            shard.index.search(vector, k)
        }
        .map_err(|e| anyhow::anyhow!("Gemma shard search: {e}"))?;
        for (&key, &distance) in found.keys.iter().zip(&found.distances) {
            let score = 1.0 - distance;
            if score >= min {
                hits.push((
                    shard
                        .ids
                        .get(key as usize)
                        .context("unknown Gemma index key")?,
                    score,
                    (shard.manifest().generation, 0),
                ));
            }
        }
    }
    Ok(hits)
}

fn merge_coverage(
    gemma: &[SearchResult],
    mini: &[SearchResult],
    manifests: &[GenManifest],
    current: &HashMap<String, (u64, i64)>,
    limit: usize,
) -> Vec<SearchResult> {
    let searched: HashSet<_> = manifests.iter().map(|m| m.generation).collect();
    let shown: HashSet<_> = gemma.iter().map(|r| &r.id).collect();
    let pending = mini.iter().filter(|r| {
        !shown.contains(&r.id)
            && current
                .get(&r.id)
                .is_none_or(|(shard, _)| !searched.contains(shard))
    });
    // Cosines from the two models have different distributions. Interleave
    // their native ranks so an older MiniLM-only match can still make page one.
    interleave(gemma, pending, limit)
}

fn interleave<'a>(
    published: &[SearchResult],
    mut pending: impl Iterator<Item = &'a SearchResult>,
    limit: usize,
) -> Vec<SearchResult> {
    let mut rows = Vec::with_capacity(limit.min(published.len() + pending.size_hint().0));
    let mut published = published.iter();
    while rows.len() < limit {
        let before = rows.len();
        rows.extend(published.next().cloned());
        if rows.len() < limit {
            rows.extend(pending.next().cloned());
        }
        if rows.len() == before {
            break;
        }
    }
    rows
}

pub(crate) async fn search(
    storage: &Arc<Storage>,
    dims: usize,
    query: &str,
    limit: usize,
    min: f32,
    allowed: Option<Arc<HashSet<String>>>,
) -> Option<snapshot::Lookup> {
    search_batch(storage, dims, vec![query.to_owned()], limit, min, allowed)
        .await?
        .pop()
        .flatten()
}

pub(crate) async fn search_batch(
    storage: &Arc<Storage>,
    dims: usize,
    queries: Vec<String>,
    limit: usize,
    min: f32,
    allowed: Option<Arc<HashSet<String>>>,
) -> Option<Vec<Option<snapshot::Lookup>>> {
    let store = storage.clone();
    match tokio::task::spawn_blocking(move || {
        let texts: Vec<_> = queries.iter().map(String::as_str).collect();
        lookup(&store, dims, &texts, limit, min, allowed.as_deref())
    })
    .await
    {
        Ok(Ok(Some(result))) => {
            #[cfg(test)]
            DEV_LOOKUPS.set(DEV_LOOKUPS.get() + result.iter().flatten().count());
            Some(result)
        }
        Ok(Err(e)) => {
            tracing::debug!(error=%e,"Gemma lookup fell back to MiniLM");
            None
        }
        _ => None,
    }
}

//! Episode channel of recall: bm25 over `episodes_fts` fused with a dense
//! nearest-neighbour list over the episode vector generation, the pair merged
//! by RRF into one list, then fused with the chunk channels at session level.
//! A session's standing in a channel is its single best unit (max, never a
//! sum); a unit is a chunk or an episode. The channel is opt-in:
//! `CSR_EPISODES=1` turns it on. `CSR_NO_EPISODES=1` wins over it, and so does
//! an empty `episodes` table; either leaves recall exactly the chunk-only
//! path. `CSR_NO_EPISODE_VECTORS=1`, no episode watermark, a
//! missing model file or a failed embed leaves the lexical list alone.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{params_from_iter, types::Value, Connection};

use crate::embeddings::onnx_embed::{Kind, OnnxEmbedder};
use crate::episodes::store::has_episodes;
use crate::index_gen::{GenManifest, Generation};
use crate::search::hybrid::{collapse_to_sessions_by, fuse_rrf_weighted, RRF_K};
use crate::storage::Storage;

/// Episodes fetched from the FTS channel.
pub const EPISODE_POOL: usize = 100;

/// Neighbours fetched from the episode vector generation.
pub const DENSE_POOL: usize = 24;

/// Model folder under the model root and graph file inside it: the Granite
/// fp32 graph `embed sample` and `embed query-bench --model granite-fp32` use.
const MODEL_DIR: &str = "granite-embedding-97m-multilingual-r2";
const MODEL_FILE: &str = "onnx/model.onnx";

/// Prefix of the `summary` of a result row whose excerpt is an episode; the
/// rest is the episode id. The result page reads it to print `eid`.
pub const EID_MARK: &str = "episode-excerpt:";

/// One episode reached by the keyword query.
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeHit {
    pub id: String,
    /// The conversation the episode belongs to: its session.
    pub session: String,
    pub project: String,
    pub timestamp: String,
    pub text: String,
    /// Standing of the episode as an answer: 0 answer, 1 question echo,
    /// 2 CSR's own output. The same scale as `non_answer_class` for chunks.
    pub echo_class: u8,
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Off unless opted in: `CSR_EPISODES` must be set to anything but empty or
/// `0`, and the kill switch `CSR_NO_EPISODES` (same reading) must not be.
pub fn disabled() -> bool {
    flag("CSR_NO_EPISODES") || !flag("CSR_EPISODES")
}

/// Kill switch for the dense half: `CSR_NO_EPISODE_VECTORS` set to anything
/// but empty or `0`. The channel is then exactly the lexical one.
pub fn dense_disabled() -> bool {
    std::env::var("CSR_NO_EPISODE_VECTORS").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Whether the episode channel runs: not switched off and the table holds rows.
pub fn channel_active(storage: &Storage) -> bool {
    !disabled()
        && storage
            .with_connection(|conn| Ok(has_episodes(conn)))
            .unwrap_or(false)
}

/// Episode FTS hits for `query`, best bm25 first, at most `limit`. Episodes
/// use the same sanitizer as chunks and OR every surviving word. `family`
/// restricts to those projects.
pub fn episode_hits(
    conn: &Connection,
    query: &str,
    limit: usize,
    family: Option<&[&str]>,
) -> rusqlite::Result<Vec<EpisodeHit>> {
    let Some(expr) = crate::storage::queries::fts5_match_expr(query) else {
        return Ok(Vec::new());
    };
    let mut params: Vec<Value> = vec![Value::Text(expr)];
    let scope = match family {
        Some(projects) if !projects.is_empty() => {
            let marks = vec!["?"; projects.len()].join(",");
            params.extend(projects.iter().map(|p| Value::Text((*p).to_string())));
            format!("AND e.project_name IN ({marks})")
        }
        _ => String::new(),
    };
    params.push(Value::Integer(limit as i64));
    let sql = format!(
        "SELECT e.id, e.conversation_id, e.project_name, e.timestamp, e.text, e.echo_class
         FROM episodes e
         JOIN episodes_fts f ON f.rowid = e.rowid
         WHERE episodes_fts MATCH ? {scope}
         ORDER BY f.rank, e.id
         LIMIT ?"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params), hit_of_row)?;
    rows.collect()
}

fn hit_of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EpisodeHit> {
    Ok(EpisodeHit {
        id: row.get(0)?,
        session: row.get(1)?,
        project: row.get(2)?,
        timestamp: row.get(3)?,
        text: row.get(4)?,
        echo_class: row.get::<_, i64>(5)?.clamp(0, 2) as u8,
    })
}

/// The episodes named by `ids` that pass the same project-family scope as
/// [`episode_hits`], in no particular order. An id with no live episode (a
/// stale vector) is simply absent.
pub fn episodes_by_id(
    conn: &Connection,
    ids: &[String],
    family: Option<&[&str]>,
) -> rusqlite::Result<Vec<EpisodeHit>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut params: Vec<Value> = ids.iter().map(|i| Value::Text(i.clone())).collect();
    let marks = vec!["?"; ids.len()].join(",");
    let scope = match family {
        Some(projects) if !projects.is_empty() => {
            let pm = vec!["?"; projects.len()].join(",");
            params.extend(projects.iter().map(|p| Value::Text((*p).to_string())));
            format!("AND e.project_name IN ({pm})")
        }
        _ => String::new(),
    };
    let sql = format!(
        "SELECT e.id, e.conversation_id, e.project_name, e.timestamp, e.text, e.echo_class
         FROM episodes e
         WHERE e.id IN ({marks}) {scope}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params), hit_of_row)?;
    rows.collect()
}

// ------------------------------------------------------------ dense half

static EMBEDDER: OnceLock<Result<OnnxEmbedder, String>> = OnceLock::new();
type CachedGeneration = Option<(PathBuf, GenManifest, Arc<Generation>)>;
static GENERATION: Mutex<CachedGeneration> = Mutex::new(None);
static LAST_REPORT: Mutex<Option<String>> = Mutex::new(None);

/// One stderr line per distinct state of the dense half per process. Never
/// stdout: that is the JSON-RPC channel.
fn report(line: String) {
    let mut last = LAST_REPORT.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_deref() != Some(line.as_str()) {
        eprintln!("{line}");
        *last = Some(line);
    }
}

fn report_off(reason: &str) {
    report(format!("episode-vectors: off ({reason})"));
}

/// `<db parent>/index-v3`, from the open connection's main database file.
fn index_dir_of(storage: &Storage) -> Option<PathBuf> {
    let file: String = storage
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT file FROM pragma_database_list WHERE name = 'main'",
                [],
                |row| row.get::<_, String>(0),
            )?)
        })
        .ok()?;
    let db = PathBuf::from(file);
    db.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join("index-v3"))
}

/// The generation the watermark names, opened once per manifest.
fn cached_generation(index_dir: PathBuf, manifest: GenManifest) -> Result<Arc<Generation>, String> {
    let mut slot = GENERATION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((dir, cached, generation)) = slot.as_ref() {
        if *dir == index_dir && *cached == manifest {
            return Ok(Arc::clone(generation));
        }
    }
    let generation = Arc::new(
        crate::index_gen::open_episode_generation(&index_dir, &manifest)
            .map_err(|e| format!("open episode generation: {e:#}"))?,
    );
    *slot = Some((index_dir, manifest, Arc::clone(&generation)));
    Ok(generation)
}

/// The Granite fp32 embedder, loaded once per process.
fn embedder() -> Result<&'static OnnxEmbedder, String> {
    EMBEDDER
        .get_or_init(|| {
            let dir = crate::eval::embed_sample::default_model_root().join(MODEL_DIR);
            if !dir.join(MODEL_FILE).is_file() {
                return Err(format!(
                    "model file missing: {}",
                    dir.join(MODEL_FILE).display()
                ));
            }
            OnnxEmbedder::load(&dir, MODEL_FILE, 0).map_err(|e| format!("model load: {e:#}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Ids of the [`DENSE_POOL`] nearest episodes to `query`, best first. `Err`
/// carries the reason the dense half is off; the caller fails open.
fn dense_ids(storage: &Storage, query: &str) -> Result<Vec<String>, String> {
    let manifest = crate::index_gen::read_episode_watermark(storage)
        .map_err(|e| format!("episode watermark unreadable: {e:#}"))?
        .ok_or_else(|| "no episode watermark".to_string())?;
    let index_dir = index_dir_of(storage).ok_or_else(|| "no index dir".to_string())?;
    let generation = cached_generation(index_dir, manifest)?;
    let embedder = embedder()?;
    let mut vectors = embedder
        .embed(&[query], Kind::Query)
        .map_err(|e| format!("embed failed: {e:#}"))?;
    let vector = vectors
        .pop()
        .ok_or_else(|| "embed returned no vector".to_string())?;
    let manifest = generation.manifest();
    report(format!(
        "episode-vectors: generation={} count={}",
        manifest.generation, manifest.count
    ));
    Ok(generation
        .search(&vector, DENSE_POOL)
        .into_iter()
        .map(|(id, _)| id)
        .collect())
}

/// RRF (k=60) of the lexical list and the dense list into one hit list, at
/// most [`EPISODE_POOL`] long. A dense id with no hit (out of scope or stale)
/// is already gone from `dense`; every id keeps the hit it was fetched as.
fn merge_lists(lexical: Vec<EpisodeHit>, dense: Vec<EpisodeHit>) -> Vec<EpisodeHit> {
    if dense.is_empty() {
        return lexical;
    }
    let lexical_ids: Vec<String> = lexical.iter().map(|h| h.id.clone()).collect();
    let dense_ids: Vec<String> = dense.iter().map(|h| h.id.clone()).collect();
    let mut by_id: HashMap<String, EpisodeHit> = HashMap::new();
    for hit in lexical.into_iter().chain(dense) {
        by_id.entry(hit.id.clone()).or_insert(hit);
    }
    fuse_rrf_weighted(&[(&lexical_ids, 1.0), (&dense_ids, 1.0)], RRF_K)
        .into_iter()
        .take(EPISODE_POOL)
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

/// The episode channel for a query: `None` when it is off (kill switch or an
/// empty table), else the top [`EPISODE_POOL`] hits, which may be none. A
/// failing query reads as no hits. The list is the bm25 hits merged by RRF with
/// the dense neighbours of the query, unless the dense half is off (kill switch
/// or any failure), where it is the bm25 list alone.
pub fn gather(storage: &Storage, query: &str, family: Option<&[&str]>) -> Option<Vec<EpisodeHit>> {
    gather_with(storage, query, family, dense_ids)
}

fn gather_with(
    storage: &Storage,
    query: &str,
    family: Option<&[&str]>,
    dense: impl FnOnce(&Storage, &str) -> Result<Vec<String>, String>,
) -> Option<Vec<EpisodeHit>> {
    if !channel_active(storage) {
        return None;
    }
    let lexical = storage
        .with_connection(|conn| Ok(episode_hits(conn, query, EPISODE_POOL, family)?))
        .unwrap_or_default();
    if dense_disabled() {
        report_off("CSR_NO_EPISODE_VECTORS=1");
        return Some(lexical);
    }
    if query.trim().is_empty() {
        return Some(lexical);
    }
    let ids = match dense(storage, query) {
        Ok(ids) => ids,
        Err(reason) => {
            report_off(&reason);
            return Some(lexical);
        }
    };
    let mut fetched: HashMap<String, EpisodeHit> = storage
        .with_connection(|conn| Ok(episodes_by_id(conn, &ids, family)?))
        .unwrap_or_default()
        .into_iter()
        .map(|h| (h.id.clone(), h))
        .collect();
    let dense_hits: Vec<EpisodeHit> = ids.iter().filter_map(|id| fetched.remove(id)).collect();
    Some(merge_lists(lexical, dense_hits))
}

/// An episode's text under the preview cap, cut on a character boundary.
pub fn excerpt(text: &str) -> String {
    let cap = crate::format::PREVIEW_CHARS;
    if text.chars().count() <= cap {
        return text.to_string();
    }
    let cut: String = text.chars().take(cap).collect();
    format!("{cut}...")
}

/// Session-level fusion over units (chunks and episodes alike): each channel
/// ranks a session by its best unit, the session scores the weighted sum of
/// those per-channel maxima, and a session is represented by its unit with
/// the best fused unit score. `class_of` is the standing of a unit: only a
/// session's lowest-class units count, so an echo cannot lift a session.
pub fn fuse_units(
    channels: &[(&[String], f64)],
    session_of: impl Fn(&str) -> String,
    class_of: impl Fn(&str) -> u8,
    k: usize,
) -> Vec<String> {
    collapse_to_sessions_by(channels, session_of, class_of, k)
}

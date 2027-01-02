//! `csr-engine bench --probe`: the known-answer retrieval scorecard (side B).
//!
//! Opens the live database read-only, loads the persisted HNSW cache without
//! writing it, and sends the 12 probes (plus optional audit queries) through
//! the same function the `csr_reflect_on_past` MCP tool calls. No import, no
//! watcher, no rebuild, no persist.
//!
//! Judge rule (identical to the A-side Python client):
//!   a block runs from each `<r rank="N">` to the next `<r rank=` or the closing
//!   notices; a block is a HIT when at least one `must` regex matches it and no
//!   `must_not` regex matches it; hit_rank is the smallest N <= limit whose
//!   block is a hit. rank1 counts probes with hit_rank 1; mrr5 is the mean of
//!   1/hit_rank over all probes (0 when there is no hit).

use anyhow::{anyhow, bail, Context, Result};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

use crate::embeddings::EmbeddingEngine;
use crate::format::page_order;
use crate::search::SearchEngine;
use crate::storage::Storage;

const DEFAULT_PROBES: &str = include_str!("../../benches/probe/probes.json");
const PROBES_SCHEMA: &str = "csr-probes/1";
const SCORECARD_SCHEMA: &str = "csr-probe-scorecard/1";
const WARMUP_QUERY: &str = "throwaway warm-up query for the probe client";
/// The MCP default for `min_score` (src/mcp/mod.rs, csr_reflect_on_past).
const MCP_MIN_SCORE: f32 = 0.3;
/// Generous lock budget: a daemon publishing the index must not make the
/// probe fall back to a rebuild.
const INDEX_LOAD_BUDGET: Duration = Duration::from_secs(60);

/// Inputs of one probe run.
pub struct ProbeConfig {
    pub db_path: PathBuf,
    pub probes: Option<PathBuf>,
    pub audit: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub dump: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct ProbeFile {
    schema: String,
    limit: usize,
    probes: Vec<ProbeSpec>,
}

#[derive(Debug, Deserialize)]
struct ProbeSpec {
    id: u32,
    query: String,
    must: Vec<String>,
    #[serde(default)]
    must_not: Vec<String>,
    /// Sessions (conversation ids) that hold the answer. Optional: a probe
    /// without it has no session-level column.
    #[serde(default)]
    expect_sessions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AuditFile {
    queries: Vec<String>,
}

struct CompiledProbe {
    id: u32,
    query: String,
    must: Vec<Regex>,
    must_not: Vec<Regex>,
    expect_sessions: Vec<String>,
}

fn compile(patterns: &[String]) -> Result<Vec<Regex>> {
    patterns
        .iter()
        .map(|p| {
            RegexBuilder::new(p)
                .case_insensitive(true)
                .build()
                .with_context(|| format!("bad probe regex {p:?}"))
        })
        .collect()
}

fn load_probes(text: &str) -> Result<(usize, Vec<CompiledProbe>)> {
    let file: ProbeFile = serde_json::from_str(text).context("parse probes json")?;
    if file.schema != PROBES_SCHEMA {
        bail!(
            "unexpected probes schema {:?}, expected {PROBES_SCHEMA}",
            file.schema
        );
    }
    let mut probes = file
        .probes
        .into_iter()
        .map(|p| {
            Ok(CompiledProbe {
                id: p.id,
                query: p.query,
                must: compile(&p.must)?,
                must_not: compile(&p.must_not)?,
                expect_sessions: p.expect_sessions,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    probes.sort_by_key(|p| p.id);
    Ok((file.limit, probes))
}

/// `(rank, block text)` for every top-level `<r rank="N">` block in the response.
///
/// A result excerpt can echo an earlier CSR response, so `<r rank=` tags also
/// occur as text inside a block. Those are not boundaries. The top-level
/// blocks are the ones `<summary count="N">` announces: walk ranks N..1 and
/// take, for each rank, its last tag that lies before the start already
/// chosen for rank k+1. Without a summary, N is the highest rank seen.
fn split_blocks(text: &str) -> Vec<(usize, &str)> {
    let marker = Regex::new(r#"<r rank="(\d+)""#).expect("static regex");
    let found: Vec<(usize, usize)> = marker
        .captures_iter(text)
        .filter_map(|c| {
            let whole = c.get(0)?;
            let n = c.get(1)?.as_str().parse::<usize>().ok()?;
            Some((n, whole.start()))
        })
        .collect();
    let Some(max_rank) = found.iter().map(|(n, _)| *n).max() else {
        return Vec::new();
    };
    let top = summary_count(text).map_or(max_rank, |c| c.min(max_rank));
    // Closing notices quote the query and rank 1: they are no row's text.
    let rows_end = page_order::closing_summary(text).unwrap_or(text.len());
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut limit = text.len() + 1;
    for k in (1..=top).rev() {
        if let Some(pos) = found
            .iter()
            .filter(|(n, pos)| *n == k && *pos < limit)
            .map(|(_, pos)| *pos)
            .next_back()
        {
            limit = pos;
            starts.push((k, pos));
        }
    }
    starts.reverse();
    starts
        .iter()
        .enumerate()
        .map(|(i, (n, start))| {
            let end = starts.get(i + 1).map_or(rows_end, |next| next.1);
            (*n, &text[*start..end])
        })
        .collect()
}

/// The `count` of the page's own `<summary count="N"`: the one that closes a
/// page, else the first, which a header-first page writes before any result.
fn summary_count(text: &str) -> Option<usize> {
    let marker = Regex::new(r#"<summary count="(\d+)""#).expect("static regex");
    let from = page_order::closing_summary(text).unwrap_or(0);
    marker
        .captures(&text[from..])?
        .get(1)?
        .as_str()
        .parse()
        .ok()
}

/// The session a result block belongs to: its `session` attribute, else its
/// `<cid>` (the conversation id, which is the session when no episode channel
/// ran).
fn block_session(block: &str) -> Option<String> {
    let head = block.split('>').next().unwrap_or("");
    if let Some(pos) = head.find("session=\"") {
        let rest = &head[pos + "session=\"".len()..];
        return rest.split('"').next().map(str::to_string);
    }
    tag_text(block, "cid")
}

/// The text of `<tag>` in a result block. The renderer writes `cid`/`id`
/// after the excerpt, and an excerpt may echo another response that carries
/// its own `<cid>`/`<id>`, so read only what follows the last `</excerpt>`.
fn tag_text(block: &str, tag: &str) -> Option<String> {
    let tail = block
        .rfind("</excerpt>")
        .map_or(block, |at| &block[at + "</excerpt>".len()..]);
    let open = format!("<{tag}>");
    let start = tail.find(&open)? + open.len();
    let end = tail[start..].find(&format!("</{tag}>"))?;
    Some(tail[start..start + end].to_string())
}

fn block_eid(block: &str) -> Option<String> {
    let head = block.split('>').next().unwrap_or("");
    let pos = head.find("eid=\"")?;
    head[pos + "eid=\"".len()..]
        .split('"')
        .next()
        .map(str::to_string)
}

/// Smallest block rank (<= `limit`) whose session is in `expect`; `None` when
/// `expect` is empty or no block matches.
pub fn session_hit_rank(text: &str, expect: &[String], limit: usize) -> Option<usize> {
    if expect.is_empty() {
        return None;
    }
    split_blocks(text)
        .into_iter()
        .filter(|(n, _)| *n <= limit)
        .find(|(_, block)| block_session(block).is_some_and(|s| expect.contains(&s)))
        .map(|(n, _)| n)
}

/// Per-block shown identity for the ndjson dump.
fn dump_blocks(text: &str) -> Vec<Value> {
    split_blocks(text)
        .into_iter()
        .map(|(n, block)| {
            json!({
                "rank": n,
                "cid": tag_text(block, "cid"),
                "id": tag_text(block, "id"),
                "eid": block_eid(block),
                "session": block_session(block),
            })
        })
        .collect()
}

fn is_hit(block: &str, must: &[Regex], must_not: &[Regex]) -> bool {
    must.iter().any(|r| r.is_match(block)) && !must_not.iter().any(|r| r.is_match(block))
}

/// The smallest rank `<= limit` whose block is a hit, if any.
pub fn judge(
    response_xml: &str,
    must: &[Regex],
    must_not: &[Regex],
    limit: usize,
) -> Option<usize> {
    split_blocks(response_xml)
        .into_iter()
        .filter(|(n, block)| *n <= limit && is_hit(block, must, must_not))
        .map(|(n, _)| n)
        .min()
}

/// Nearest-rank percentile of an ascending-sorted slice; `p` is 0..=100.
/// Empty input gives 0.0.
pub fn nearest_rank_percentile(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted_ms.len() as f64).ceil() as usize;
    sorted_ms[rank.max(1).min(sorted_ms.len()) - 1]
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn pct_json(values: &[f64], p: f64) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    json!(round3(nearest_rank_percentile(&sorted, p)))
}

/// `(rank1 count, ids with hit_rank 1, mrr)` over `(id, hit_rank)` pairs.
fn summarize(ranks: &[(u32, Option<usize>)]) -> (usize, Vec<u32>, f64) {
    let ids: Vec<u32> = ranks
        .iter()
        .filter(|(_, r)| *r == Some(1))
        .map(|(id, _)| *id)
        .collect();
    let mrr = if ranks.is_empty() {
        0.0
    } else {
        ranks
            .iter()
            .map(|(_, r)| r.map_or(0.0, |n| 1.0 / n as f64))
            .sum::<f64>()
            / ranks.len() as f64
    };
    (ids.len(), ids, (mrr * 1e6).round() / 1e6)
}

fn rank1_block(text: &str) -> Option<&str> {
    split_blocks(text)
        .into_iter()
        .find(|(n, _)| *n == 1)
        .map(|(_, b)| b)
}

/// First 12 hex of the sha256 of the rank-1 block; None without a block.
fn top1_fingerprint(text: &str) -> Option<String> {
    let block = rank1_block(text)?;
    Some(hex(&Sha256::digest(block.as_bytes()))[..12].to_string())
}

fn rank1_score(text: &str) -> Option<f64> {
    let block = rank1_block(text)?;
    let open = block.find("<s")?;
    let rest = &block[open..];
    let gt = rest.find('>')?;
    let rest = &rest[gt + 1..];
    let end = rest.find("</s>")?;
    let body = &rest[..end];
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    body.parse().ok()
}

struct ProbeRow {
    id: u32,
    hit_rank: Option<usize>,
    /// `Some` only for a probe that carries `expect_sessions`.
    session_scored: bool,
    session_hit_rank: Option<usize>,
    rank1_score: Option<f64>,
    /// The chunk id (`<id>`) shown at rank 1.
    rank1_id: Option<String>,
    wall_ms: f64,
}

struct AuditRow {
    wall_ms: f64,
    fingerprint: Option<String>,
    /// First 12 hex of the sha256 of the query text: the key `probe_ab
    /// compare` aligns two scorecards on (never the position).
    query_key: String,
    /// The chunk id (`<id>`) shown at rank 1.
    top1_id: Option<String>,
}

/// First 12 hex of the sha256 of a query, the alignment key of an audit row.
fn query_key(query: &str) -> String {
    hex(&Sha256::digest(query.as_bytes()))[..12].to_string()
}

/// The chunk id shown in the rank-1 block.
fn top1_id(text: &str) -> Option<String> {
    tag_text(rank1_block(text)?, "id")
}

struct CardInputs<'a> {
    binary_path: String,
    binary_sha256: String,
    git_sha: &'a str,
    git_dirty: &'a str,
    db_path: String,
    chunk_count: usize,
    index_chunk_count: usize,
    started_at: String,
    limit: usize,
    cold_start_ms: f64,
    peak_rss_bytes: u64,
    errors: usize,
    probes: &'a [ProbeRow],
    audit: Option<&'a [AuditRow]>,
}

fn build_scorecard(i: &CardInputs) -> Value {
    let ranks: Vec<(u32, Option<usize>)> = i.probes.iter().map(|p| (p.id, p.hit_rank)).collect();
    let (rank1, rank1_ids, mrr5) = summarize(&ranks);
    let session_ranks: Vec<(u32, Option<usize>)> = i
        .probes
        .iter()
        .filter(|p| p.session_scored)
        .map(|p| (p.id, p.session_hit_rank))
        .collect();
    let (session_rank1, session_rank1_ids, session_mrr5) = summarize(&session_ranks);
    let per_probe: Vec<Value> = i
        .probes
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "hit_rank": p.hit_rank,
                "session_hit_rank": p.session_hit_rank,
                "rank1_score": p.rank1_score,
                "rank1_id": p.rank1_id,
                "wall_ms": round3(p.wall_ms),
            })
        })
        .collect();
    let mut walls: Vec<f64> = i.probes.iter().map(|p| p.wall_ms).collect();
    let audit = i.audit.map(|rows| {
        let aw: Vec<f64> = rows.iter().map(|r| r.wall_ms).collect();
        walls.extend(&aw);
        json!({
            "n": rows.len(),
            "empty": rows.iter().filter(|r| r.fingerprint.is_none()).count(),
            "p50_ms": pct_json(&aw, 50.0),
            "p95_ms": pct_json(&aw, 95.0),
            "top1_fp": rows.iter().map(|r| r.fingerprint.clone()).collect::<Vec<_>>(),
            "query_keys": rows.iter().map(|r| r.query_key.clone()).collect::<Vec<_>>(),
            "top1_ids": rows.iter().map(|r| r.top1_id.clone()).collect::<Vec<_>>(),
        })
    });
    json!({
        "schema": SCORECARD_SCHEMA,
        "side": "B",
        "binary": {
            "path": i.binary_path,
            "version": format!("csr-engine {}", env!("CARGO_PKG_VERSION")),
            "sha256": i.binary_sha256,
            "git_sha": i.git_sha,
            "git_dirty": i.git_dirty,
        },
        "db": {
            "path": i.db_path,
            "chunk_count": i.chunk_count,
            "index_chunk_count": i.index_chunk_count,
        },
        "started_at": i.started_at,
        "limit": i.limit,
        "cold_start_ms": round3(i.cold_start_ms),
        "peak_rss_bytes": i.peak_rss_bytes,
        "errors": i.errors,
        "probes": {
            "n": i.probes.len(),
            "rank1": rank1,
            "rank1_ids": rank1_ids,
            "mrr5": mrr5,
            "session_n": session_ranks.len(),
            "session_rank1": session_rank1,
            "session_rank1_ids": session_rank1_ids,
            "session_mrr5": session_mrr5,
            "per_probe": per_probe,
        },
        "audit": audit,
        "latency": {
            "n": walls.len(),
            "p50_ms": pct_json(&walls, 50.0),
            "p95_ms": pct_json(&walls, 95.0),
        },
        "cross_encoder": cross_encoder_json(
            crate::search::cross_encoder::RetrievalPolicy::from_env(),
            crate::search::cross_encoder::ce_stats(),
        ),
    })
}

/// Which label bands this process reads, and why: `tuned` when the loaded
/// ONNX bytes hash to a [`crate::format::CE_TUNED_BANDS`] entry.
fn ce_bands_json() -> Value {
    let bands = crate::format::CeBands::active();
    json!({
        "set": if *bands == crate::format::CeBands::SHIPPED { "shipped" } else { "tuned" },
        "gap_high": bands.gap_high,
        "gap_good": bands.gap_good,
        "gap_tie": bands.gap_tie,
        "spread_high": bands.spread_high,
        "spread_good": bands.spread_good,
        "spread_partial": bands.spread_partial,
    })
}

/// The `cross_encoder` block of the run JSON: the retrieval policy in force
/// and the process-wide cross-encoder counters at the time the card is built.
fn cross_encoder_json(
    policy: crate::search::cross_encoder::RetrievalPolicy,
    stats: crate::search::cross_encoder::CeStats,
) -> Value {
    let policy = match policy {
        crate::search::cross_encoder::RetrievalPolicy::Legacy => "legacy",
        crate::search::cross_encoder::RetrievalPolicy::CrossEncoder => "cross_encoder",
    };
    json!({
        "policy": policy,
        "loaded": stats.loaded,
        "model_source": crate::search::cross_encoder::ModelSource::from_env().label(),
        "bands": ce_bands_json(),
        "calls": stats.calls,
        "pairs": stats.pairs,
        "total_ms": stats.total_ms,
    })
}

/// Kernel resource counters for this process, across all its threads.
#[cfg(unix)]
pub(crate) fn process_usage() -> std::io::Result<libc::rusage> {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage receives writable, correctly aligned storage and
    // initializes the entire rusage structure on success.
    unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(usage.assume_init())
    }
}

/// Peak resident set size of this process in bytes.
fn peak_rss_bytes() -> u64 {
    #[cfg(unix)]
    {
        let Ok(usage) = process_usage() else { return 0 };
        let raw = usage.ru_maxrss.max(0) as u64;
        // macOS reports bytes, Linux kilobytes.
        if cfg!(target_os = "macos") {
            raw
        } else {
            raw * 1024
        }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_of_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// One call through the MCP search function. An error is returned to the
/// caller as text so a single failing query never aborts the run.
async fn call(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    limit: usize,
) -> (String, f64, Option<String>) {
    let t = Instant::now();
    let result = crate::mcp::tools::reflect_on_past(
        storage,
        embeddings,
        search,
        query,
        limit,
        MCP_MIN_SCORE,
        None,
    )
    .await;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    finish_call(result, ms)
}

/// Redact the response (or error text) before anything splits, scores or
/// dumps it: stored chunks written before a key pattern existed still hold
/// their keys.
fn finish_call(result: Result<String>, ms: f64) -> (String, f64, Option<String>) {
    match result {
        Ok(text) => (redact_response(text), ms, None),
        Err(e) => (String::new(), ms, Some(redact_response(format!("{e:#}")))),
    }
}

fn redact_response(text: String) -> String {
    match crate::redact::redact_secrets(&text) {
        std::borrow::Cow::Owned(redacted) => redacted,
        std::borrow::Cow::Borrowed(_) => text,
    }
}

fn dump_line(
    dump: &mut Option<std::io::BufWriter<std::fs::File>>,
    kind: &str,
    key: (&str, u64),
    wall_ms: f64,
    response: &str,
    error: Option<&str>,
) -> Result<()> {
    if let Some(w) = dump.as_mut() {
        let response = &*crate::redact::redact_secrets(response);
        let mut line = json!({
            "kind": kind,
            "wall_ms": round3(wall_ms),
            "response": response,
            "blocks": dump_blocks(response),
        });
        line[key.0] = json!(key.1);
        if let Some(e) = error {
            line["error"] = json!(e);
        }
        writeln!(w, "{line}")?;
    }
    Ok(())
}

/// Re-score a stored `--dump` ndjson with the current splitter and judge, so
/// a fixed scorer can restate a number without re-running the retrieval that
/// produced the responses. Reads each `kind: "probe"` record's `response`.
pub fn rescore_dump(dump_ndjson: &str, probes_json: &str) -> Result<Value> {
    let (limit, probes) = load_probes(probes_json)?;
    let mut responses: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    for line in dump_ndjson.lines().filter(|l| !l.trim().is_empty()) {
        let rec: Value = serde_json::from_str(line).context("parse dump line")?;
        if rec["kind"] != "probe" {
            continue;
        }
        let id = rec["id"].as_u64().context("probe record without id")? as u32;
        let text = rec["response"].as_str().unwrap_or_default().to_string();
        responses.insert(id, text);
    }
    let mut ranks = Vec::with_capacity(probes.len());
    let mut per_probe = Vec::with_capacity(probes.len());
    for p in &probes {
        let text = responses
            .get(&p.id)
            .ok_or_else(|| anyhow!("dump has no response for probe {}", p.id))?;
        let hit_rank = judge(text, &p.must, &p.must_not, limit);
        ranks.push((p.id, hit_rank));
        per_probe.push(json!({
            "id": p.id,
            "hit_rank": hit_rank,
            "session_hit_rank": session_hit_rank(text, &p.expect_sessions, limit),
            "rank1_id": top1_id(text),
            "blocks": split_blocks(text).len(),
        }));
    }
    let (rank1, rank1_ids, mrr5) = summarize(&ranks);
    Ok(json!({
        "rank1": rank1,
        "rank1_ids": rank1_ids,
        "mrr5": mrr5,
        "per_probe": per_probe,
    }))
}

/// Run the probe suite against the live database and return the scorecard.
pub async fn run_probe(cfg: ProbeConfig) -> Result<Value> {
    let t_start = Instant::now();
    let started_at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let probes_text = match &cfg.probes {
        Some(path) => std::fs::read_to_string(path)
            .with_context(|| format!("read probes {}", path.display()))?,
        None => DEFAULT_PROBES.to_string(),
    };
    let (limit, probes) = load_probes(&probes_text)?;
    let audit_queries = match &cfg.audit {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read audit {}", path.display()))?;
            let file: AuditFile = serde_json::from_str(&text).context("parse audit json")?;
            Some(file.queries)
        }
        None => None,
    };

    let db_dir = cfg
        .db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let storage = Arc::new(
        Storage::open_read_only(&cfg.db_path)
            .with_context(|| format!("open {} read-only", cfg.db_path.display()))?,
    );
    let chunk_count = storage.count_chunk_embeddings()?;
    let reflection_count = storage.count_reflection_embeddings()?;
    let embeddings = Arc::new(EmbeddingEngine::new()?.with_probe_dir(&db_dir));
    embeddings.warm()?;

    let index_dir = db_dir.join("index-v3");
    let engine = SearchEngine::load_from_disk_with_budget(
        &index_dir,
        chunk_count,
        reflection_count,
        INDEX_LOAD_BUDGET,
    )?
    .ok_or_else(|| {
        anyhow!(
            "no usable HNSW cache in {}; refusing to rebuild (read-only probe)",
            index_dir.display()
        )
    })?;
    let index_chunk_count = engine.chunk_count();
    let search = Arc::new(RwLock::new(engine));

    // One throwaway query so first-touch costs stay out of the timed calls.
    let _ = call(&storage, &embeddings, &search, WARMUP_QUERY, limit).await;
    let cold_start_ms = t_start.elapsed().as_secs_f64() * 1000.0;

    let mut dump = match &cfg.dump {
        Some(path) => Some(std::io::BufWriter::new(
            std::fs::File::create(path).with_context(|| format!("create {}", path.display()))?,
        )),
        None => None,
    };

    let mut errors = 0usize;
    let mut probe_rows = Vec::with_capacity(probes.len());
    for p in &probes {
        let (text, ms, err) = call(&storage, &embeddings, &search, &p.query, limit).await;
        if let Some(e) = &err {
            errors += 1;
            eprintln!("probe {} failed: {e}", p.id);
        }
        dump_line(
            &mut dump,
            "probe",
            ("id", p.id.into()),
            ms,
            &text,
            err.as_deref(),
        )?;
        probe_rows.push(ProbeRow {
            id: p.id,
            hit_rank: judge(&text, &p.must, &p.must_not, limit),
            session_scored: !p.expect_sessions.is_empty(),
            session_hit_rank: session_hit_rank(&text, &p.expect_sessions, limit),
            rank1_score: rank1_score(&text),
            rank1_id: top1_id(&text),
            wall_ms: ms,
        });
    }

    let audit_rows = match &audit_queries {
        Some(queries) => {
            let mut rows = Vec::with_capacity(queries.len());
            for (idx, q) in queries.iter().enumerate() {
                let (text, ms, err) = call(&storage, &embeddings, &search, q, limit).await;
                if let Some(e) = &err {
                    errors += 1;
                    eprintln!("audit query {idx} failed: {e}");
                }
                dump_line(
                    &mut dump,
                    "audit",
                    ("idx", idx as u64),
                    ms,
                    &text,
                    err.as_deref(),
                )?;
                rows.push(AuditRow {
                    wall_ms: ms,
                    fingerprint: top1_fingerprint(&text),
                    query_key: query_key(q),
                    top1_id: top1_id(&text),
                });
            }
            Some(rows)
        }
        None => None,
    };
    if let Some(w) = dump.as_mut() {
        w.flush()?;
    }

    let exe = std::env::current_exe().context("locate own binary")?;
    let card = build_scorecard(&CardInputs {
        binary_path: exe.display().to_string(),
        binary_sha256: sha256_of_file(&exe)?,
        git_sha: env!("CSR_BUILD_GIT_SHA"),
        git_dirty: env!("CSR_BUILD_GIT_DIRTY"),
        db_path: cfg.db_path.display().to_string(),
        chunk_count,
        index_chunk_count,
        started_at,
        limit,
        cold_start_ms,
        peak_rss_bytes: peak_rss_bytes(),
        errors,
        probes: &probe_rows,
        audit: audit_rows.as_deref(),
    });

    if let Some(path) = &cfg.out {
        let mut text = serde_json::to_string_pretty(&card)?;
        text.push('\n');
        std::fs::write(path, text).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1b_secret_probe_response_redacted() {
        let key = format!("phx_{}", "C".repeat(43));
        let response =
            format!(r#"<search><r rank="1"><s>0.61</s>the key is {key} here</r></search>"#);
        // What `call` hands back: redacted before it is split, scored or dumped.
        let (text, _, err) = finish_call(Ok(response.clone()), 1.0);
        assert!(err.is_none());
        assert!(!text.contains(&key), "{text}");
        assert!(text.contains("[secret redacted: posthog_key]"), "{text}");
        assert!(text.contains(r#"<r rank="1">"#), "block structure survives");
        let (_, _, err) = finish_call(Err(anyhow::anyhow!("failed near {key}")), 1.0);
        assert!(!err.unwrap().contains(&key));

        // The dump writer redacts too, so no caller can write a raw key.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dump.ndjson");
        let mut dump = Some(std::io::BufWriter::new(
            std::fs::File::create(&path).unwrap(),
        ));
        dump_line(&mut dump, "probe", ("id", 1), 1.0, &response, None).unwrap();
        drop(dump);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains(&key));
        assert!(written.contains("[secret redacted: posthog_key]"));
    }
}

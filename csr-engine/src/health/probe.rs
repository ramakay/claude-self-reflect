//! The known-item recall probe: a frozen sample of the user's own earlier
//! messages, each turned into a short deterministic query, searched through
//! the production pipeline. A case is a hit when its conversation (or its
//! proven parent) is in the first five results.
//!
//! The probe never writes anything but diagnostic `meta` (see `health`), and
//! the source chunks stay in the retrieval index: only the query/label pairs
//! are held out.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::RwLock;

use super::{
    HealthSnapshot, MissCause, ProbeCase, ProbeGrade, ProbeMiss, ProbeReport, ProbeSample,
};
use crate::import::ConversationChunk;
use crate::provenance::Speaker;
use crate::search::SearchEngine;
use crate::storage::{queries, Storage};
use std::sync::Arc;

/// Cases kept in a frozen sample.
pub const SAMPLE_MAX: usize = 20;
/// Fewer valid cases than this abstains; enrollment stays provisional.
pub const SAMPLE_MIN: usize = 10;
/// Words in a generated query, at most.
pub const QUERY_MAX_WORDS: usize = 12;
/// Result positions that count toward a hit.
pub const TOP_K: usize = 5;
/// Sample format version. 2: a known item is unique, its query found in one
/// conversation family only. A version-1 sample is replaced once.
pub const SAMPLE_VERSION: u32 = 2;

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "have", "has", "had", "are", "was",
    "were", "not", "but", "you", "your", "our", "they", "their", "then", "than", "into", "about",
    "can", "could", "should", "would", "will",
];

/// Where the probe sends a query. Production runs the real recall pipeline
/// (`mcp::tools`); tests may substitute canned pages.
#[async_trait::async_trait]
// async_trait marks each boxed-future method `#[must_use]`; clippy 1.99 flags that as doubled.
#[allow(clippy::double_must_use)]
pub trait ProbeBackend: Send + Sync {
    /// The conversation ids of the final result page, in result order.
    async fn final_page(&self, query: &str) -> Result<Vec<String>>;
}

/// The production backend: local query embedding, the shared intent
/// resolution, then the production recall pipeline with telemetry off.
pub struct EngineBackend {
    pub storage: Arc<Storage>,
    pub embeddings: Arc<crate::embeddings::EmbeddingEngine>,
    pub search: Arc<RwLock<SearchEngine>>,
    /// Repeated text on the pages this backend served (`eval --full` prints it).
    pub pages: std::sync::Mutex<super::page_repeats::PageRepeats>,
}

#[async_trait::async_trait]
impl ProbeBackend for EngineBackend {
    async fn final_page(&self, query: &str) -> Result<Vec<String>> {
        let page = crate::mcp::tools::reflect_for_health_probe(
            &self.storage,
            &self.embeddings,
            &self.search,
            query,
        )
        .await?;
        self.pages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add_page(&page);
        Ok(page
            .rows
            .into_iter()
            .map(|row| row.conversation_id)
            .collect())
    }
}

/// What `load_or_create_sample` decided.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleLoad {
    pub sample: ProbeSample,
    /// True when the sample is persisted and frozen; false while enrollment is
    /// provisional (fewer than ten cases) and nothing is stored.
    pub frozen: bool,
    /// True when this call created and persisted a new sample.
    pub created: bool,
    /// Set when an explicit refresh could not replace the sample.
    pub note: Option<String>,
}

fn content_hash(content: &str) -> String {
    blake3::hash(content.as_bytes()).to_hex().to_string()
}

fn order_key(chunk_id: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"csr-health-probe-v1\0");
    hasher.update(chunk_id.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Lowercased tokens of letters, numbers and underscore, in order, with
/// short tokens and stopwords dropped.
fn content_tokens(sentence: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, tokens: &mut Vec<String>| {
        if !current.is_empty() {
            let token = current.to_lowercase();
            if token.chars().count() >= 3 && !STOPWORDS.contains(&token.as_str()) {
                tokens.push(token);
            }
            current.clear();
        }
    };
    for ch in sentence.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            current.push(ch);
        } else {
            flush(&mut current, &mut tokens);
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

fn document_frequency(conn: &Connection, token: &str) -> Result<u64> {
    let quoted = format!("\"{}\"", token.replace('"', "\"\""));
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM chunks_fts WHERE chunks_fts MATCH ?1",
        params![quoted],
        |row| row.get(0),
    )?;
    Ok(count.max(0) as u64)
}

/// The deterministic query for a chunk's text: the highest-scoring sentence's
/// twelve rarest distinct tokens, restored to sentence order. `total_docs` is
/// the chunk count; document frequency comes from `chunks_fts` itself so its
/// own normalization applies. `None` when nothing usable remains.
pub fn query_for_chunk(
    storage: &Storage,
    content: &str,
    total_docs: u64,
) -> Result<Option<String>> {
    storage.with_connection(|conn| query_with_conn(conn, content, total_docs))
}

fn query_with_conn(conn: &Connection, content: &str, total_docs: u64) -> Result<Option<String>> {
    let mut df_cache: HashMap<String, u64> = HashMap::new();
    let mut best: Option<(f64, Vec<String>)> = None;
    for sentence in content.split(['.', '?', '!', '\n']) {
        let mut seen = HashSet::new();
        let distinct: Vec<String> = content_tokens(sentence)
            .into_iter()
            .filter(|token| seen.insert(token.clone()))
            .collect();
        if distinct.is_empty() {
            continue;
        }
        let mut scored: Vec<(usize, f64, String)> = Vec::with_capacity(distinct.len());
        for (position, token) in distinct.into_iter().enumerate() {
            let df = match df_cache.get(&token) {
                Some(df) => *df,
                None => {
                    let df = document_frequency(conn, &token)?;
                    df_cache.insert(token.clone(), df);
                    df
                }
            };
            let idf = ((total_docs as f64 + 1.0) / (df as f64 + 1.0)).ln();
            scored.push((position, idf, token));
        }
        // rarest first; ties keep first occurrence
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        scored.truncate(QUERY_MAX_WORDS);
        let score: f64 = scored.iter().map(|(_, idf, _)| idf).sum();
        let better = match &best {
            None => true,
            Some((best_score, _)) => score > *best_score, // earliest wins ties
        };
        if better {
            scored.sort_by_key(|(position, _, _)| *position);
            best = Some((score, scored.into_iter().map(|(_, _, t)| t).collect()));
        }
    }
    Ok(best
        .map(|(_, tokens)| tokens.join(" "))
        .filter(|query| !query.is_empty()))
}

/// Whether `query`, run with AND semantics through the same FTS (and the same
/// word sanitizing) the keyword route uses, matches chunks of one conversation
/// family only: the case's conversation, its sidechain parent, and its sidechain
/// children (from `chunk_provenance.source_conv_id`). A query a skill body or
/// pasted document makes true in many conversations has no single right answer,
/// so it is not a known item. Checked when a sample is made; a frozen sample is
/// not re-checked.
fn query_is_unique(
    storage: &Storage,
    conversation_id: &str,
    parent: Option<&str>,
    query: &str,
) -> Result<bool> {
    let Some(or_expr) = queries::fts5_match_expr(query) else {
        return Ok(false);
    };
    // the sanitizer quotes every word, so " OR " only ever joins words
    let and_expr = or_expr.replace(" OR ", " AND ");
    storage.with_connection(|conn| {
        let mut family: HashSet<String> = HashSet::new();
        family.insert(conversation_id.to_string());
        family.extend(parent.map(str::to_string));
        let mut children = conn.prepare(
            "SELECT DISTINCT c.conversation_id
             FROM chunk_provenance p JOIN chunks c ON c.id = p.chunk_id
             WHERE p.source_conv_id = ?1 AND c.is_sidechain = 1 AND c.conversation_id <> ?1",
        )?;
        for child in children.query_map(params![conversation_id], |row| row.get::<_, String>(0))? {
            family.insert(child?);
        }
        // a few more rows than the family has is enough to know it is not one
        let mut matches = conn.prepare(
            "SELECT DISTINCT c.conversation_id
             FROM chunks_fts f JOIN chunks c ON c.rowid = f.rowid
             WHERE chunks_fts MATCH ?1
             LIMIT ?2",
        )?;
        let limit = (family.len() + 1) as i64;
        let mut found_own = false;
        for conversation in
            matches.query_map(params![and_expr, limit], |row| row.get::<_, String>(0))?
        {
            let conversation = conversation?;
            if !family.contains(&conversation) {
                return Ok(false);
            }
            found_own |= conversation == conversation_id;
        }
        // a query the keyword route cannot even find in its own conversation
        // cannot be checked
        Ok(found_own)
    })
}

struct Candidate {
    chunk: ConversationChunk,
    is_sidechain: bool,
}

fn eligible_candidates(storage: &Storage, cutoff_at: &str) -> Result<Vec<Candidate>> {
    storage.with_connection(|conn| {
        let mut stmt = conn.prepare(
            "SELECT c.id, c.conversation_id, c.project_name, c.content, c.timestamp, c.source
             FROM chunks AS c
             JOIN chunk_provenance AS p ON p.chunk_id = c.id
             WHERE c.source IN ('conversation', 'sidechain')
               AND p.author = 'user'
               AND c.tool_result_share IS NOT NULL
               AND c.tool_result_share < 0.2
               AND length(c.content) BETWEEN 200 AND 1500
               AND julianday(c.timestamp) >= julianday(?1, '-7 days')
               AND julianday(c.timestamp) <= julianday(?1)",
        )?;
        let rows = stmt.query_map(params![cutoff_at], |row| {
            let source: String = row.get(5)?;
            Ok(Candidate {
                chunk: ConversationChunk {
                    id: row.get(0)?,
                    conversation_id: row.get(1)?,
                    project_name: row.get(2)?,
                    content: row.get(3)?,
                    timestamp: row.get(4)?,
                    message_count: 1,
                    summary: None,
                    // the SQL guarantees author 'user'
                    author: Speaker::User,
                    seq: 0,
                    is_sidechain: source == "sidechain",
                },
                is_sidechain: source == "sidechain",
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })
}

/// Select up to twenty cases from user-authored chunks of the seven days
/// before `cutoff_at`, in BLAKE3 order. Chunks with a CSR-text detector hit,
/// unknown/tool-heavy chunks and non-user authors never enter. One case per
/// conversation family and per exact content, for diversity only. A sidechain
/// case carries its proven parent from `chunk_provenance.source_conv_id`.
pub fn select_sample(storage: &Storage, cutoff_at: &str) -> Result<Vec<ProbeCase>> {
    let mut candidates = eligible_candidates(storage, cutoff_at)?;
    candidates.sort_by(|a, b| {
        order_key(&a.chunk.id)
            .cmp(&order_key(&b.chunk.id))
            .then_with(|| a.chunk.id.cmp(&b.chunk.id))
    });
    let total_docs: i64 = storage.with_connection(|conn| {
        Ok(conn.query_row("SELECT COUNT(*) FROM chunks", [], |row| row.get(0))?)
    })?;
    let total_docs = total_docs.max(0) as u64;

    let mut cases: Vec<ProbeCase> = Vec::new();
    let mut families: HashSet<String> = HashSet::new();
    let mut hashes: HashSet<String> = HashSet::new();
    for batch in candidates.chunks(64) {
        if cases.len() >= SAMPLE_MAX {
            break;
        }
        let chunks: Vec<ConversationChunk> = batch.iter().map(|c| c.chunk.clone()).collect();
        let hits = storage.csr_text_hits(&chunks);
        for candidate in batch {
            if cases.len() >= SAMPLE_MAX {
                break;
            }
            let chunk = &candidate.chunk;
            if hits.contains_key(&chunk.id) {
                continue;
            }
            let parent = if candidate.is_sidechain {
                storage
                    .parent_session_of_conversation(&chunk.conversation_id)?
                    .filter(|parent| parent != &chunk.conversation_id)
            } else {
                None
            };
            let family = parent
                .clone()
                .unwrap_or_else(|| chunk.conversation_id.clone());
            let hash = content_hash(&chunk.content);
            if families.contains(&family) || hashes.contains(&hash) {
                continue;
            }
            let Some(query) = query_for_chunk(storage, &chunk.content, total_docs)? else {
                continue;
            };
            if !query_is_unique(storage, &chunk.conversation_id, parent.as_deref(), &query)? {
                continue;
            }
            families.insert(family);
            hashes.insert(hash.clone());
            cases.push(ProbeCase {
                chunk_id: chunk.id.clone(),
                conversation_id: chunk.conversation_id.clone(),
                parent_conversation_id: parent,
                content_hash: hash,
                query,
            });
        }
    }
    Ok(cases)
}

fn new_sample(cutoff_at: &str, cases: Vec<ProbeCase>) -> ProbeSample {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"csr-health-sample-v1\0");
    hasher.update(cutoff_at.as_bytes());
    for case in &cases {
        hasher.update(case.chunk_id.as_bytes());
        hasher.update(b"\0");
    }
    let id = hasher.finalize().to_hex().to_string();
    ProbeSample {
        version: SAMPLE_VERSION,
        sample_id: format!("ps-{}", &id[..12]),
        created_at: cutoff_at.to_string(),
        cutoff_at: cutoff_at.to_string(),
        cases,
    }
}

/// The frozen sample, or a new one. With a frozen sample stored and no
/// `refresh`, the stored sample is returned untouched whatever was imported
/// since. Fewer than ten eligible cases keep enrollment provisional: nothing
/// is stored and a later run may enroll newer data. `refresh` re-runs the
/// same selection at `now`, never consulting scores or misses; it replaces the
/// sample only when it finds at least ten cases. This function does not
/// write: callers persist a `created` sample with `save_health`.
pub fn load_or_create_sample(
    storage: &Storage,
    snapshot: &HealthSnapshot,
    refresh: bool,
    now: DateTime<Utc>,
) -> Result<SampleLoad> {
    let stored_any = snapshot
        .sample
        .clone()
        .filter(|sample| sample.cases.len() >= SAMPLE_MIN);
    // A sample made under an older rule is set aside, once.
    let outdated = stored_any
        .as_ref()
        .filter(|sample| sample.version != SAMPLE_VERSION)
        .map(|sample| {
            format!(
                "replaced sample {} (format v{}): its queries could match many conversations, so \
                 it did not measure known-item recall; the new sample uses queries found in one \
                 conversation family only",
                sample.sample_id, sample.version
            )
        });
    let stored = stored_any.filter(|_| outdated.is_none());
    if let (Some(sample), false) = (&stored, refresh) {
        return Ok(SampleLoad {
            sample: sample.clone(),
            frozen: true,
            created: false,
            note: None,
        });
    }
    let cutoff_at = now.to_rfc3339();
    let cases = select_sample(storage, &cutoff_at)?;
    let found = cases.len();
    let usable = found >= SAMPLE_MIN;
    match (stored, usable) {
        (_, true) => Ok(SampleLoad {
            sample: new_sample(&cutoff_at, cases),
            frozen: true,
            created: true,
            note: outdated,
        }),
        (Some(sample), false) => Ok(SampleLoad {
            sample,
            frozen: true,
            created: false,
            note: Some(format!(
                "refresh found {found} eligible cases, fewer than {SAMPLE_MIN}; kept the existing sample"
            )),
        }),
        (None, false) => Ok(SampleLoad {
            sample: ProbeSample {
                version: SAMPLE_VERSION,
                sample_id: String::new(),
                created_at: cutoff_at.clone(),
                cutoff_at,
                cases,
            },
            frozen: false,
            created: false,
            note: outdated.map(|note| {
                format!("{note}; only {found} unique cases exist so far, so recall abstains")
            }),
        }),
    }
}

/// Integer thresholds on the cases actually evaluated.
pub fn grade_recall(hits: usize, n: usize) -> ProbeGrade {
    if n < SAMPLE_MIN {
        ProbeGrade::Abstain
    } else if 100 * hits >= 85 * n {
        ProbeGrade::Green
    } else if 100 * hits >= 70 * n {
        ProbeGrade::Amber
    } else {
        ProbeGrade::Red
    }
}

/// Why a case was missed. Never claims a ranking regression: `NotInTop5` only
/// says the conversation was absent although embedding and index entry exist.
pub fn diagnose_miss(
    storage: &Storage,
    search: &SearchEngine,
    chunk_id: &str,
) -> Result<MissCause> {
    let has_embedding: bool = storage.with_connection(|conn| {
        Ok(conn
            .query_row(
                "SELECT 1 FROM chunk_embeddings WHERE chunk_id = ?1",
                params![chunk_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    })?;
    Ok(if !has_embedding {
        MissCause::EmbeddingMissing
    } else if !search.has_chunk(chunk_id) {
        MissCause::IndexMissing
    } else {
        MissCause::NotInTop5
    })
}

/// A case is valid while its chunk exists with the content that was sampled.
/// Only "no such row" means the chunk is gone; any other read error is an
/// error, never an invalidation (it would shrink the denominator and could turn
/// a red sample into an abstention).
fn is_valid(storage: &Storage, case: &ProbeCase) -> Result<bool> {
    let content: Option<String> = storage.with_connection(|conn| {
        Ok(conn
            .query_row(
                "SELECT content FROM chunks WHERE id = ?1",
                params![case.chunk_id],
                |row| row.get(0),
            )
            .optional()?)
    })?;
    Ok(content.is_some_and(|content| content_hash(&content) == case.content_hash))
}

fn is_hit(case: &ProbeCase, page: &[String]) -> bool {
    page.iter().take(TOP_K).any(|conversation| {
        conversation == &case.conversation_id
            || case.parent_conversation_id.as_deref() == Some(conversation.as_str())
    })
}

/// Run the cases. Deleted or changed chunks are invalidated, never replaced.
/// A search or embedding failure returns an `Error` report with the full
/// denominator: it is neither a smaller `n` nor "no data". `cancel` is checked
/// before every case; a cancelled probe returns `None`, with no report.
pub async fn run_probe(
    storage: &Storage,
    search: &Arc<RwLock<SearchEngine>>,
    backend: &dyn ProbeBackend,
    sample_id: Option<&str>,
    cases: &[ProbeCase],
    now: DateTime<Utc>,
    cancel: &AtomicBool,
) -> Option<ProbeReport> {
    let at = now.to_rfc3339();
    let mut valid: Vec<&ProbeCase> = Vec::new();
    let mut invalidated = 0;
    for case in cases {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        match is_valid(storage, case) {
            Ok(true) => valid.push(case),
            Ok(false) => invalidated += 1,
            Err(error) => {
                return Some(ProbeReport {
                    at,
                    sample_id: sample_id.map(str::to_string),
                    hits: 0,
                    n: cases.len(),
                    invalidated,
                    grade: ProbeGrade::Error,
                    misses: Vec::new(),
                    error: Some(format!("revalidation failed: {error}")),
                });
            }
        }
    }
    let n = valid.len();
    let mut hits = 0;
    let mut misses = Vec::new();
    for case in valid {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        let page = match backend.final_page(&case.query).await {
            Ok(page) => page,
            Err(error) => {
                return Some(ProbeReport {
                    at,
                    sample_id: sample_id.map(str::to_string),
                    hits,
                    n,
                    invalidated,
                    grade: ProbeGrade::Error,
                    misses,
                    error: Some(format!("search failed: {error}")),
                });
            }
        };
        if is_hit(case, &page) {
            hits += 1;
            continue;
        }
        let cause = {
            let engine = search.read().await;
            diagnose_miss(storage, &engine, &case.chunk_id).unwrap_or(MissCause::NotInTop5)
        };
        misses.push(ProbeMiss {
            chunk_id: case.chunk_id.clone(),
            conversation_id: case.conversation_id.clone(),
            returned: page.into_iter().take(TOP_K).collect(),
            cause,
        });
    }
    Some(ProbeReport {
        at,
        sample_id: sample_id.map(str::to_string),
        hits,
        n,
        invalidated,
        grade: grade_recall(hits, n),
        misses,
        error: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEVER: AtomicBool = AtomicBool::new(false);
    const NOW: &str = "2026-10-13T12:00:00Z";
    const RECENT: &str = "2026-10-10T00:00:00Z";

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(NOW)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn body(i: usize) -> String {
        format!(
            "Investigating the migration planner behaviour number {i}. The scheduler widget{i} keeps \
             stalling after zebra{i} deployments finish. Please check quokka{i} handling carefully \
             before shipping anything to production today for everyone involved here."
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn seed(
        storage: &Storage,
        id: &str,
        conversation: &str,
        content: &str,
        author: &str,
        share: Option<f64>,
        source: &str,
        timestamp: &str,
    ) {
        let chunk = ConversationChunk {
            id: id.into(),
            conversation_id: conversation.into(),
            project_name: "p".into(),
            timestamp: timestamp.into(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: Speaker::User,
            seq: 0,
            is_sidechain: source == "sidechain",
        };
        storage.insert_chunk(&chunk, &[1.0, 0.0, 0.0, 0.0]).unwrap();
        storage
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE chunks SET tool_result_share = ?2, source = ?3 WHERE id = ?1",
                    params![id, share, source],
                )?;
                conn.execute(
                    "INSERT OR REPLACE INTO chunk_provenance (chunk_id, author, source_conv_id, supersedes)
                     VALUES (?1, ?2, ?3, NULL)",
                    params![id, author, conversation],
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn seed_users(storage: &Storage, count: usize) {
        for i in 0..count {
            seed(
                storage,
                &format!("u{i}"),
                &format!("conv-{i}"),
                &body(i),
                "user",
                Some(0.0),
                "conversation",
                RECENT,
            );
        }
    }

    struct Canned {
        pages: HashMap<String, Vec<String>>,
        fail_on: Option<String>,
    }

    #[async_trait::async_trait]
    impl ProbeBackend for Canned {
        async fn final_page(&self, query: &str) -> Result<Vec<String>> {
            if self.fail_on.as_deref() == Some(query) {
                anyhow::bail!("embedding unavailable");
            }
            Ok(self.pages.get(query).cloned().unwrap_or_default())
        }
    }

    fn engine() -> Arc<RwLock<SearchEngine>> {
        Arc::new(RwLock::new(SearchEngine::new(8)))
    }

    fn silent() -> Canned {
        Canned {
            pages: HashMap::new(),
            fail_on: None,
        }
    }

    fn hours(n: i64) -> chrono::Duration {
        chrono::Duration::hours(n)
    }

    #[tokio::test]
    async fn a_read_error_on_chunks_keeps_the_previous_red_result_and_its_chip() {
        use crate::health::{load_health, run_health};
        let storage = Storage::open_memory().unwrap();
        seed_users(&storage, 12);
        let (search, backend) = (engine(), silent());
        let chip = |storage: &Storage| {
            let snapshot = load_health(storage).unwrap();
            crate::status::MemoryHealthStatus::from_cache(&snapshot, true, String::new(), now())
                .warning
        };

        // a completed red result, with its chip
        let red = run_health(&storage, &search, &backend, false, now(), &NEVER)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((red.probe.grade, red.probe.n), (ProbeGrade::Red, 12));
        assert_eq!(chip(&storage).as_deref(), Some("⚠ mem: recall 0/12"));

        // the next measurement cannot read `chunks` (not "the chunk is gone")
        storage
            .with_connection(|conn| {
                conn.execute_batch(
                    "ALTER TABLE chunks RENAME COLUMN content TO content_unreadable",
                )?;
                Ok(())
            })
            .unwrap();
        let later = run_health(&storage, &search, &backend, false, now() + hours(7), &NEVER)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(later.probe.grade, ProbeGrade::Error, "{:?}", later.probe);
        assert_eq!(later.probe.n, 12, "the denominator is not shrunk to zero");
        assert_eq!(
            later.probe.invalidated, 0,
            "an unreadable chunk is not an invalidated one"
        );

        let stored = load_health(&storage).unwrap();
        let kept = stored.state.probe.unwrap();
        assert_eq!((kept.grade, kept.hits, kept.n), (ProbeGrade::Red, 0, 12));
        assert!(stored.state.last_probe_error.is_some());
        assert_eq!(
            stored.runs.len(),
            1,
            "an errored attempt is not a completed run"
        );
        assert_eq!(
            chip(&storage).as_deref(),
            Some("⚠ mem: recall 0/12"),
            "the chip stays"
        );
    }
}

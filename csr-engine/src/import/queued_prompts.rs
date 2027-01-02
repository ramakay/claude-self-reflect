//! Prompts typed while Claude was busy.
//!
//! Claude Code writes such a prompt only as a `queued_command` attachment (plus
//! `queue-operation` rows), never as a user row, so the importer's chunks never
//! held it. The parse rule is [`crate::transcript::queued_command`], shared with
//! the transcript reader and the story's `typed_prompts`; this module reads the
//! human ones off the importer's own pass, indexes them as chunk rows of their
//! own (see `storage::queued_prompts` for why they are not woven into the
//! conversation's chunks), and backfills the conversations imported before.
//!
//! A prompt is indexed once: the ledger is keyed by the transcript line, so the
//! import path, the watcher, the backfill and any rerun all land on one row set.
//! A prompt whose text also arrives as a user row at or after its place is that
//! same prompt, already in the conversation's chunks, and is not indexed again;
//! the story's `asked_since` pairs them by the same function.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use tokio::sync::RwLock;

use super::{
    chunk_is_sidechain, extract_message_text, provenance_event_id, sanitize_message_for_search,
    ConversationChunk, CsrMessageSanitizer, ParentContext, CHUNK_CHAR_BUDGET, CSR_NAMESPACE,
};
use crate::embeddings::EmbeddingEngine;
use crate::provenance::{
    content_hash, trust_for_channel, ChunkEvidence, ChunkSpan, ProvenanceEvent, Speaker, TrustTier,
};
use crate::search::SearchEngine;
use crate::storage::queued_prompts::QueuedPromptWrite;
use crate::storage::Storage;

/// A human-typed queued prompt as the importer read it.
#[derive(Debug, Clone)]
pub(crate) struct QueuedRow {
    /// How many messages precede it in the transcript.
    pub place: usize,
    /// Byte offset of its line.
    pub line_offset: u64,
    /// The person's text, sanitized and scrubbed exactly like a user row's.
    pub text: String,
    /// The text as the pairing compares it: the person's own words, whitespace
    /// collapsed.
    pub key: String,
    pub timestamp: Option<String>,
    pub is_sidechain: bool,
    pub event: ProvenanceEvent,
}

/// Gathers queued prompts and the typed user rows after them while the importer
/// walks the transcript.
#[derive(Default)]
pub(crate) struct Collector {
    rows: Vec<QueuedRow>,
    seen: HashSet<(String, String)>,
    /// Typed text of each user row from the first queued prompt on, by text:
    /// the message indexes it sits at.
    user_rows: HashMap<String, Vec<usize>>,
}

impl Collector {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn see_attachment(
        &mut self,
        row: &serde_json::Value,
        conversation_id: &str,
        path: &Path,
        line_start: u64,
        place: usize,
        floor: Option<TrustTier>,
        parent: Option<&ParentContext>,
        sanitizer: &mut CsrMessageSanitizer,
    ) {
        let Some(command) = row
            .get("attachment")
            .and_then(crate::transcript::queued_command)
        else {
            return;
        };
        if !command.human_turn {
            return;
        }
        let timestamp = row
            .get("timestamp")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        // The same enqueue can be written twice; one prompt, one count.
        let stamp = timestamp.clone().unwrap_or_default();
        if !self.seen.insert((stamp, command.prompt.clone())) {
            return;
        }
        let mut message =
            serde_json::json!({"type": "user", "message": {"content": command.prompt}});
        sanitize_message_for_search(&mut message, sanitizer);
        let text = extract_message_text(&message).trim().to_string();
        let Some(key) = crate::summarizer::typed_words(&text) else {
            return;
        };
        let message_key = row
            .get("uuid")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| content_hash(&text));
        let mut tier = trust_for_channel("user_message", floor.unwrap_or(TrustTier::Unknown));
        if let Some(parent) = parent {
            tier = tier.min(parent.floor);
        }
        let event = ProvenanceEvent {
            event_id: provenance_event_id(conversation_id, &message_key, place, "user_message", 0),
            conversation_id: conversation_id.to_string(),
            message_key,
            seq: place,
            channel: "user_message".to_string(),
            trust_tier: tier,
            parent_event_id: parent.and_then(|context| context.event_id.clone()),
            receipt_kind: "jsonl".to_string(),
            receipt_ref: Some(format!("{}#byte={line_start}", path.display())),
            observed_at: timestamp
                .clone()
                .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string()),
        };
        self.rows.push(QueuedRow {
            place,
            line_offset: line_start,
            text,
            key,
            timestamp,
            is_sidechain: row
                .get("isSidechain")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            event,
        });
    }

    /// A message the importer kept, already sanitized. Only user rows after the
    /// first queued prompt can be a twin of one.
    pub(super) fn see_message(&mut self, seq: usize, message: &serde_json::Value) {
        if self.rows.is_empty() {
            return;
        }
        for text in crate::summarizer::typed_prompts(std::slice::from_ref(message), 1, usize::MAX) {
            self.user_rows.entry(text).or_default().push(seq);
        }
    }

    /// The prompts that have no user row of their own.
    pub(super) fn finish(self) -> Vec<QueuedRow> {
        let places: Vec<(usize, Option<String>)> = self
            .rows
            .iter()
            .map(|row| (row.place, Some(row.key.clone())))
            .collect();
        let twins = pair_with_rows(&places, &self.user_rows);
        self.rows
            .into_iter()
            .zip(twins)
            .filter_map(|(row, twin)| twin.is_none().then_some(row))
            .collect()
    }
}

/// For each queued prompt (its place among the messages and its typed text), the
/// index of the user row that is the same prompt, if any: the first row with
/// that text at or after its place that no earlier prompt took. `None` text:
/// nothing the person typed, so nothing to pair. Shared by the story's
/// `asked_since` and by indexing, so a prompt counts as one thing in both.
pub(crate) fn pair_with_rows(
    prompts: &[(usize, Option<String>)],
    rows_by_text: &HashMap<String, Vec<usize>>,
) -> Vec<Option<usize>> {
    let mut taken: HashSet<usize> = HashSet::new();
    prompts
        .iter()
        .map(|(place, text)| {
            let rows = rows_by_text.get(text.as_ref()?)?;
            let at = *rows
                .iter()
                .find(|at| **at >= *place && !taken.contains(*at))?;
            taken.insert(at);
            Some(at)
        })
        .collect()
}

/// Where a conversation's queued prompts belong.
pub(crate) struct Target<'a> {
    pub conversation_id: &'a str,
    pub project_name: &'a str,
    /// The storage `source` of the conversation's own rows.
    pub source: &'a str,
    pub parent_conversation_id: Option<&'a str>,
}

fn chunk_id(conversation_id: &str, line_offset: u64, part: usize) -> String {
    let input = format!("{conversation_id}-queued-{line_offset}-{part}");
    uuid::Uuid::new_v5(&CSR_NAMESPACE, input.as_bytes()).to_string()
}

/// The chunks of one prompt: its text cut at the chunk budget, each with the
/// receipt that points at the transcript line.
fn chunks_for(target: &Target<'_>, row: &QueuedRow) -> Vec<(ConversationChunk, ChunkEvidence)> {
    let text = row.text.as_str();
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + CHUNK_CHAR_BUDGET).min(text.len());
        end = text.floor_char_boundary(end);
        if end <= start {
            end = text.len();
        }
        let piece = &text[start..end];
        let lead = piece.len() - piece.trim_start().len();
        let kept = piece.trim();
        if !kept.is_empty() {
            pieces.push((start + lead, kept));
        }
        start = end;
    }
    pieces
        .into_iter()
        .enumerate()
        .map(|(part, (from, kept))| {
            let id = chunk_id(target.conversation_id, row.line_offset, part);
            let start_char = text[..from].chars().count();
            let chunk = ConversationChunk {
                id: id.clone(),
                conversation_id: target.conversation_id.to_string(),
                project_name: target.project_name.to_string(),
                timestamp: row
                    .timestamp
                    .clone()
                    .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string()),
                content: kept.to_string(),
                message_count: 1,
                summary: None,
                author: Speaker::User,
                seq: 0,
                is_sidechain: chunk_is_sidechain(&[row.is_sidechain], target.conversation_id),
            };
            let evidence = ChunkEvidence {
                chunk_id: id.clone(),
                events: vec![row.event.clone()],
                spans: vec![ChunkSpan {
                    chunk_id: id,
                    event_id: row.event.event_id.clone(),
                    start_char,
                    end_char: start_char + kept.chars().count(),
                    content_hash: content_hash(kept),
                }],
                min_trust: row.event.trust_tier,
                tool_result_share: Some(0.0),
            };
            (chunk, evidence)
        })
        .collect()
}

/// Index the prompts of one conversation that are not indexed yet, and record
/// that its transcript was read, once all are. Returns how many prompts were
/// added. Call it under the operation lock.
pub(crate) async fn index(
    storage: &Storage,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    target: &Target<'_>,
    rows: &[QueuedRow],
) -> Result<usize> {
    let indexed = storage.queued_prompt_offsets(target.conversation_id)?;
    if rows.iter().any(|r| !indexed.contains(&r.line_offset)) {
        // This transcript holds prompts not indexed yet. Until every one is, the
        // conversation must not read as scanned: an embedding or insert error
        // below returns before the record is written, and a record left from an
        // earlier pass would keep the backfill from ever retrying it. A pass with
        // nothing to index leaves the record alone, so a live session's watcher
        // does not write on every turn.
        storage.clear_queued_scan(target.conversation_id)?;
    }
    let mut added = 0usize;
    for row in rows.iter().filter(|r| !indexed.contains(&r.line_offset)) {
        let chunks = chunks_for(target, row);
        if chunks.is_empty() {
            continue;
        }
        let texts: Vec<String> = chunks.iter().map(|(c, _)| c.content.clone()).collect();
        let emb = embeddings.clone();
        let vectors = tokio::task::spawn_blocking(move || {
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            emb.embed(&refs)
        })
        .await??;
        let write = QueuedPromptWrite {
            conversation_id: target.conversation_id.to_string(),
            line_offset: row.line_offset,
            source: target.source.to_string(),
            source_conv_id: target
                .parent_conversation_id
                .unwrap_or(target.conversation_id)
                .to_string(),
            chunks: chunks
                .into_iter()
                .zip(vectors.iter())
                .map(|((chunk, evidence), vector)| (chunk, vector.clone(), evidence))
                .collect(),
        };
        if storage.insert_queued_prompt(&write)? {
            added += 1;
            let mut idx = search.write().await;
            for (chunk, vector, _) in write.chunks {
                idx.insert_chunk(chunk.id, vector);
            }
        }
    }
    storage.record_queued_scan(target.conversation_id, rows.len(), added)?;
    Ok(added)
}

static MENTIONS_QUEUED: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| regex::bytes::Regex::new("queued_command").expect("literal pattern"));

/// Cheap test before a full parse: does the transcript mention a queued
/// command at all? Most do not.
fn mentions_queued_command(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    const BLOCK: usize = 8 << 20;
    const KEEP: usize = 16;
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; BLOCK + KEEP];
    let mut carried = 0usize;
    loop {
        let read = file.read(&mut buffer[carried..])?;
        if read == 0 {
            return Ok(false);
        }
        let filled = carried + read;
        if MENTIONS_QUEUED.is_match(&buffer[..filled]) {
            return Ok(true);
        }
        carried = KEEP.min(filled);
        buffer.copy_within(filled - carried..filled, 0);
    }
}

/// What one backfill batch did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct BatchStats {
    pub scanned: usize,
    /// Prompts newly indexed.
    pub added: usize,
    /// Transcripts it could not read this time; they stay pending.
    pub failed: usize,
    /// The last file path handled, where the next batch continues.
    pub last_path: String,
    /// The batch found fewer than `limit` pending transcripts.
    pub done: bool,
}

/// One bounded batch of the backfill: read each imported transcript the pass has
/// not read yet, and index the queued prompts it holds. Additive only: it writes
/// new chunk rows and nothing else, and never touches `import_state`, so a
/// conversation imported before the scrubber is not stamped as scrub-aware by it.
/// `after` is the file path to continue after (empty to start).
pub(crate) async fn backfill_batch(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    projects_dir: &Path,
    after: &str,
    limit: usize,
) -> Result<BatchStats> {
    let pending = storage.pending_queued_scan_batch(after, limit)?;
    let mut stats = BatchStats {
        last_path: after.to_string(),
        done: pending.len() < limit,
        ..BatchStats::default()
    };
    for (file_path, conversation_id) in pending {
        stats.last_path = file_path.clone();
        match scan_file(
            storage,
            embeddings,
            search,
            projects_dir,
            Path::new(&file_path),
            &conversation_id,
        )
        .await
        {
            Ok(added) => {
                stats.scanned += 1;
                stats.added += added;
            }
            Err(error) => {
                stats.failed += 1;
                tracing::warn!(file = %file_path, %error, "queued-prompt backfill could not read a transcript");
            }
        }
    }
    Ok(stats)
}

async fn scan_file(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    projects_dir: &Path,
    path: &Path,
    conversation_id: &str,
) -> Result<usize> {
    let _operation = storage.operation_lock()?;
    // Plans, tasks and other adapters keep import_state rows too, and a transcript
    // Claude Code has since deleted has nothing to read: nothing to add, and no
    // reason to look again.
    let is_transcript =
        path.starts_with(projects_dir) && path.extension().is_some_and(|ext| ext == "jsonl");
    if !is_transcript {
        storage.record_queued_scan(conversation_id, 0, 0)?;
        return Ok(0);
    }
    match mentions_queued_command(path) {
        Ok(true) => {}
        Ok(false) => {
            storage.record_queued_scan(conversation_id, 0, 0)?;
            return Ok(0);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            storage.record_queued_scan(conversation_id, 0, 0)?;
            return Ok(0);
        }
        Err(error) => return Err(anyhow::Error::new(error).context("reading transcript")),
    }
    let attribution = super::derive_conversation_attribution(projects_dir, path);
    let parent_context = attribution
        .parent_conversation_id
        .as_deref()
        .map(|parent_id| {
            let message_key = super::sidechain_parent_message_key(path);
            storage.parent_provenance_context(parent_id, message_key.as_deref())
        })
        .transpose()?;
    let parse_path = path.to_path_buf();
    let project = attribution.project_name.clone();
    // Every message counts as already stored: nothing is chunked, only the
    // queued prompts come back.
    let rows = tokio::task::spawn_blocking(move || {
        super::parse_jsonl_file_resuming(
            &parse_path,
            &project,
            parent_context.as_ref(),
            None,
            Some(super::ResumePoint {
                after_seq: usize::MAX,
                first_chunk: 0,
            }),
        )
        .map(|parsed| parsed.queued)
    })
    .await??;
    let target = Target {
        conversation_id,
        project_name: &attribution.project_name,
        source: attribution.source,
        parent_conversation_id: attribution.parent_conversation_id.as_deref(),
    };
    index(storage, embeddings, search, &target, &rows).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use std::path::PathBuf;

    use crate::engine::Engine;

    struct Rig {
        _dir: tempfile::TempDir,
        data_dir: PathBuf,
        projects: PathBuf,
    }

    impl Rig {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let data_dir = dir.path().join("data");
            let projects = dir.path().join("projects");
            fs::create_dir_all(&data_dir).unwrap();
            fs::create_dir_all(projects.join("-tmp-proj")).unwrap();
            Self {
                data_dir,
                projects,
                _dir: dir,
            }
        }

        fn source(&self, name: &str) -> PathBuf {
            self.projects.join("-tmp-proj").join(name)
        }

        fn engine(&self) -> Engine {
            Engine::from_parts_with_index_dir(
                Arc::new(Storage::open(&self.data_dir.join("csr-engine.db")).unwrap()),
                Arc::new(EmbeddingEngine::new().unwrap()),
                Arc::new(RwLock::new(SearchEngine::new(64))),
                self.projects.clone(),
                self.data_dir.join("index-v3"),
            )
        }
    }

    fn user(n: usize, text: &str) -> String {
        serde_json::json!({
            "type": "user", "uuid": format!("u-{n}"),
            "timestamp": format!("2026-10-14T10:00:{n:02}Z"),
            "message": {"content": text}
        })
        .to_string()
            + "\n"
    }

    fn assistant(n: usize, text: &str) -> String {
        serde_json::json!({
            "type": "assistant", "uuid": format!("a-{n}"),
            "timestamp": format!("2026-10-14T10:00:{n:02}Z"),
            "message": {"content": [{"type": "text", "text": text}]}
        })
        .to_string()
            + "\n"
    }

    /// A `queued_command` attachment, as Claude Code writes one. `human`: the
    /// `humanTurn` flag, absent when `None`.
    fn queued(n: usize, text: &str, human: Option<bool>) -> String {
        let mut attachment = serde_json::json!({
            "type": "queued_command", "prompt": text, "commandMode": "prompt",
            "timestamp": format!("2026-10-14T10:01:{n:02}Z"),
        });
        if let Some(human) = human {
            attachment["humanTurn"] = human.into();
        }
        serde_json::json!({
            "type": "attachment", "uuid": format!("q-{n}"),
            "timestamp": format!("2026-10-14T10:01:{n:02}Z"),
            "attachment": attachment,
        })
        .to_string()
            + "\n"
    }

    fn enqueue(n: usize, text: &str) -> String {
        serde_json::json!({
            "type": "queue-operation", "operation": "enqueue",
            "timestamp": format!("2026-10-14T10:01:{n:02}Z"), "content": text,
        })
        .to_string()
            + "\n"
    }

    fn scalar(engine: &Engine, sql: &str) -> i64 {
        engine
            .storage()
            .with_connection(|conn| Ok(conn.query_row(sql, [], |row| row.get(0))?))
            .unwrap()
    }

    /// Chunk rows whose text holds `needle`.
    fn chunks_like(engine: &Engine, needle: &str) -> i64 {
        engine
            .storage()
            .with_connection(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM chunks WHERE content LIKE ?1",
                    [format!("%{needle}%")],
                    |row| row.get(0),
                )?)
            })
            .unwrap()
    }

    async fn backfill(engine: &Engine, rig: &Rig, after: &str, limit: usize) -> BatchStats {
        backfill_batch(
            engine.storage(),
            engine.embeddings(),
            engine.search(),
            &rig.projects,
            after,
            limit,
        )
        .await
        .unwrap()
    }

    /// Two prompts typed while Claude was busy, and two things the harness queued.
    fn busy_session(first_user: &str) -> String {
        [
            user(0, first_user),
            assistant(1, "working on it, reading the files now"),
            enqueue(2, "zebracrossing the second request"),
            queued(2, "zebracrossing the second request", Some(true)),
            queued(
                3,
                "<task-notification>build finished</task-notification>",
                Some(false),
            ),
            queued(
                4,
                "<task-notification>another harness note</task-notification>",
                None,
            ),
            assistant(5, "done with the first part"),
            queued(6, "quokkaparade the third request", Some(true)),
            assistant(7, "and the second"),
        ]
        .concat()
    }

    /// Deleting a queued prompt's chunk takes its ledger row and the
    /// conversation's scan record with it, so the prompt can be indexed again.
    #[tokio::test]
    async fn deleting_a_queued_prompt_chunk_lets_it_be_indexed_again() {
        let rig = Rig::new();
        let engine = rig.engine();
        let src = rig.source("sess-del.jsonl");
        fs::write(&src, busy_session("the opening ask")).unwrap();
        engine.import_file(&src, "proj").await.unwrap();
        let counts = engine.storage().queued_prompt_counts().unwrap();
        assert_eq!((counts.indexed, counts.scanned), (2, 1));
        let id: String = engine
            .storage()
            .with_connection(|c| {
                Ok(c.query_row(
                    "SELECT c.id FROM chunks c JOIN queued_prompt_chunks q ON q.chunk_id = c.id
                     WHERE c.content LIKE '%zebracrossing%'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();

        engine.storage().delete_chunk(&id).unwrap();
        assert_eq!(chunks_like(&engine, "zebracrossing"), 0);
        assert_eq!(
            scalar(
                &engine,
                &format!("SELECT COUNT(*) FROM queued_prompt_chunks WHERE chunk_id = '{id}'")
            ),
            0,
            "the ledger row went with the chunk"
        );
        let counts = engine.storage().queued_prompt_counts().unwrap();
        assert_eq!((counts.indexed, counts.scanned, counts.pending), (1, 0, 1));
        assert_eq!(
            chunks_like(&engine, "quokkaparade"),
            1,
            "the other prompt is untouched"
        );

        let stats = backfill(&engine, &rig, "", 50).await;
        assert_eq!((stats.scanned, stats.added, stats.failed), (1, 1, 0));
        assert_eq!(chunks_like(&engine, "zebracrossing"), 1);
        assert_eq!(chunks_like(&engine, "quokkaparade"), 1);
        let counts = engine.storage().queued_prompt_counts().unwrap();
        assert_eq!((counts.indexed, counts.scanned, counts.pending), (2, 1, 0));
    }
}

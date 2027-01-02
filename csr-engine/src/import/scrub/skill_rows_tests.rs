//! Synthetic fixtures only: every transcript here is written by its test.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use serde_json::json;

use super::*;
use crate::import::{derive_conversation_attribution_canonical, ConversationChunk};
use crate::provenance::{ChunkEvidence, ChunkProvenance, ChunkSpan, ProvenanceEvent, Speaker};
use crate::storage::Storage;

// The run that only counts what the proof finds, with none of the guards of a
// lowering. Nothing but these tests calls it, so it is built for them alone.

/// How an event id the importer made opens. A provenance backfill's id is a
/// bare hash.
const IMPORT_ID_PREFIX: &str = "event:";

/// What a run found. Every number is a count; nothing here was written.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SkillRowsReport {
    /// Events looked at: each one is proven or skipped.
    pub examined: usize,
    /// A bound ran out with stored rows still not looked at.
    pub stopped_early: bool,
    pub proven_events: usize,
    /// Proven events whose id the importer made.
    pub import_ids: usize,
    /// Proven events whose id a provenance backfill made.
    pub replay_ids: usize,
    /// Proven events that another event names as its parent.
    pub parents: usize,
    /// Proven events a resolution ledger row names.
    pub in_ledger: usize,
    /// Proven events an artifact derivation names as its support.
    pub in_derivations: usize,
    /// Chunks that hold one span, of a proven event, and no other text.
    pub pure_chunks: usize,
    /// Pure chunks by stored trust floor, in `TrustTier` order.
    pub pure_by_tier: [usize; 6],
    /// Pure chunks by stored author: a speaker token, `other` or `none`.
    pub pure_by_author: BTreeMap<&'static str, usize>,
    /// Chunks of a proven event that hold another span too.
    pub mixed_chunks: usize,
    /// Chunks of a proven event whose text is not the text of their one span.
    pub unmatched_chunks: usize,
    pub skips: BTreeMap<Skip, usize>,
}

impl SkillRowsReport {
    fn count_proven(&mut self, event_id: &str, links: (bool, bool, bool)) {
        self.proven_events += 1;
        if event_id.starts_with(IMPORT_ID_PREFIX) {
            self.import_ids += 1;
        } else {
            self.replay_ids += 1;
        }
        self.parents += usize::from(links.0);
        self.in_ledger += usize::from(links.1);
        self.in_derivations += usize::from(links.2);
    }

    /// Judges each chunk once, however many proven events it holds.
    fn count_chunks(&mut self, spans: Vec<StoredSpan>, seen: &mut HashSet<String>) {
        for span in spans {
            let alone = span.chunk_spans == 1;
            let whole = content_hash(&span.chunk_text) == span.content_hash;
            if !seen.insert(span.chunk_id) {
                continue;
            }
            if !alone {
                self.mixed_chunks += 1;
            } else if !whole {
                self.unmatched_chunks += 1;
            } else {
                self.pure_chunks += 1;
                let tier = usize::try_from(span.chunk_floor.as_i64()).unwrap_or(0);
                self.pure_by_tier[tier] += 1;
                let author = author_label(span.chunk_author.as_deref());
                *self.pure_by_author.entry(author).or_default() += 1;
            }
        }
    }
}

/// A stored author as one of a few fixed words, never the stored text itself.
fn author_label(stored: Option<&str>) -> &'static str {
    match stored.map(|author| author.parse::<Speaker>()) {
        None => "none",
        Some(Ok(speaker)) => speaker.as_str(),
        Some(Err(_)) => "other",
    }
}

enum Outcome {
    Proven(Vec<StoredSpan>),
    Skipped(Skip),
    /// The span bound ran out before this event's spans were all read.
    OutOfSpans,
}

/// Proves the stored skill-body events against their source rows, inside
/// `bounds`. Reads the database and transcripts under `projects_root`; writes
/// nothing.
pub fn dry_run(
    storage: &Storage,
    projects_root: &Path,
    bounds: &SkillRowBounds,
) -> Result<SkillRowsReport> {
    scan(storage, projects_root, bounds, CHUNK_WINDOW)
}

fn scan(
    storage: &Storage,
    projects_root: &Path,
    bounds: &SkillRowBounds,
    window: i64,
) -> Result<SkillRowsReport> {
    let Ok(root) = projects_root.canonicalize() else {
        anyhow::bail!("the projects root cannot be resolved");
    };
    let deadline = Instant::now().checked_add(bounds.budget);
    let late = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
    let mut report = SkillRowsReport::default();
    let mut seen_events = HashSet::new();
    let mut seen_chunks = HashSet::new();
    let mut spans_left = bounds.max_spans;
    let mut from = Some(i64::MIN);
    'windows: while let Some(start) = from {
        if late() {
            report.stopped_early = true;
            break;
        }
        let Some(first) = storage.with_connection(|conn| next_chunk(conn, start))? else {
            break;
        };
        let through = first.saturating_add(window.max(1) - 1);
        let listed = storage.with_connection(|conn| candidates(conn, first, through))?;
        for candidate in listed {
            if seen_events.contains(&candidate.event_id) {
                continue;
            }
            if report.examined >= bounds.max_events || late() {
                report.stopped_early = true;
                break 'windows;
            }
            match examine(storage, &root, &candidate, bounds, &mut spans_left)? {
                Outcome::OutOfSpans => {
                    report.stopped_early = true;
                    break 'windows;
                }
                Outcome::Skipped(reason) => *report.skips.entry(reason).or_default() += 1,
                Outcome::Proven(spans) => {
                    let links = dependents(storage, &candidate.event_id)?;
                    report.count_proven(&candidate.event_id, links);
                    report.count_chunks(spans, &mut seen_chunks);
                }
            }
            report.examined += 1;
            seen_events.insert(candidate.event_id);
        }
        from = through.checked_add(1);
    }
    Ok(report)
}

fn examine(
    storage: &Storage,
    root: &Path,
    candidate: &Candidate,
    bounds: &SkillRowBounds,
    spans_left: &mut usize,
) -> Result<Outcome> {
    let (file, text) = match source_text(root, candidate, bounds.max_row_bytes) {
        Ok(found) => found,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    let spans = spans_of(storage, candidate, spans_left.saturating_add(1))?;
    if spans.len() > *spans_left {
        return Ok(Outcome::OutOfSpans);
    }
    *spans_left -= spans.len();
    if spans.is_empty() {
        return Ok(Outcome::Skipped(Skip::NoSpans));
    }
    let source = derive_conversation_attribution_canonical(root, &file);
    let project = source.project_name;
    if spans.iter().any(|span| span.chunk_project != project) {
        return Ok(Outcome::Skipped(Skip::ProjectMismatch));
    }
    if !spans_match(&text, &spans) {
        return Ok(Outcome::Skipped(Skip::SpanMismatch));
    }
    Ok(Outcome::Proven(spans))
}

/// The file the receipt names and the row's raw text, only when the path is
/// trusted and the row itself says it is a loaded skill's body.
fn source_text(
    root: &Path,
    candidate: &Candidate,
    max_row_bytes: usize,
) -> Checked<(PathBuf, String)> {
    let (file, offset) = trusted_source(root, candidate)?;
    let row = read_row(&file, offset, max_row_bytes)?;
    let text = skill_body_text(&row, &candidate.message_key)?;
    Ok((file, text))
}

/// Up to `limit` stored spans of the event, each with its chunk.
fn spans_of(storage: &Storage, candidate: &Candidate, limit: usize) -> Result<Vec<StoredSpan>> {
    let (conversation, event) = (&candidate.conversation_id, &candidate.event_id);
    storage.with_connection(|conn| {
        let mut statement = conn.prepare_cached(
            "SELECT s.chunk_id, s.start_char, s.end_char, s.content_hash, c.content,
                    c.project_name, c.min_trust,
                    (SELECT COUNT(*) FROM chunk_spans o WHERE o.chunk_id = s.chunk_id),
                    (SELECT p.author FROM chunk_provenance p WHERE p.chunk_id = s.chunk_id)
               FROM chunks c
              CROSS JOIN chunk_spans s ON s.chunk_id = c.id
              WHERE c.conversation_id = ?1 AND s.event_id = ?2
              ORDER BY s.chunk_id, s.start_char, s.end_char
              LIMIT ?3",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = statement
            .query_map(params![conversation, event, limit], read_span)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

/// Whether another event, a resolution ledger row or an artifact derivation
/// names the event. Read for the identity design; nothing acts on it.
fn dependents(storage: &Storage, event: &str) -> Result<(bool, bool, bool)> {
    storage.with_connection(|conn| {
        let mut statement = conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM provenance_events WHERE parent_event_id = ?1),
                    EXISTS(SELECT 1 FROM resolution_ledger WHERE event_id = ?1),
                    EXISTS(SELECT 1 FROM artifact_derivations WHERE support_event_id = ?1)",
        )?;
        let links = statement.query_row([event], read_links)?;
        Ok(links)
    })
}

fn read_links(row: &rusqlite::Row<'_>) -> rusqlite::Result<(bool, bool, bool)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

const PROJECT_DIR: &str = "-Users-fixture-projects-demo";
const PROJECT: &str = "demo";
const SESSION: &str = "5e55104d-0000-4000-8000-00000000000a";
const OTHER_SESSION: &str = "5e55104d-0000-4000-8000-00000000000b";
const KEY: &str = "0000000a-0000-4000-8000-000000000001";
const OTHER_KEY: &str = "0000000a-0000-4000-8000-000000000002";
const STAMP: &str = "2026-09-01T00:00:00Z";
const OPENING: &str = "Base directory for this skill: /skills/demo\n\n# Démo 日本 🙂\n\n";

fn launch_row() -> Value {
    json!({
        "type": "assistant",
        "uuid": "0000000a-0000-4000-8000-000000000000",
        "timestamp": STAMP,
        "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": "toolu_fixture", "name": "Skill", "input": {}}
        ]}
    })
}

fn skill_row(key: &str, body: &str) -> Value {
    json!({
        "type": "user",
        "uuid": key,
        "isMeta": true,
        "sourceToolUseID": "toolu_fixture",
        "timestamp": STAMP,
        "message": {"role": "user", "content": [{"type": "text", "text": body}]}
    })
}

/// Grows `text` with `fill` to `bytes` bytes exactly.
fn pad_to(text: &mut String, bytes: usize, fill: char) {
    assert!(fill.is_ascii() && text.len() <= bytes);
    while text.len() < bytes {
        text.push(fill);
    }
}

/// Text whose 900-byte cuts fall inside a three-byte character, inside a run
/// of blanks and inside a four-byte character. `opening` holds multibyte
/// characters, so byte and character offsets differ from the second piece on.
fn awkward(opening: &str) -> String {
    let mut text = String::from(opening);
    pad_to(&mut text, 899, 'x');
    text.push('日');
    pad_to(&mut text, 1795, 'y');
    text.push_str("  \n\t  \n ");
    pad_to(&mut text, 2697, 'z');
    text.push('🙂');
    text.push_str(" and the tail of it, déjà vu.\n");
    text
}

/// What the importer stored for one row of plain text before it cut skill
/// bodies: cut at the chunk budget on a character boundary, edges trimmed, one
/// span for each piece, as (text, first character, end character).
/// `the_fixture_cuts_text_the_way_the_importer_does` holds it to the
/// importer's own result.
fn old_import_pieces(text: &str) -> Vec<(String, usize, usize)> {
    let budget = crate::import::CHUNK_CHAR_BUDGET;
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = text.floor_char_boundary((start + budget).min(text.len()));
        if end <= start {
            end = text.len();
        }
        let piece = &text[start..end];
        let kept = piece.trim();
        if !kept.is_empty() {
            let lead = piece.len() - piece.trim_start().len();
            let from = text[..start + lead].chars().count();
            pieces.push((kept.to_string(), from, from + kept.chars().count()));
        }
        start = end;
    }
    pieces
}

fn receipt_at(file: &Path, byte: u64) -> String {
    format!("{}#byte={byte}", file.display())
}

/// The event the importer made for a row's text.
fn imported(session: &str, key: &str, receipt: &str) -> ProvenanceEvent {
    ProvenanceEvent {
        event_id: crate::import::provenance_event_id(session, key, 0, "user_message", 0),
        conversation_id: session.into(),
        message_key: key.into(),
        seq: 0,
        channel: "user_message".into(),
        trust_tier: TrustTier::UserHistory,
        parent_event_id: None,
        receipt_kind: "jsonl".into(),
        receipt_ref: Some(receipt.into()),
        observed_at: STAMP.into(),
    }
}

/// A span over the whole of `text`, which starts `from` characters into its row.
fn span(chunk: &str, event: &ProvenanceEvent, from: usize, text: &str) -> ChunkSpan {
    ChunkSpan {
        chunk_id: chunk.into(),
        event_id: event.event_id.clone(),
        start_char: from,
        end_char: from + text.chars().count(),
        content_hash: content_hash(text),
    }
}

/// A projects root in a temporary folder, and an empty database.
struct Lab {
    _temp: tempfile::TempDir,
    root: PathBuf,
    storage: Storage,
    next_chunk: Cell<usize>,
}

/// One row as the importer stored it: its event and the chunks that hold it.
struct Stored {
    event: ProvenanceEvent,
    chunks: Vec<String>,
}

impl Lab {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("projects");
        std::fs::create_dir_all(root.join(PROJECT_DIR)).unwrap();
        Self {
            _temp: temp,
            root,
            storage: Storage::open_memory().unwrap(),
            next_chunk: Cell::new(0),
        }
    }

    fn file(&self, session: &str) -> PathBuf {
        let name = format!("{session}.jsonl");
        self.root.join(PROJECT_DIR).join(name)
    }

    /// Writes the rows as one transcript; gives the byte each row starts at.
    fn write(&self, file: &Path, rows: &[Value]) -> Vec<u64> {
        let mut text = String::new();
        let mut starts = Vec::new();
        for row in rows {
            starts.push(u64::try_from(text.len()).unwrap());
            text.push_str(&row.to_string());
            text.push('\n');
        }
        std::fs::write(file, text).unwrap();
        starts
    }

    /// A transcript for `session`: a Skill launch, then `row`. Gives the
    /// receipt of `row`.
    fn transcript(&self, session: &str, row: Value) -> String {
        let file = self.file(session);
        let starts = self.write(&file, &[launch_row(), row]);
        receipt_at(&file, starts[1])
    }

    fn chunk(&self, id: &str, session: &str, content: &str) {
        let chunk = ConversationChunk {
            id: id.into(),
            conversation_id: session.into(),
            project_name: PROJECT.into(),
            timestamp: STAMP.into(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: Speaker::User,
            seq: 0,
            is_sidechain: false,
        };
        let vector = [0.1_f32; 384];
        self.storage
            .insert_chunk_with_source(&chunk, &vector, "conversation")
            .unwrap();
        let author = ChunkProvenance {
            author: Speaker::User,
            source_conv_id: session.into(),
            supersedes: None,
        };
        self.storage.insert_chunk_provenance(id, &author).unwrap();
    }

    fn evidence(&self, chunk: &str, events: Vec<ProvenanceEvent>, spans: Vec<ChunkSpan>) {
        let evidence = ChunkEvidence {
            chunk_id: chunk.into(),
            events,
            spans,
            min_trust: TrustTier::UserHistory,
            tool_result_share: Some(0.0),
        };
        self.storage.replace_chunk_evidence(&evidence).unwrap();
    }

    /// Stores `text` as the event's row, cut and spanned the way the importer
    /// did before it cut skill bodies.
    fn store(&self, event: ProvenanceEvent, text: &str) -> Stored {
        let pieces = old_import_pieces(text);
        let first = self.next_chunk.get();
        self.next_chunk.set(first + pieces.len());
        let mut chunks = Vec::new();
        for (index, (piece, from, _)) in pieces.into_iter().enumerate() {
            let id = crate::import::generate_chunk_id(&event.conversation_id, first + index);
            self.chunk(&id, &event.conversation_id, &piece);
            let spans = vec![span(&id, &event, from, &piece)];
            self.evidence(&id, vec![event.clone()], spans);
            chunks.push(id);
        }
        Stored { event, chunks }
    }

    /// The usual case: `body` loaded once in `SESSION`, stored from that row.
    fn load(&self, body: &str) -> Stored {
        let at = self.transcript(SESSION, skill_row(KEY, body));
        self.store(imported(SESSION, KEY, &at), body)
    }

    /// Runs one statement that changes a stored fixture row.
    fn sql(&self, sql: &str, values: &[&str]) {
        let run = |conn: &rusqlite::Connection| -> Result<usize> {
            Ok(conn.execute(sql, rusqlite::params_from_iter(values))?)
        };
        let changed = self.storage.with_connection(run).unwrap();
        assert!(changed > 0, "the fixture statement changed no row");
    }

    fn run_within(&self, bounds: &SkillRowBounds) -> SkillRowsReport {
        dry_run(&self.storage, &self.root, bounds).unwrap()
    }
}

/// Two sessions that each loaded the same skill once: two events, four spans
/// each.
fn two_loads() -> Lab {
    let lab = Lab::new();
    let body = awkward(OPENING);
    lab.load(&body);
    let second = lab.transcript(OTHER_SESSION, skill_row(OTHER_KEY, &body));
    lab.store(imported(OTHER_SESSION, OTHER_KEY, &second), &body);
    lab
}

#[test]
fn a_bound_stops_the_run_and_the_report_says_so() {
    let lab = two_loads();
    let progress = |bounds: SkillRowBounds| {
        let report = lab.run_within(&bounds);
        (report.examined, report.proven_events, report.stopped_early)
    };
    let unbounded = SkillRowBounds::default;
    assert_eq!(progress(unbounded()), (2, 2, false));

    let one_event = SkillRowBounds {
        max_events: 1,
        ..unbounded()
    };
    assert_eq!(progress(one_event), (1, 1, true));

    // Eight spans cover both events, five the first only, three neither.
    let spans = |max_spans| SkillRowBounds {
        max_spans,
        ..unbounded()
    };
    assert_eq!(progress(spans(8)), (2, 2, false));
    assert_eq!(progress(spans(5)), (1, 1, true));
    assert_eq!(progress(spans(3)), (0, 0, true));

    let no_time = SkillRowBounds {
        budget: Duration::ZERO,
        ..unbounded()
    };
    assert_eq!(progress(no_time), (0, 0, true));
}

#[path = "skill_rows/cli_tests.rs"]
mod cli_tests;
#[path = "skill_rows/lower_tests.rs"]
mod lower_tests;

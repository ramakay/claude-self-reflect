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

const TIERS: [TrustTier; 6] = [
    TrustTier::Unknown,
    TrustTier::External,
    TrustTier::TrustedTool,
    TrustTier::UserHistory,
    TrustTier::UserConfirmed,
    TrustTier::System,
];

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
    /// How many events were left out for this reason.
    pub fn skipped(&self, reason: Skip) -> usize {
        self.skips.get(&reason).copied().unwrap_or(0)
    }

    /// The report as text. Counts only: no path, id or row text.
    pub fn format_text(&self) -> String {
        let mut out = String::from("skill rows dry-run (a proof; nothing was written)\n");
        let counts = [
            ("events examined", self.examined),
            ("events proven", self.proven_events),
            ("proven, id made by import", self.import_ids),
            ("proven, id made by a backfill", self.replay_ids),
            ("proven, parent of another event", self.parents),
            ("proven, in the resolution ledger", self.in_ledger),
            ("proven, supports a derivation", self.in_derivations),
            ("pure chunks", self.pure_chunks),
            ("chunks shared with another span", self.mixed_chunks),
            ("chunks, text is not the span", self.unmatched_chunks),
        ];
        for (name, count) in counts {
            push_count(&mut out, name, count);
        }
        for (tier, count) in TIERS.iter().zip(self.pure_by_tier) {
            let name = format!("pure chunks, floor {tier}");
            push_count(&mut out, &name, count);
        }
        for (author, count) in &self.pure_by_author {
            let name = format!("pure chunks, author {author}");
            push_count(&mut out, &name, *count);
        }
        for (reason, count) in &self.skips {
            let name = format!("skipped, {}", reason.label());
            push_count(&mut out, &name, *count);
        }
        let stopped = if self.stopped_early { "yes" } else { "no" };
        out.push_str(&format!("stopped early: {stopped}\n"));
        out
    }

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
const WRAPPER: &str = "<system-reminder>CSR PICKUP — WRAPPED PAYLOAD</system-reminder>";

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

fn typed_row(key: &str, text: &str) -> Value {
    json!({
        "type": "user",
        "uuid": key,
        "timestamp": STAMP,
        "message": {"role": "user", "content": text}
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

/// The event a provenance backfill made for the same row.
fn replayed(session: &str, key: &str, receipt: &str, text: &str) -> ProvenanceEvent {
    let (hash, seq) = (content_hash(text), 0);
    let id = format!("message-replay\0{session}\0{key}\0{hash}\0{seq}\0user_message\0{seq}");
    ProvenanceEvent {
        event_id: content_hash(&id),
        ..imported(session, key, receipt)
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

fn copied(file: &Path, to: &Path) -> PathBuf {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(file, to).unwrap();
    to.to_path_buf()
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

    /// The connection's count of changed rows: the same before and after a
    /// run that wrote nothing.
    fn changes(&self) -> impl PartialEq + std::fmt::Debug {
        let storage = &self.storage;
        storage.with_connection(|c| Ok(c.total_changes())).unwrap()
    }

    fn run(&self) -> SkillRowsReport {
        self.run_within(&SkillRowBounds::default())
    }

    fn run_within(&self, bounds: &SkillRowBounds) -> SkillRowsReport {
        dry_run(&self.storage, &self.root, bounds).unwrap()
    }
}

/// The run looked at one event and skipped it: the reason.
fn only_skip(report: &SkillRowsReport) -> Skip {
    let proven = (report.proven_events, report.pure_chunks);
    assert_eq!(report.examined, 1, "{report:?}");
    assert_eq!(proven, (0, 0), "{report:?}");
    let reasons: Vec<Skip> = report.skips.keys().copied().collect();
    assert_eq!(reasons.len(), 1, "{report:?}");
    assert_eq!(report.skipped(reasons[0]), 1, "{report:?}");
    reasons[0]
}

/// Stores `body` in a new lab as the event of whatever receipt `name` gives
/// for the real row. Gives the reason the run skips it for.
fn skip_for(body: &str, name: impl FnOnce(&Lab, &Path, u64) -> String) -> Skip {
    let lab = Lab::new();
    let file = lab.file(SESSION);
    let starts = lab.write(&file, &[launch_row(), skill_row(KEY, body)]);
    let at = name(&lab, &file, starts[1]);
    lab.store(imported(SESSION, KEY, &at), body);
    only_skip(&lab.run())
}

/// Stores `body` in a new lab as the event of `row`, which is what the source
/// holds now. Gives the reason the run skips it for.
fn skip_for_row(body: &str, row: Value) -> Skip {
    let lab = Lab::new();
    let at = lab.transcript(SESSION, row);
    lab.store(imported(SESSION, KEY, &at), body);
    only_skip(&lab.run())
}

#[test]
fn the_fixture_cuts_text_the_way_the_importer_does() {
    // A typed prompt: the importer stores it today as it stored skill bodies.
    let lab = Lab::new();
    let text = awkward("Please read the démo notes 日本 🙂, then go on. ");
    let file = lab.file(SESSION);
    lab.write(&file, &[typed_row(KEY, &text)]);
    let parsed = crate::import::parse_jsonl_file_with_stats_and_parent(&file, PROJECT, None);
    let parsed = parsed.unwrap();
    let mut stored = Vec::new();
    for chunk in &parsed.chunks {
        let spans = &parsed.evidence[&chunk.id].spans;
        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        assert_eq!(span.content_hash, content_hash(&chunk.content));
        stored.push((chunk.content.clone(), span.start_char, span.end_char));
    }
    assert_eq!(stored, old_import_pieces(&text));
    assert_eq!(stored.len(), 4);
    // The cuts fell where `awkward` put them.
    assert!(stored[0].0.ends_with('x') && stored[1].0.starts_with('日'));
    assert!(stored[1].0.ends_with('y') && stored[2].0.starts_with('z'));
    assert!(stored[2].0.ends_with('z') && stored[3].0.starts_with('🙂'));
    // Characters, not bytes; and the trimmed blanks moved the third start.
    assert!(stored[1].1 < 899);
    assert_eq!(stored[2].1, stored[1].2 + 8);
}

#[test]
fn a_stored_skill_body_is_proven_from_its_source_row() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    assert_eq!(stored.chunks.len(), 4);
    let report = lab.run();
    assert_eq!((report.examined, report.proven_events), (1, 1));
    assert_eq!((report.import_ids, report.replay_ids), (1, 0));
    assert_eq!(report.pure_chunks, 4);
    assert_eq!(report.pure_by_tier, [0, 0, 0, 4, 0, 0]);
    assert_eq!(report.pure_by_author, BTreeMap::from([("user", 4)]));
    assert_eq!((report.mixed_chunks, report.unmatched_chunks), (0, 0));
    assert!(report.skips.is_empty() && !report.stopped_early);
}

#[test]
fn a_body_held_as_a_plain_string_is_proven_too() {
    let body = awkward(OPENING);
    let nested = json!({
        "type": "human",
        "uuid": KEY,
        "isMeta": true,
        "message": {"content": body}
    });
    let top = json!({"type": "user", "uuid": KEY, "isMeta": true, "content": body});
    for row in [nested, top] {
        let lab = Lab::new();
        let at = lab.transcript(SESSION, row);
        lab.store(imported(SESSION, KEY, &at), &body);
        let report = lab.run();
        assert_eq!((report.proven_events, report.pure_chunks), (1, 4));
    }
}

#[test]
fn a_subagent_transcript_is_proven_under_its_project() {
    let lab = Lab::new();
    let body = awkward(OPENING);
    let folder = lab.file(SESSION).with_extension("").join("subagents");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("agent-fixture.jsonl");
    let starts = lab.write(&file, &[launch_row(), skill_row(KEY, &body)]);
    let at = receipt_at(&file, starts[1]);
    lab.store(imported("agent-fixture", KEY, &at), &body);
    let report = lab.run();
    assert_eq!((report.proven_events, report.pure_chunks), (1, 4));
}

#[test]
fn text_that_only_looks_like_a_skill_body_is_never_proven() {
    // The person pasted a skill file as a prompt. The stored text opens the
    // same way; the row does not say isMeta, so nothing is counted.
    let body = awkward(OPENING);
    let found = skip_for_row(&body, typed_row(KEY, &body));
    assert_eq!(found, Skip::NotHidden);
}

#[test]
fn a_receipt_that_is_not_a_trusted_transcript_is_skipped() {
    let body = awkward(OPENING);

    let bare = |_: &Lab, file: &Path, _: u64| file.display().to_string();
    assert_eq!(skip_for(&body, bare), Skip::ReceiptShape);
    let signed = |_: &Lab, file: &Path, at: u64| format!("{}#byte=+{at}", file.display());
    assert_eq!(skip_for(&body, signed), Skip::ReceiptShape);
    let relative = |_: &Lab, _: &Path, at: u64| format!("{SESSION}.jsonl#byte={at}");
    assert_eq!(skip_for(&body, relative), Skip::ReceiptShape);

    let gone = |lab: &Lab, _: &Path, at: u64| receipt_at(&lab.file(OTHER_SESSION), at);
    assert_eq!(skip_for(&body, gone), Skip::SourceMissing);

    // A whole, valid copy of the transcript, one folder out of the root.
    let outside = |lab: &Lab, file: &Path, at: u64| {
        let folder = lab.root.with_file_name("outside");
        let copy = folder.join(file.file_name().unwrap());
        receipt_at(&copied(file, &copy), at)
    };
    assert_eq!(skip_for(&body, outside), Skip::OutsideRoot);

    let not_jsonl = |_: &Lab, file: &Path, at: u64| {
        let copy = copied(file, &file.with_extension("txt"));
        receipt_at(&copy, at)
    };
    assert_eq!(skip_for(&body, not_jsonl), Skip::NotTranscriptFile);
    let folder = |lab: &Lab, _: &Path, at: u64| {
        let folder = lab.file("folder");
        std::fs::create_dir_all(&folder).unwrap();
        receipt_at(&folder, at)
    };
    assert_eq!(skip_for(&body, folder), Skip::NotTranscriptFile);

    // The same bytes under another session's name.
    let other_session = |lab: &Lab, file: &Path, at: u64| {
        let copy = copied(file, &lab.file(OTHER_SESSION));
        receipt_at(&copy, at)
    };
    assert_eq!(skip_for(&body, other_session), Skip::SessionMismatch);

    let past_end = |_: &Lab, file: &Path, _: u64| receipt_at(file, 1 << 40);
    assert_eq!(skip_for(&body, past_end), Skip::ReceiptOutOfRange);
    let mid_line = |_: &Lab, file: &Path, at: u64| receipt_at(file, at + 1);
    assert_eq!(skip_for(&body, mid_line), Skip::NotLineStart);
}

#[cfg(unix)]
fn skip_through_link(real_folder: impl FnOnce(&Lab) -> PathBuf, body: &str) -> Skip {
    let lab = Lab::new();
    let folder = real_folder(&lab);
    std::fs::create_dir_all(&folder).unwrap();
    let real = folder.join(format!("{SESSION}.jsonl"));
    let starts = lab.write(&real, &[launch_row(), skill_row(KEY, body)]);
    let link = lab.file(SESSION);
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let at = receipt_at(&link, starts[1]);
    lab.store(imported(SESSION, KEY, &at), body);
    only_skip(&lab.run())
}

#[cfg(unix)]
#[test]
fn a_link_is_judged_by_where_the_file_really_is() {
    let body = awkward(OPENING);
    let outside = |lab: &Lab| lab.root.with_file_name("outside");
    assert_eq!(skip_through_link(outside, &body), Skip::OutsideRoot);
    // Inside the root the file is read, and its project is the real folder's.
    let other = |lab: &Lab| lab.root.join("-Users-fixture-projects-other");
    assert_eq!(skip_through_link(other, &body), Skip::ProjectMismatch);
}

#[test]
fn a_row_over_the_cap_is_not_parsed() {
    let lab = Lab::new();
    let body = awkward(OPENING);
    lab.load(&body);
    let row_bytes = skill_row(KEY, &body).to_string().len();
    let exact = SkillRowBounds {
        max_row_bytes: row_bytes,
        ..SkillRowBounds::default()
    };
    assert_eq!(lab.run_within(&exact).proven_events, 1);
    let short = SkillRowBounds {
        max_row_bytes: row_bytes - 1,
        ..SkillRowBounds::default()
    };
    assert_eq!(only_skip(&lab.run_within(&short)), Skip::RowTooLarge);
}

#[test]
fn a_line_that_is_not_json_is_skipped() {
    let lab = Lab::new();
    let file = lab.file(SESSION);
    let first = "{\"type\":\"assistant\"}\n";
    std::fs::write(&file, format!("{first}not json\n")).unwrap();
    let at = receipt_at(&file, u64::try_from(first.len()).unwrap());
    lab.store(imported(SESSION, KEY, &at), &awkward(OPENING));
    assert_eq!(only_skip(&lab.run()), Skip::RowUnparsed);
}

#[test]
fn a_source_row_that_is_not_the_stored_row_is_skipped() {
    let body = awkward(OPENING);
    let row = || skill_row(KEY, &body);

    let mut assistant = row();
    assistant["type"] = json!("assistant");
    assert_eq!(skip_for_row(&body, assistant), Skip::NotUserRow);

    for flag in [json!(false), json!("true"), Value::Null] {
        let mut shown = row();
        shown["isMeta"] = flag;
        assert_eq!(skip_for_row(&body, shown), Skip::NotHidden);
    }

    let mut peer = row();
    peer["origin"] = json!({"kind": "peer"});
    assert_eq!(skip_for_row(&body, peer), Skip::HarnessRow);
    let mut system = row();
    system["promptSource"] = json!("system");
    assert_eq!(skip_for_row(&body, system), Skip::HarnessRow);

    let other_key = skill_row(OTHER_KEY, &body);
    assert_eq!(skip_for_row(&body, other_key), Skip::KeyMismatch);
    let mut keyless = row();
    keyless.as_object_mut().unwrap().remove("uuid");
    assert_eq!(skip_for_row(&body, keyless), Skip::KeyMismatch);

    let caveat = "Caveat: the messages below came from local commands.";
    let other_text = skill_row(KEY, caveat);
    assert_eq!(skip_for_row(&body, other_text), Skip::NotSkillBody);
}

#[test]
fn a_row_the_importer_rewrote_is_skipped() {
    let token = format!("ghp_{}", "A".repeat(36));
    let tagged = format!("<{0}>a note</{0}>", "private");
    let filler = "x".repeat(1200);
    // The stored text is the row's text after the rewrite, so it opens as a
    // skill body in every case, the wrapper-first one too.
    let stored = format!("{OPENING}{filler}");
    let rows = [
        format!("{OPENING}{WRAPPER}\n{filler}"),
        format!("{WRAPPER}\n{OPENING}{filler}"),
        format!("{OPENING}{tagged}\n{filler}"),
        format!("{OPENING}the key is {token}\n{filler}"),
    ];
    for (index, body) in rows.iter().enumerate() {
        let found = skip_for_row(&stored, skill_row(KEY, body));
        assert_eq!(found, Skip::ChangedByImport, "row {index}");
    }
}

#[test]
fn a_span_that_does_not_match_the_row_is_skipped() {
    let body = awkward(OPENING);

    let lab = Lab::new();
    let stored = lab.load(&body);
    let sql = "UPDATE chunk_spans SET content_hash = 'tampered' WHERE chunk_id = ?1";
    lab.sql(sql, &[stored.chunks[1].as_str()]);
    assert_eq!(only_skip(&lab.run()), Skip::SpanMismatch);

    let lab = Lab::new();
    let stored = lab.load(&body);
    let sql = "UPDATE chunk_spans SET end_char = end_char + 100000 WHERE chunk_id = ?1";
    lab.sql(sql, &[stored.chunks[3].as_str()]);
    assert_eq!(only_skip(&lab.run()), Skip::SpanMismatch);

    // The transcript was edited after import: same row, same length, one letter.
    let edited = skill_row(KEY, &body.replacen("xxxx", "xxXx", 1));
    assert_eq!(skip_for_row(&body, edited), Skip::SpanMismatch);
}

#[test]
fn a_chunk_stored_under_another_project_is_skipped() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let sql = "UPDATE chunks SET project_name = 'elsewhere' WHERE id = ?1";
    lab.sql(sql, &[stored.chunks[2].as_str()]);
    assert_eq!(only_skip(&lab.run()), Skip::ProjectMismatch);
}

#[test]
fn a_chunk_shared_with_another_event_is_not_pure() {
    let lab = Lab::new();
    let body = format!("{OPENING}A short body.");
    let reply = "Loaded the demo skill.";
    let at = lab.transcript(SESSION, skill_row(KEY, &body));
    let skill = imported(SESSION, KEY, &at);
    let mut other = imported(SESSION, OTHER_KEY, &at);
    other.channel = "assistant_message".into();
    lab.chunk("chunk-mixed", SESSION, &format!("{body}\n\n{reply}"));
    let first = span("chunk-mixed", &skill, 0, &body);
    let second = span("chunk-mixed", &other, 0, reply);
    lab.evidence("chunk-mixed", vec![skill, other], vec![first, second]);
    let report = lab.run();
    assert_eq!((report.examined, report.proven_events), (1, 1));
    assert_eq!((report.pure_chunks, report.mixed_chunks), (0, 1));
}

#[test]
fn a_chunk_that_holds_more_than_its_span_is_not_pure() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let sql = "UPDATE chunks SET content = content || ' and a tail' WHERE id = ?1";
    lab.sql(sql, &[stored.chunks[0].as_str()]);
    let report = lab.run();
    assert_eq!((report.proven_events, report.pure_chunks), (1, 3));
    assert_eq!((report.unmatched_chunks, report.mixed_chunks), (1, 0));
}

#[test]
fn other_channels_and_receipt_kinds_are_never_looked_at() {
    let lab = Lab::new();
    let body = awkward(OPENING);
    let at = lab.transcript(SESSION, skill_row(KEY, &body));
    let mut reply = imported(SESSION, KEY, &at);
    reply.channel = "assistant_message".into();
    lab.store(reply, &body);
    let mut plan = imported(SESSION, OTHER_KEY, &at);
    plan.receipt_kind = "plan_file".into();
    lab.store(plan, &body);
    assert_eq!(lab.run(), SkillRowsReport::default());
}

#[test]
fn repeats_are_each_counted_once() {
    // The same skill loaded twice in one session: two rows, two events.
    let lab = Lab::new();
    let body = awkward(OPENING);
    let file = lab.file(SESSION);
    let rows = [
        launch_row(),
        skill_row(KEY, &body),
        launch_row(),
        skill_row(OTHER_KEY, &body),
    ];
    let starts = lab.write(&file, &rows);
    let first = receipt_at(&file, starts[1]);
    let second = receipt_at(&file, starts[3]);
    lab.store(imported(SESSION, KEY, &first), &body);
    lab.store(imported(SESSION, OTHER_KEY, &second), &body);
    // The first row also has an event a provenance backfill made.
    lab.store(replayed(SESSION, KEY, &first, &body), &body);
    let report = lab.run();
    assert_eq!((report.examined, report.proven_events), (3, 3));
    assert_eq!((report.import_ids, report.replay_ids), (2, 1));
    assert_eq!(report.pure_chunks, 12);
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

#[test]
fn the_scan_gives_the_same_report_at_any_window() {
    let lab = two_loads();
    let whole = lab.run();
    assert_eq!((whole.proven_events, whole.pure_chunks), (2, 8));
    let bounds = SkillRowBounds::default();
    for window in [1, 3, 1_000] {
        let report = scan(&lab.storage, &lab.root, &bounds, window).unwrap();
        assert_eq!(report, whole, "window {window}");
    }
}

#[test]
fn what_points_at_a_proven_event_is_counted() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let id = stored.event.event_id.as_str();
    let mut child = imported(OTHER_SESSION, KEY, "unused");
    child.parent_event_id = Some(id.into());
    lab.storage.insert_provenance_event(&child).unwrap();
    lab.sql(
        "INSERT INTO resolution_ledger (chunk_id, status, evidence, event_id)
         VALUES ('fixture', 'resolved', 'fixture', ?1)",
        &[id],
    );
    lab.sql(
        "INSERT INTO artifact_derivations
            (artifact_kind, artifact_id, artifact_start_char, artifact_end_char,
             support_event_id, support_start_char, support_end_char)
         VALUES ('fixture', 'fixture', 0, 1, ?1, 0, 1)",
        &[id],
    );
    let report = lab.run();
    let links = (report.parents, report.in_ledger, report.in_derivations);
    assert_eq!((report.proven_events, links), (1, (1, 1, 1)));
}

#[test]
fn a_second_run_gives_the_same_counts_and_nothing_is_written() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let before = lab.changes();
    let first = lab.run();
    let second = lab.run();
    assert_eq!(before, lab.changes(), "a run changed the database");
    assert_eq!(first, second);
    assert_eq!(first.proven_events, 1);

    // Counts only: nothing that names a file, a session, a row or its text.
    let text = first.format_text();
    assert!(text.contains("events proven: 1\n") && text.contains("pure chunks: 4\n"));
    let root = lab.root.display().to_string();
    let private = [
        root.as_str(),
        SESSION,
        KEY,
        "/skills/demo",
        stored.event.event_id.as_str(),
        stored.chunks[0].as_str(),
    ];
    for word in private {
        assert!(!text.contains(word), "the report holds {word}");
    }
}

#[path = "skill_rows/cli_tests.rs"]
mod cli_tests;
#[path = "skill_rows/lower_tests.rs"]
mod lower_tests;

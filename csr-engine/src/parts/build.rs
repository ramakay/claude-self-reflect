//! Fill the message-part index from what the main database holds, and keep it so.
//!
//! One pass reads the conversations the database holds, newest first, takes out
//! those that left it, reads every transcript that changed, and then gives every
//! new piece its vector. Each transcript is one transaction and each batch of
//! vectors one step, so a pass that stops goes on where it was. The index says
//! it is complete only at the end of a pass; until then the chunk search
//! answers.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;
use rusqlite::OptionalExtension;

use super::models::Embedder;
use super::store::{folder, PartRow, PartStore, Written};
use super::{aside, changed, language, mirrored, Kind, PartSettings, Role, Turn};
use crate::import::codex_rollout::message_parts;
use crate::mcp::tools::EXPLICIT_MEMORY_TAG;
use crate::storage::Storage;

/// Pieces read and embedded in one step.
const STEP: usize = 512;
/// A pass that added at least this many pieces merges the keyword index.
const WORTH_MERGING: usize = 5_000;

/// How a pass runs.
pub struct Pace<'a> {
    /// Seconds of rest for each second of work. 0: none.
    pub rest: f64,
    pub stop: &'a AtomicBool,
    /// Called with a line now and then, for a person who waits.
    pub say: &'a dyn Fn(&str),
}

impl Pace<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Rest in proportion to the work since `since`, in short sleeps so a stop
    /// is seen soon.
    fn rest(&self, since: Instant) {
        let until = Instant::now() + since.elapsed().mul_f64(self.rest.max(0.0));
        while !self.stopped() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(left.min(Duration::from_millis(200)));
        }
    }

    /// To ask between two steps of one work: rests for the step that ended and
    /// says whether to stop.
    fn between(&self) -> impl Fn() -> bool + '_ {
        let step = Cell::new(Instant::now());
        move || {
            self.rest(step.get());
            step.set(Instant::now());
            self.stopped()
        }
    }
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub conversations: usize,
    pub read: usize,
    pub removed: usize,
    pub failed: usize,
    pub deferred: usize,
    pub written: Written,
    pub embedded: usize,
    pub copied: usize,
    pub read_seconds: f64,
    pub embed_seconds: f64,
    /// Every conversation is in and every piece has its vector.
    pub complete: bool,
}

/// One conversation of the main database.
pub(super) struct Known {
    pub(super) conversation_id: String,
    pub(super) project: String,
    /// Time and number of its newest chunk.
    pub(super) newest: String,
    last_row: i64,
    file: Option<PathBuf>,
    /// The text of a note a person or an agent stored, which is a
    /// conversation of its own.
    note: Option<String>,
}

/// The newest chunk of a conversation: project, time and number.
pub(super) const NEWEST: &str = "SELECT project_name, timestamp, rowid FROM chunks
     WHERE conversation_id = ?1 ORDER BY rowid DESC LIMIT 1";

/// The project of a note that names none. A search of one project still reads
/// these: the note's own tags say nothing against it.
pub const NOTES: &str = "notes";

/// The project a note's tags name: `project_<name>`, else its first plain tag.
fn note_project(tags: &[String]) -> String {
    tags.iter()
        .find_map(|tag| tag.strip_prefix("project_"))
        .or_else(|| {
            tags.iter()
                .map(String::as_str)
                .find(|tag| !tag.contains(':') && !tag.starts_with("conv_"))
        })
        .unwrap_or(NOTES)
        .to_owned()
}

/// The notes someone stored on purpose. What the engine sums up by itself is
/// not one: its source is in the index already.
fn notes(db: &rusqlite::Connection, out: &mut Vec<Known>) -> Result<()> {
    let mut stmt = db.prepare(&format!("{A_NOTE} ORDER BY id"))?;
    let mut rows = stmt.query([serde_json::to_string(EXPLICIT_MEMORY_TAG)?])?;
    while let Some(row) = rows.next()? {
        out.push(Known::note(row)?);
    }
    Ok(())
}

/// The note with this id, if there is one and it is one of [`notes`].
pub(super) fn note_of(db: &rusqlite::Connection, id: &str) -> Result<Option<Known>> {
    let mut stmt = db.prepare_cached(&format!("{A_NOTE} AND id = ?2"))?;
    let tag = serde_json::to_string(EXPLICIT_MEMORY_TAG)?;
    let mut rows = stmt.query([tag.as_str(), id])?;
    rows.next()?.map(Known::note).transpose()
}

const A_NOTE: &str = "SELECT id, content, tags, timestamp FROM reflections
     WHERE instr(tags, ?1) > 0";

/// The file each conversation was imported from.
pub(super) fn files(db: &rusqlite::Connection) -> Result<HashMap<String, PathBuf>> {
    let mut files: HashMap<String, PathBuf> = HashMap::new();
    let mut stmt = db.prepare(
        "SELECT conversation_id, file_path FROM import_state
         WHERE conversation_id IS NOT NULL AND chunks_imported > 0 ORDER BY imported_at, file_path",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        files.insert(row.get(0)?, PathBuf::from(row.get::<_, String>(1)?));
    }
    Ok(files)
}

/// Every conversation and note the main database holds, newest first. Steps
/// through the conversation index instead of reading every chunk; still, it reads
/// a page or more for each conversation. A pass asks [`changed::look`].
pub(super) fn known(db: &rusqlite::Connection) -> Result<Vec<Known>> {
    let mut files = files(db)?;
    let mut next =
        db.prepare("SELECT min(conversation_id) FROM chunks WHERE conversation_id > ?1")?;
    let mut newest = db.prepare(NEWEST)?;
    let mut out = Vec::new();
    let mut at = String::new();
    while let Some(id) = next.query_row([&at], |r| r.get::<_, Option<String>>(0))? {
        let last = newest
            .query_row([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        at.clone_from(&id);
        if let Some(last) = last {
            let file = files.remove(&id);
            out.push(Known::conversation(id, last, file));
        }
    }
    notes(db, &mut out)?;
    newest_first(&mut out);
    Ok(out)
}

pub(super) fn newest_first(known: &mut [Known]) {
    known.sort_by(|a, b| (&b.newest, &b.conversation_id).cmp(&(&a.newest, &a.conversation_id)));
}

type Take<'a> = &'a mut dyn FnMut(PartRow) -> Result<()>;

/// A conversation without a transcript to read, from its stored chunks.
fn from_chunks(storage: &Storage, conversation_id: &str, take: Take<'_>) -> Result<()> {
    let rows: Vec<(i64, String, String, Option<String>)> = storage.with_connection(|db| {
        let mut stmt = db.prepare_cached(
            "SELECT c.seq, c.timestamp, c.content, p.author FROM chunks c
             LEFT JOIN chunk_provenance p ON p.chunk_id = c.id
             WHERE c.conversation_id = ?1 ORDER BY c.seq, c.rowid",
        )?;
        let rows = stmt.query_map([conversation_id], |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    for (place, (_, at, text, author)) in rows.into_iter().enumerate() {
        let (kind, role, turn) = match author.as_deref() {
            Some("user") => (Kind::Text, Role::User, Turn::Prompt),
            Some("tool_result") => (Kind::ToolResult, Role::Other, Turn::None),
            _ => (Kind::Text, Role::Assistant, Turn::Answer),
        };
        take(PartRow {
            seq: u32::try_from(place)?,
            block: 0,
            kind,
            role,
            turn,
            at,
            byte: 0,
            // A chunk stored before the redactor knew a key shape still holds
            // the key. It must not get a second copy here.
            text: crate::redact::redact_secrets(&text).into_owned(),
        })?;
    }
    Ok(())
}

/// Counts the changes to what a transcript is read as. A new number reads every
/// transcript again; the parts whose words did not change keep their vectors.
/// 2: a call's keys in the agent's order, a wrapped Codex script bare.
pub(super) const EXTRACTOR: u32 = 2;

/// Where a conversation is read from, and what says it did not change.
enum Origin<'a> {
    Claude(&'a Path),
    Codex(&'a Path),
    Chunks,
    Note(&'a str),
}

/// Whether the file a conversation was imported from is one a pass reads. An agy
/// session's is not: it is a database, and its mirror is read instead.
pub(super) fn is_transcript(conversation_id: &str, file: &Path) -> bool {
    let name = file.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| conversation_id.starts_with("codex:") || name.ends_with(".jsonl"))
}

/// What a transcript is known by: a pass reads it again when this changes. `None`:
/// there is no such file.
pub(super) fn transcript_stamp(file: &Path) -> Option<String> {
    let meta = std::fs::metadata(file).ok().filter(|m| m.is_file())?;
    let changed = meta.modified().ok()?;
    let changed = changed.duration_since(std::time::UNIX_EPOCH).ok()?;
    let nanos = changed.as_nanos();
    Some(format!("{EXTRACTOR}:{nanos}:{}", meta.len()))
}

impl Known {
    /// A conversation, from the row [`NEWEST`] gives.
    pub(super) fn conversation(
        conversation_id: String,
        (project, newest, last_row): (String, String, i64),
        file: Option<PathBuf>,
    ) -> Self {
        Self {
            conversation_id,
            project,
            newest,
            last_row,
            file,
            note: None,
        }
    }

    /// A note, from a row of [`A_NOTE`].
    fn note(row: &rusqlite::Row<'_>) -> Result<Self> {
        let tags: Vec<String> = serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default();
        Ok(Self {
            conversation_id: row.get(0)?,
            project: note_project(&tags),
            newest: row.get(3)?,
            last_row: 0,
            file: None,
            note: Some(row.get(1)?),
        })
    }

    fn origin(&self) -> (Origin<'_>, String, String) {
        if let Some(text) = &self.note {
            let stamp = format!("{}:{}", self.newest, blake3::hash(text.as_bytes()));
            let path = format!("note {}", self.conversation_id);
            return (Origin::Note(text), path, stamp);
        }
        let readable = self.file.as_deref().and_then(|path| {
            let stamp = transcript_stamp(path)?;
            let origin = if !is_transcript(&self.conversation_id, path) {
                return None;
            } else if self.conversation_id.starts_with("codex:") {
                Origin::Codex(path)
            } else {
                Origin::Claude(path)
            };
            Some((origin, path.to_string_lossy().into_owned(), stamp))
        });
        readable.unwrap_or_else(|| {
            (
                Origin::Chunks,
                format!("chunks of {}", self.conversation_id),
                format!("{}:{}", self.newest, self.last_row),
            )
        })
    }
}

/// The builder's lock, let go by name. A program that another thread starts holds
/// a copy of this open file until it runs, so closing ours would not free it.
struct OnlyBuilder(std::fs::File);

impl Drop for OnlyBuilder {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

/// The lock that keeps two builders apart. `None` when another one runs.
fn only_builder(dir: &Path) -> Result<Option<OnlyBuilder>> {
    std::fs::create_dir_all(dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("build.lock"))?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(OnlyBuilder(file))),
        Err(e) if e.kind() == fs2::lock_contended_error().kind() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// One pass. `None` when another builder is at work.
///
/// `embedder` is asked for the model once the words are in, and only when a
/// piece waits for a vector: a new store's model is chosen from its prompts.
pub fn run(
    storage: &Storage,
    data_dir: &Path,
    settings: &PartSettings,
    embedder: &dyn Fn(&PartSettings) -> Result<Box<dyn Embedder>>,
    pace: &Pace<'_>,
) -> Result<Option<Report>> {
    let now = chrono::Utc::now();
    run_at_mode(
        storage,
        data_dir,
        settings,
        embedder,
        pace,
        (now, TURNS, false),
    )
}

pub(super) fn run_background(
    storage: &Storage,
    data_dir: &Path,
    settings: &PartSettings,
    embedder: &dyn Fn(&PartSettings) -> Result<Box<dyn Embedder>>,
    pace: &Pace<'_>,
    first: bool,
) -> Result<Option<Report>> {
    run_at_mode(
        storage,
        data_dir,
        settings,
        embedder,
        pace,
        (chrono::Utc::now(), TURNS, !first),
    )
}

/// Conversations that a pass looks at in their turn, at least.
const TURNS: usize = 50;

/// [`run`] at a time, with the number of conversations that take their turn at least.
#[cfg(test)]
pub(super) fn run_at(
    storage: &Storage,
    data_dir: &Path,
    settings: &PartSettings,
    embedder: &dyn Fn(&PartSettings) -> Result<Box<dyn Embedder>>,
    pace: &Pace<'_>,
    (now, least): (chrono::DateTime<chrono::Utc>, usize),
) -> Result<Option<Report>> {
    run_at_mode(
        storage,
        data_dir,
        settings,
        embedder,
        pace,
        (now, least, false),
    )
}

pub(super) fn run_at_mode(
    storage: &Storage,
    data_dir: &Path,
    settings: &PartSettings,
    embedder: &dyn Fn(&PartSettings) -> Result<Box<dyn Embedder>>,
    pace: &Pace<'_>,
    (now, least, paced): (chrono::DateTime<chrono::Utc>, usize, bool),
) -> Result<Option<Report>> {
    let dir = folder(data_dir);
    let Some(_lock) = only_builder(&dir)? else {
        return Ok(None);
    };
    let mut settings = settings.kept_with(&dir)?;
    let mut report = Report::default();
    let began = Instant::now();
    let stamp = settings.index_stamp(super::store::FORMAT);
    let fits = aside::fits(&dir, &stamp)?;
    let mut look = changed::look(storage, &dir, fits, now, least)?;
    let known = std::mem::take(&mut look.known);
    report.conversations = known.len();
    // Opening the index for other settings empties it. What only it holds is
    // set aside before, and comes into the new one. `known` is all there is then.
    let named: aside::Known<'_> = known
        .iter()
        .map(|one| {
            let at = (one.project.as_str(), one.file.as_deref());
            (one.conversation_id.as_str(), at)
        })
        .collect();
    let home = mirrored::data_dir_of(storage).unwrap_or_else(|| data_dir.to_path_buf());
    if !aside::make_way(&dir, &stamp, storage, &home, &named, &pace.between())? {
        return Ok(Some(report));
    }
    let mut store = PartStore::open_write(&dir, &settings)?;
    let mut source_pace = super::source_pace::Reads::new(&store, now, paced && fits)?;
    drop_departed(&mut store, &known, &look, &mut report)?;
    let between = pace.between();
    match aside::bring_over(&dir, &mut store, &settings, &home, &named, &between) {
        Some(pieces) => report.written.pieces += pieces,
        None => return Ok(Some(report)),
    }
    let mut told = Instant::now();
    for (done, one) in known.iter().enumerate() {
        if pace.stopped() {
            return Ok(Some(report));
        }
        let step = Instant::now();
        let anew = look.anew.contains(&one.conversation_id);
        match read_one(
            storage,
            &mut store,
            &settings,
            one,
            anew,
            (&mut report, &mut source_pace),
        ) {
            Ok(false) => continue,
            Ok(true) => {}
            // One transcript that cannot be read must not hold up the rest. Its
            // stamp stays old, so the next pass tries it again.
            Err(error) => {
                report.failed += 1;
                look.failed(&one.conversation_id);
                tracing::warn!(conversation = %one.conversation_id, "message parts: {error:#}");
            }
        }
        if told.elapsed() > Duration::from_secs(10) {
            told = Instant::now();
            (pace.say)(&format!(
                "message parts: read {done} of {} conversations, {} pieces",
                known.len(),
                report.written.pieces
            ));
        }
        pace.rest(step);
    }
    source_pace.done(&store, report.failed == 0)?;
    look.done(&store)?;
    report.read_seconds = began.elapsed().as_secs_f64();
    if settings.embedder == language::AUTO {
        let choice = language::choose(&dir, &store)?;
        (pace.say)(&format!(
            "message parts: {} of {} prompts are not English, so vectors come from {}",
            choice.not_english, choice.prompts, choice.embedder
        ));
        settings.keep(&store, choice)?;
    }
    // Every source is in the words: the search answers from here on, and the
    // vectors come in behind it.
    store.set_meta("words", "1")?;
    aside::let_go(&dir, &store, &home, &named, &pace.between());
    let began = Instant::now();
    let finished = store.waiting()? == 0
        || embed_waiting(&store, embedder(&settings)?.as_ref(), pace, &mut report)?;
    report.embed_seconds = began.elapsed().as_secs_f64();
    if finished {
        if report.written.pieces >= WORTH_MERGING {
            store.optimize()?;
        }
        store.vectors.sync()?;
        store.set_meta("complete", "1")?;
        report.complete = store.pending_sources()? == 0;
    }
    Ok(Some(report))
}

/// Take out what the main database no longer holds, and follow a conversation
/// that was filed under another project.
fn drop_departed(
    store: &mut PartStore,
    known: &[Known],
    look: &changed::Look,
    report: &mut Report,
) -> Result<()> {
    let here: HashMap<&str, &str> = known
        .iter()
        .map(|one| (one.conversation_id.as_str(), one.project.as_str()))
        .collect();
    for (number, id, project) in store.conversations()? {
        match here.get(id.as_str()) {
            None if look.all || look.gone.contains(&id) => {
                store.forget_conversation(number)?;
                report.removed += 1;
            }
            None => {}
            Some(now) if *now != project => {
                store.conversation(&id, now)?;
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Read one conversation if it changed. Says whether it did. `anew`: chunks of it
/// were written since the last pass, which a stamp made of the newest one does not
/// show when they kept their places.
fn read_one(
    storage: &Storage,
    store: &mut PartStore,
    settings: &PartSettings,
    one: &Known,
    anew: bool,
    (report, source_pace): (&mut Report, &mut super::source_pace::Reads),
) -> Result<bool> {
    let (origin, mut path, mut stamp) = one.origin();
    // A transcript that is gone is read from the mirror before the chunks.
    let mut mirror = None;
    let from_chunks_or_mirror = matches!(origin, Origin::Chunks);
    if from_chunks_or_mirror {
        let file = one.file.as_deref();
        match mirrored::instead(storage, store, &one.conversation_id, file)? {
            mirrored::Instead::Keep => return Ok(false),
            mirrored::Instead::Mirror(source) => {
                (path, stamp) = (source.path(), format!("{EXTRACTOR}:{}", source.stamp));
                mirror = Some(source);
            }
            mirrored::Instead::Chunks => {}
        }
    }
    let prior = store.source_stamp(&path)?;
    let same = prior.as_deref() == Some(stamp.as_str());
    if same && !(anew && from_chunks_or_mirror) {
        return Ok(false);
    }
    let source = (matches!(origin, Origin::Claude(_) | Origin::Codex(_)) || mirror.is_some())
        .then(|| Path::new(&path));
    if let Some(source) = source {
        if source_pace.wait(store, source, prior.is_some())? {
            report.deferred += 1;
            return Ok(false);
        }
    }
    let conv = store.conversation(&one.conversation_id, &one.project)?;
    let written = store
        .write_source(&path, &stamp, conv, settings, |take| match origin {
            Origin::Claude(path) => message_parts::claude(path, take),
            Origin::Codex(path) => message_parts::codex(path, take),
            Origin::Chunks => {
                if let Some(mirror) = &mirror {
                    if mirror.read(storage, &mut *take)? {
                        return Ok(());
                    }
                }
                from_chunks(storage, &one.conversation_id, take)
            }
            Origin::Note(text) => take(PartRow {
                seq: 0,
                block: 0,
                kind: Kind::Text,
                role: Role::Assistant,
                turn: Turn::None,
                at: one.newest.clone(),
                byte: 0,
                text: message_parts::note(text),
            }),
        })
        .with_context(|| format!("read {path}"))?;
    report.read += 1;
    if let Some(source) = source {
        source_pace.read(source);
    }
    report.written.added += written.added;
    report.written.kept += written.kept;
    report.written.removed += written.removed;
    report.written.pieces += written.pieces;
    Ok(true)
}

/// Give every piece its vector. Says whether all have one.
fn embed_waiting(
    store: &PartStore,
    embedder: &dyn Embedder,
    pace: &Pace<'_>,
    report: &mut Report,
) -> Result<bool> {
    let mut upto = store.embedded_to()?;
    let waiting = store.waiting()?;
    let began = Instant::now();
    let mut told = Instant::now();
    loop {
        if pace.stopped() {
            return Ok(false);
        }
        let step = Instant::now();
        let batch = store.next_waiting(upto, STEP)?;
        let Some(last) = batch.last().map(|piece| piece.id) else {
            return Ok(true);
        };
        // The same text again (a repeated output, a resumed session) has the
        // same vector: it is copied, not computed.
        let mut place: HashMap<&str, usize> = HashMap::new();
        let mut texts: Vec<&str> = Vec::new();
        let mut rows: Vec<(i64, usize)> = Vec::new();
        for piece in &batch {
            if let Some(twin) = store.embedded_twin(piece, upto)? {
                store.vectors.copy(twin, piece.id)?;
                report.copied += 1;
                continue;
            }
            let text = piece.text();
            let at = *place.entry(text).or_insert_with(|| {
                texts.push(text);
                texts.len() - 1
            });
            rows.push((piece.id, at));
        }
        let vectors = if texts.is_empty() {
            Vec::new()
        } else {
            embedder.passages(&texts)?
        };
        anyhow::ensure!(vectors.len() == texts.len(), "a text has no vector");
        let rows: Vec<(i64, &[f32])> = rows
            .into_iter()
            .map(|(id, at)| (id, vectors[at].as_slice()))
            .collect();
        store.vectors.embed(&rows)?;
        report.embedded += texts.len();
        upto = last;
        store.set_meta("embedded_to", &upto.to_string())?;
        if told.elapsed() > Duration::from_secs(10) {
            told = Instant::now();
            let done = report.embedded + report.copied;
            (pace.say)(&format!(
                "message parts: {done} of {waiting} vectors, {:.0} a second",
                done as f64 / began.elapsed().as_secs_f64()
            ));
        }
        pace.rest(step);
    }
}

/// Build to the end at full speed, for a person at a terminal: fetch the models
/// first, then run one pass.
pub fn build_now(storage: &Storage, data_dir: &Path, threads: usize) -> Result<Option<Report>> {
    let settings = PartSettings::load()?;
    let stop = AtomicBool::new(false);
    let pace = Pace {
        rest: 0.0,
        stop: &stop,
        say: &|line| eprintln!("CSR: {line}"),
    };
    let embedder = |settings: &PartSettings| {
        super::models::fetch_missing(settings)?;
        let (embedder, runs_on) = super::models::bulk_embedder(settings, threads)?;
        eprintln!("CSR: message parts: vectors by {runs_on}");
        Ok(embedder)
    };
    let report = run(storage, data_dir, &settings, &embedder, &pace)?;
    // A pass with nothing to embed still leaves every model a question needs.
    // While another builder still reads, the store's model is not chosen yet.
    let settings = settings.kept_with(&folder(data_dir))?;
    if settings.embedder != language::AUTO {
        super::models::fetch_missing(&settings)?;
    }
    Ok(report)
}

#[cfg(test)]
#[path = "build_tests.rs"]
pub(crate) mod tests;

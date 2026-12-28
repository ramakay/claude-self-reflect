//! Edits that a hook could not tell the room in its own time.
//!
//! A vendor's hook gives git 150 ms to name the room of a folder and a database 10 ms. When one of
//! them is late, the hook leaves the edit here, one file for each edit in `<keep>/bridge-edits`
//! (0600, renamed into place), and ends on time. The edit becomes a note as soon as one of these
//! runs:
//! - a later hook in the same working tree or room, of any session ([`Hook::file_here`]): it has
//!   the room;
//! - the worker behind a Claude Code Stop, the companion's 2 s timer or the daemon
//!   ([`file_pending_at`]): nobody waits for them, so git gets seconds.
//!
//! What makes git late for an edit makes it late for the other sessions' prompts too, and then
//! the room has no reader yet. So a late prompt leaves its session here as well ([`Hook::came`]),
//! an edit made alone waits for it, and the background pass brings the session in.
//!
//! Told once: a record keeps the hook's own time, the note's key is made from it, and the store
//! takes a key only once. The file goes after the note is in the database.
//!
//! Told in the right room or not at all: a record holds the `.git` entry above the folder as the
//! hook saw it. When another one (or none) is there later, because the repository or the worktree
//! was moved, deleted or replaced, the record is dropped. So it is when the vendor or the session
//! left the Bridge in between. Turning the Bridge off empties the folder.
//!
//! Limits: [`MAX_RECORDS`] edits, the oldest give way; past [`MAX_BYTES`] an edit is kept without
//! its text; after [`KEEP_SECS`] an edit is no news any more, and after [`PEER_SECS`] when nobody
//! else came into the room.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agy::{self, AgyToolCall};
use super::item::{room_id, truncate_utf8, Origin, Provider};
use super::sanitize::scrub_bridge_text;
use super::scope::{self, room_deadline};
use super::store::{self, BridgeStore, PIDLESS_IDLE_SECS};
use super::{claude, claude_agents, MAX_BODY_BYTES, PUSH_WINDOW_SECS};
use crate::companion::private;
use crate::hooks::HookInput;

const DIR: &str = "bridge-edits";
const VERSION: u32 = 1;
const MAX_RECORDS: usize = 512;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const KEEP_SECS: f64 = PUSH_WINDOW_SECS;
/// How long an edit waits while its session is alone in the room. What made git late for the edit
/// made it late for the others too: they enter the room with their next prompt.
const PEER_SECS: f64 = PIDLESS_IDLE_SECS;
/// What one hook does for the edits before its own.
const HOOK_RECORDS: usize = 16;
const HOOK_TIME: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 40 });
/// What one background pass gives git, all folders together.
const PATIENCE: Duration = Duration::from_secs(10);
/// A temporary file older than this belongs to a hook that was stopped in the middle.
const STALE_TMP: Duration = Duration::from_secs(3600);

/// The edit as its adapter needs it to make the note: only the text the note shows, scrubbed.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Edit {
    Claude {
        input: Box<HookInput>,
        files: Vec<String>,
    },
    Agy {
        call: AgyToolCall,
        files: Vec<String>,
    },
}

impl Edit {
    pub(super) fn claude(input: &HookInput, files: &[String]) -> Option<Self> {
        let text = input.tool_input.as_ref();
        Some(Self::Claude {
            input: Box::new(HookInput {
                session_id: input.session_id.clone(),
                transcript_path: input.transcript_path.clone(),
                agent_id: input.agent_id.clone(),
                agent_type: input.agent_type.clone(),
                tool_name: input.tool_name.clone(),
                tool_input: text.map(shown_text).transpose().ok()?,
                ..Default::default()
            }),
            files: files.to_vec(),
        })
    }

    pub(super) fn agy(call: &AgyToolCall, files: &[String]) -> Option<Self> {
        Some(Self::Agy {
            call: AgyToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                args: call.args.as_ref().map(shown_text).transpose().ok()?,
            },
            files: files.to_vec(),
        })
    }

    fn without_text(&mut self) {
        match self {
            Self::Claude { input, .. } => input.tool_input = None,
            Self::Agy { call, .. } => call.args = None,
        }
    }
}

/// The parts of a tool's input that a note's body is made of. Each is cut where the body is cut,
/// and scrubbed as the body will be: the file holds no secret that a note would not hold.
fn shown_text(input: &Value) -> Result<Value, super::sanitize::SanitizeError> {
    const SHOWN: [&str; 7] = [
        "old_string",
        "new_string",
        "content",
        "Target",
        "Replacement",
        "Content",
        "edits",
    ];
    fn walk(value: &Value, left: &mut usize) -> Result<Value, super::sanitize::SanitizeError> {
        Ok(match value {
            Value::String(text) => {
                let text = truncate_utf8(text, MAX_BODY_BYTES.min(*left));
                *left -= text.len();
                Value::String(scrub_bridge_text(text)?.0)
            }
            Value::Array(values) => values
                .iter()
                .map(|value| walk(value, left))
                .collect::<Result<_, _>>()?,
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .filter(|(key, _)| SHOWN.contains(&key.as_str()))
                    .map(|(key, value)| Ok((key.clone(), walk(value, left)?)))
                    .collect::<Result<_, _>>()?,
            ),
            _ => Value::Null,
        })
    }
    // A body is full long before this: the rest of a longer edit is never shown.
    walk(input, &mut (4 * MAX_BODY_BYTES))
}

/// The nearest `.git` above a folder: a directory, or the file of a linked worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GitEntry {
    path: PathBuf,
    dev: u64,
    ino: u64,
    /// A new entry can get the number of a deleted one, but not its time.
    born_ns: Option<u64>,
}

/// Where an edit was made, told without asking git.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    cwd: PathBuf,
    git: Option<GitEntry>,
}

impl Place {
    /// `None` for a folder that is gone, and inside a `.git` folder, where git names no room.
    fn of(cwd: &Path) -> Option<Self> {
        let cwd = cwd.canonicalize().ok().filter(|cwd| cwd.is_dir())?;
        let git = cwd.ancestors().find_map(|folder| {
            let path = folder.join(".git");
            let meta = fs::metadata(&path).ok()?;
            let born = meta.created().ok();
            Some(GitEntry {
                dev: meta.dev(),
                ino: meta.ino(),
                born_ns: born
                    .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                    .map(|at| at.as_nanos() as u64),
                path,
            })
        });
        if git.as_ref().is_some_and(|git| cwd.starts_with(&git.path)) {
            return None;
        }
        Some(Self { cwd, git })
    }

    /// One mark for all folders that git gives one answer for: the same `.git` entry. Without one
    /// a room comes from the session's own binding, so it is one session in one folder.
    fn mark(&self, session: &str) -> String {
        let key = match &self.git {
            Some(git) => format!("{git:?}"),
            None => format!("{:?} {session}", self.cwd),
        };
        mark(&key)
    }

    /// The room that git most likely names here, read from the repository's own files as
    /// gitrepository-layout(5) describes them. It says for whom an edit may wait, and never where
    /// a note goes: that is git's own answer.
    fn likely_room(&self) -> Option<String> {
        let entry = &self.git.as_ref()?.path;
        let common = if entry.is_dir() {
            entry.clone()
        } else {
            let text = fs::read_to_string(entry).ok()?;
            let own = entry.parent()?.join(text.strip_prefix("gitdir:")?.trim());
            match fs::read_to_string(own.join("commondir")) {
                Ok(shared) => own.join(shared.trim()),
                Err(_) => own,
            }
        };
        Some(room_id(&common.canonicalize().ok()?.to_string_lossy()))
    }

    /// The folder to ask git about: the one that holds the `.git` entry, for the edit's own
    /// folder can be gone by now.
    fn folder(&self) -> &Path {
        let holder = self.git.as_ref().and_then(|git| git.path.parent());
        holder.unwrap_or(&self.cwd)
    }
}

/// What a file's name says, between its dashes, so that a hook reads only the files it can file.
const AT: usize = 0;
const VENDOR: usize = 1;
const PLACE: usize = 2;
/// The room when it is known, or `late`, or [`CAME`].
const ROOM: usize = 3;
/// [`Place::likely_room`], or `none`.
const LIKELY: usize = 4;
const WHO: usize = 5;
const CAME: &str = "came";

#[derive(Serialize, Deserialize)]
struct Record {
    v: u32,
    provider: Provider,
    session: String,
    /// The hook's own time, bit for bit: the note's key is made from it, and a number that JSON
    /// rounds would make a second note.
    at_bits: u64,
    place: Place,
    /// Known when git had answered and only a database or a peer was late.
    room: Option<(String, String)>,
    /// The vendor's process, and its start time: who may be enrolled without a hook.
    agent: Option<(u32, i64)>,
    /// `None`: only a session that came, and whose room nobody knows yet.
    edit: Option<Edit>,
}

impl Record {
    fn at(&self) -> f64 {
        f64::from_bits(self.at_bits)
    }
}

/// The hook that is running: whose it is, and where and when.
pub(super) struct Hook<'a> {
    pub keep: &'a Path,
    pub provider: Provider,
    pub session: &'a str,
    pub cwd: &'a Path,
    /// `None` when only the session's own hook may enroll it.
    pub agent: Option<(u32, i64)>,
    pub now: f64,
}

impl Hook<'_> {
    /// Leave `edit` for later. `room`: what git said, when it had answered.
    pub(super) fn defer(&self, room: Option<(&str, &str)>, edit: Option<Edit>) {
        // No edit: the scrubber refused its text, and would refuse the note.
        if edit.is_some() {
            self.leave(room, edit);
        }
    }

    /// Git was late for a session that came or spoke. Until it is in the room, an edit that
    /// another session makes alone waits for it ([`Self::waits_for_a_peer`]).
    pub(super) fn came(&self) {
        // One look at a file. A session that was in a room needs nobody to wait for it.
        if store::has_enrolled_marker(self.keep, self.session) {
            return;
        }
        let who = mark(self.session);
        for old in waiting_in(&self.keep.join(DIR)).unwrap_or_default() {
            if name_has(&old, WHO, &who) && name_has(&old, ROOM, CAME) {
                let _ = fs::remove_file(old);
            }
        }
        self.leave(None, None);
    }

    fn leave(&self, room: Option<(&str, &str)>, mut edit: Option<Edit>) {
        let Some(place) = Place::of(self.cwd) else {
            return;
        };
        // The person can have switched the Bridge off while git was being asked.
        if !scope::is_provider_enabled(self.keep, self.provider) {
            return;
        }
        let dir = self.keep.join(DIR);
        let whole = make_room(&dir);
        if let Some(edit) = edit.as_mut().filter(|_| !whole) {
            edit.without_text();
        }
        let shown_room = match (room, &edit) {
            (Some((room, _)), _) => room,
            (None, Some(_)) => "late",
            (None, None) => CAME,
        };
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let likely = place.likely_room().unwrap_or_else(|| "none".into());
        let name = format!(
            "{:016}-{}-{}-{shown_room}-{likely}-{}-{}-{}.json",
            micros(self.now),
            self.provider.as_str(),
            place.mark(self.session),
            mark(self.session),
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed),
        );
        let record = Record {
            v: VERSION,
            provider: self.provider,
            session: self.session.to_owned(),
            at_bits: self.now.to_bits(),
            place,
            room: room.map(|(room, worktree)| (room.to_owned(), worktree.to_owned())),
            agent: self.agent.filter(|_| !super::independent::requested()),
            edit,
        };
        let Ok(text) = serde_json::to_string(&record) else {
            return;
        };
        let write = || private::write_atomic(&dir.join(&name), &text, self.keep);
        // A drainer removes the empty folder, perhaps between its creation and the file's.
        if let Err(error) = write().or_else(|_| write()) {
            eprintln!("CSR: a Bridge note of an edit is lost: {error}");
        }
    }

    /// Nobody else is in `room`, and another session came to its repository while git was late.
    pub(super) fn waits_for_a_peer(&self, store: &BridgeStore, room: &str) -> bool {
        let Some(files) = waiting_in(&self.keep.join(DIR)) else {
            return false;
        };
        let (who, since) = (mark(self.session), micros(self.now - PEER_SECS));
        let came = |file: &PathBuf| {
            let at = field(file, AT).and_then(|at| at.parse::<u64>().ok());
            let here = name_has(file, LIKELY, room) || name_has(file, ROOM, room);
            here && !name_has(file, WHO, &who) && at.is_some_and(|at| at > since)
        };
        files.iter().any(came)
            && !store
                .has_other_active_peer(room, self.session, self.now)
                .unwrap_or(true)
    }

    /// In a hook that has enrolled its session: file the edits that wait in the same working tree
    /// or room, whichever session made them. `room` and `worktree` are the hook's own answer.
    pub(super) fn file_here(&self, store: &BridgeStore, (room, worktree): (&str, &str)) {
        let dir = self.keep.join(DIR);
        let Some(files) = waiting_in(&dir) else {
            return;
        };
        let Some(place) = Place::of(self.cwd) else {
            return;
        };
        let mark = place.mark(self.session);
        let until = Instant::now() + HOOK_TIME;
        for file in files
            .iter()
            .filter(|file| name_has(file, PLACE, &mark) || name_has(file, ROOM, room))
            .take(HOOK_RECORDS)
        {
            if Instant::now() >= until {
                break;
            }
            let settled = match read(file) {
                Read::Gone => false,
                Read::Unknown => true,
                Read::Record(record) => match may_tell(store, self.keep, &record, self.now) {
                    Tell::Yes(edit) => {
                        let room = match &record.room {
                            Some((room, worktree)) => (room.as_str(), worktree.as_str()),
                            None => (room, worktree),
                        };
                        tell(store, self.keep, &record, edit, room, self.now)
                    }
                    Tell::Later | Tell::Stranger => false,
                    Tell::Never => true,
                },
            };
            if settled {
                let _ = fs::remove_file(file);
            }
        }
        let _ = fs::remove_dir(&dir);
    }
}

fn micros(at: f64) -> u64 {
    (at * 1_000_000.0) as u64
}

fn mark(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..16].to_owned()
}

/// Keep the folder inside its limits. `false`: too many bytes wait, so no more text.
fn make_room(dir: &Path) -> bool {
    let files = waiting_in(dir).unwrap_or_default();
    // So few cannot be too many bytes, and their sizes need not be asked for.
    if files.len() < 16 {
        return true;
    }
    let over = (files.len() + 1).saturating_sub(MAX_RECORDS);
    for old in &files[..over] {
        let _ = fs::remove_file(old);
    }
    if over > 0 {
        eprintln!("CSR: {over} Bridge notes of edits are lost: {MAX_RECORDS} wait already");
    }
    let bytes: u64 = files[over..]
        .iter()
        .filter_map(|file| fs::metadata(file).ok())
        .map(|meta| meta.len())
        .sum();
    bytes < MAX_BYTES
}

/// The records in the order they were made. `None` when nothing was left here, which costs a
/// hook one look at a folder that is not there.
fn waiting_in(dir: &Path) -> Option<Vec<PathBuf>> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|end| end == "json"))
        .collect();
    files.sort();
    Some(files)
}

fn field(path: &Path, field: usize) -> Option<&str> {
    path.file_name()?.to_str()?.split('-').nth(field)
}

fn name_has(path: &Path, at: usize, want: &str) -> bool {
    field(path, at) == Some(want)
}

enum Read {
    Record(Box<Record>),
    /// Not a record of this engine.
    Unknown,
    /// Another process filed it, or the disk did not give it now.
    Gone,
}

fn read(path: &Path) -> Read {
    let Ok(text) = fs::read(path) else {
        return Read::Gone;
    };
    match serde_json::from_slice::<Record>(&text) {
        Ok(record) if record.v == VERSION => Read::Record(Box::new(record)),
        _ => Read::Unknown,
    }
}

/// [`file_pending_at`] with the default `<keep>`.
pub(crate) fn file_pending_default() {
    file_pending_at(&private::default_root(), store::now_secs());
}

/// Outside the hooks: file everything that waits, and give git the time it needs. One process at
/// a time. With nothing waiting it looks once at a folder that is not there.
pub(crate) fn file_pending_at(keep: &Path, now: f64) {
    let dir = keep.join(DIR);
    if scope::kill_switched() || waiting_in(&dir).is_none() {
        return;
    }
    if !scope::is_enabled(keep) {
        forget(keep, &[]);
        return;
    }
    let Ok(Some(_only)) = super::codex::reader::late_edits(keep) else {
        return;
    };
    sweep_unfinished(&dir);
    let Ok(store) = BridgeStore::open(&store::default_path(keep)) else {
        return;
    };
    let mut pass = Pass {
        store: &store,
        keep,
        now,
        deadline: room_deadline(PATIENCE),
        rooms: HashMap::new(),
    };
    let mut records = Vec::new();
    for file in waiting_in(&dir).unwrap_or_default() {
        match read(&file) {
            Read::Record(record) => records.push((file, record)),
            Read::Unknown => {
                let _ = fs::remove_file(file);
            }
            Read::Gone => {}
        }
    }
    // Everyone comes in before anything is told, so that each edit finds its readers.
    for (_, record) in &records {
        if matches!(may_tell(&store, keep, record, now), Tell::Stranger) {
            pass.enroll(record);
        }
    }
    for (file, record) in &records {
        if pass.settle(record) {
            let _ = fs::remove_file(file);
        }
    }
    let _ = fs::remove_dir(&dir);
}

#[derive(Clone)]
enum Answer {
    Room(String, String),
    /// The place is no longer what the hook saw, or it never had a room.
    NoRoom,
    Late,
}

/// One background pass. Git is asked once for each place.
struct Pass<'a> {
    store: &'a BridgeStore,
    keep: &'a Path,
    now: f64,
    deadline: Instant,
    rooms: HashMap<String, Answer>,
}

impl Pass<'_> {
    fn room(&mut self, record: &Record) -> Answer {
        if let Some((room, worktree)) = &record.room {
            return Answer::Room(room.clone(), worktree.clone());
        }
        let place = &record.place;
        let mark = place.mark(&record.session);
        if let Some(known) = self.rooms.get(&mark) {
            return known.clone();
        }
        let answer = self.ask(record);
        self.rooms.insert(mark, answer.clone());
        answer
    }

    fn ask(&self, record: &Record) -> Answer {
        let (place, folder) = (&record.place, record.place.folder());
        let still_there = || Place::of(folder).is_some_and(|now| now.git == place.git);
        if !still_there() {
            return Answer::NoRoom;
        }
        let (keep, until) = (self.keep, self.deadline);
        let found = scope::resolve_room_now(keep, folder, until).or_else(|| {
            scope::inherited_room_for_session(keep, self.store, &record.session, folder, until)
        });
        match found {
            Some((room, worktree)) if still_there() => Answer::Room(room, worktree),
            None if Instant::now() >= until => Answer::Late,
            _ => Answer::NoRoom,
        }
    }

    /// Bring in a session that git was late for in every hook so far, as its hook would have:
    /// the same process, alive, and the same checks. Else a git that always needs longer than a
    /// hook waits would keep every session out. Whatever stands in the way, nothing is dropped
    /// for it: the session's own next hook can still bring it in.
    fn enroll(&mut self, record: &Record) {
        // An independent session's Stop and a managed worker's have settings of their own in the
        // environment, which the checks would take for the other session's.
        if super::independent::requested() || std::env::var_os("CSR_BRIDGE_RUN").is_some() {
            return;
        }
        let Some(agent) = record
            .agent
            .filter(|(pid, started)| scope::is_agent_process_alive(*pid, Some(*started)))
        else {
            return;
        };
        // Without a repository the room is the parent's, and only the hook knows its parent. An
        // independent session proves who it is in its own hook.
        if record.place.git.is_none() || self.store.is_independent(&record.session).unwrap_or(true)
        {
            return;
        }
        let Answer::Room(room, worktree) = self.room(record) else {
            return;
        };
        let origin = Origin {
            provider: record.provider,
            session: record.session.clone(),
            worktree,
        };
        let (agent, at) = (Some(agent), record.at());
        let _ = super::independent::enroll_hook(self.store, &room, &origin, agent, at, None);
    }

    /// `true`: told, or never to be told.
    fn settle(&mut self, record: &Record) -> bool {
        let edit = match may_tell(self.store, self.keep, record, self.now) {
            Tell::Yes(edit) => edit,
            Tell::Later | Tell::Stranger => return false,
            Tell::Never => return true,
        };
        match self.room(record) {
            Answer::Room(room, worktree) => {
                let room = (room.as_str(), worktree.as_str());
                tell(self.store, self.keep, record, edit, room, self.now)
            }
            Answer::NoRoom => true,
            Answer::Late => false,
        }
    }
}

enum Tell<'a> {
    Yes(&'a Edit),
    /// Nobody else is in the room yet.
    Later,
    /// The session itself is not in a room yet.
    Stranger,
    Never,
}

/// Whether `record` may still be told, looked at again right before it is.
fn may_tell<'a>(store: &BridgeStore, keep: &Path, record: &'a Record, now: f64) -> Tell<'a> {
    let age = now - record.at();
    let longest = match record.edit {
        Some(_) => KEEP_SECS,
        None => PEER_SECS,
    };
    if age > longest || !scope::is_provider_enabled(keep, record.provider) {
        return Tell::Never;
    }
    let known = store.with_conn(|conn| {
        let left = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM bridge_session_opt_outs WHERE session = ?1)",
            [&record.session],
            |row| row.get::<_, bool>(0),
        )?;
        let row = conn
            .query_row(
                "SELECT provider, room FROM bridge_sessions WHERE session = ?1",
                [&record.session],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok((left, row))
    });
    let room = match known {
        Err(_) => return Tell::Later,
        Ok((false, None)) => return Tell::Stranger,
        Ok((false, Some((vendor, room)))) if vendor == record.provider.as_str() => room,
        Ok(_) => return Tell::Never,
    };
    // A session that came is in the room now: its record has done its work.
    let Some(edit) = &record.edit else {
        return Tell::Never;
    };
    let alone = !store
        .has_other_active_peer(&room, &record.session, now)
        .unwrap_or(false);
    if alone && age < PEER_SECS {
        return Tell::Later;
    }
    Tell::Yes(edit)
}

/// `false`: the database did not take it, so try again later.
fn tell(
    store: &BridgeStore,
    keep: &Path,
    record: &Record,
    edit: &Edit,
    room: (&str, &str),
    now: f64,
) -> bool {
    let when = (record.at(), now);
    let told = match edit {
        Edit::Claude { input, files } if input.subagent().is_some() => {
            claude_agents::publish_edits(store, keep, input, files, room, when)
        }
        Edit::Claude { input, files } => {
            claude::publish_edits(store, keep, input, files, room, when)
        }
        Edit::Agy { call, files } => {
            agy::publish_edits(store, keep, &record.session, call, files, room, when)
        }
    };
    told.is_ok()
}

/// The person switched the Bridge off, or some vendors: what waits of the others is not told.
pub(super) fn forget(keep: &Path, still_on: &[Provider]) {
    let dir = keep.join(DIR);
    let Some(files) = waiting_in(&dir) else {
        return;
    };
    for file in files {
        if !still_on
            .iter()
            .any(|on| name_has(&file, VENDOR, on.as_str()))
        {
            let _ = fs::remove_file(file);
        }
    }
    let _ = fs::remove_dir(&dir);
}

fn sweep_unfinished(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| {
                SystemTime::now()
                    .duration_since(at)
                    .is_ok_and(|age| age > STALE_TMP)
            });
        if old && entry.path().extension().is_some_and(|end| end == "tmp") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
#[path = "edit_spool_tests.rs"]
mod tests;

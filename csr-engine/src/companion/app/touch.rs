//! What a file tool call touches, and the note about the file it may bring: port of
//! the removed `touch.ts` and of the TypeScript companion's `claimOffer`/`offerFor` (called from the
//! `tool.call` hook).
//!
//! A note about a symbol fires only when the symbol's current span meets a line the call touches,
//! so the note mode is given the call's own words (an Edit's `old_string`, a Write's content, a
//! Read's window), not just the file: one JSON payload, `touch_payload`. The TypeScript plugin
//! pipes it to `csr-engine companion pane --note FILE --touch -`; here `note_in_process` runs the
//! same code in this process. The `tool` entry is the first group of the TypeScript's handler and
//! rewrites nothing: it claims the offer, then asks for the note apart from the call.

use super::state::{remember, show, strings, KEPT};
use crate::companion::{
    db::Db,
    note,
    paths::{self, Paths},
    relay::{
        dispatch::{handler, Ctx, Reply, Table},
        host::BoxFuture,
    },
    store::MACHINE,
};
use serde::Serialize;
use serde_json::{json, Number, Value};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

/// Bytes: a call whose input is bigger names no symbol (the note mode reads `too_big`).
pub const TOUCH_MAX: u64 = note::TOUCH_MAX;
/// Calls remembered per file, so a long session does not grow without end.
pub const ASKED_MAX: usize = 200;

/// The tools whose call is about a file.
const FILE_TOOLS: [&str; 5] = ["Read", "Edit", "Write", "MultiEdit", "NotebookEdit"];

/// The words of the call the note mode reads. Fields are in the order the TypeScript sets them, so
/// `touch_digest` hashes the text `JSON.stringify` makes.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Touch {
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_string: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace_all: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<EditOf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub too_big: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EditOf {
    pub old_string: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace_all: Option<bool>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn number(value: &Value) -> Option<Number> {
    value.as_number().cloned()
}

/// The words of the call the note mode reads, from the tool's own argument names. Nothing the call
/// writes beyond what it needs (an Edit's `new_string` stays here).
pub fn touch_of(call: &Value) -> Touch {
    let tool = match &call["tool"] {
        Value::String(tool) => tool.clone(),
        Value::Null => "undefined".to_string(),
        other => other.to_string(),
    };
    let mut touch = Touch {
        tool: tool.clone(),
        ..Touch::default()
    };
    match tool.as_str() {
        "Read" => {
            touch.offset = number(&call["offset"]);
            touch.limit = number(&call["limit"]);
        }
        "Edit" => {
            touch.old_string = text(&call["old_string"]);
            touch.replace_all = (call["replace_all"] == true).then_some(true);
        }
        "MultiEdit" if call["edits"].is_array() => {
            touch.edits = Some(
                call["edits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|edit| {
                        Some(EditOf {
                            old_string: text(&edit["old_string"])?,
                            replace_all: (edit["replace_all"] == true).then_some(true),
                        })
                    })
                    .collect(),
            );
        }
        "Write" => touch.content = text(&call["content"]),
        _ => (),
    }
    touch
}

/// The tools whose call changes the file: the note mode needs the file as it was before.
pub fn changes_file(touch: &Touch) -> bool {
    matches!(touch.tool.as_str(), "Edit" | "MultiEdit" | "Write")
}

fn units(text: &str) -> impl Iterator<Item = u32> + '_ {
    text.encode_utf16().map(u32::from)
}

/// A short name for the call, to tell an identical second call from a different one: the
/// TypeScript's hash over the UTF-16 units of the call's JSON.
pub fn touch_digest(touch: &Touch) -> String {
    let body = serde_json::to_string(touch).unwrap_or_default();
    let mut hash: u32 = 5381;
    for unit in units(&body) {
        hash = hash.wrapping_mul(33) ^ unit;
    }
    format!("{}:{}:{}", touch.tool, units(&body).count(), base36(hash))
}

fn base36(mut n: u32) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit(n % 36, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

/// The file as it was before the tool ran, as `touch_payload` is told of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Before {
    /// The call is not one that changes the file.
    Unasked,
    /// It was not there, was not a regular file, or could not be read.
    Missing,
    Text(String),
}

/// What goes to the note mode: the call, and for the tools that change the file the file as it was
/// before. A payload past `TOUCH_MAX` is replaced by one that says so.
pub fn touch_payload(touch: &Touch, before: &Before) -> String {
    let mut whole = serde_json::to_value(touch).unwrap_or(Value::Null);
    match before {
        Before::Unasked => (),
        Before::Missing => whole["before"] = Value::Null,
        Before::Text(text) => whole["before"] = json!(text),
    }
    let whole = whole.to_string();
    if whole.len() as u64 <= TOUCH_MAX {
        whole
    } else {
        too_big_payload(touch)
    }
}

#[derive(Serialize)]
struct TooBig<'a> {
    tool: &'a str,
    too_big: bool,
}

/// The payload for a call the note mode is not given: its input, or the file it would change, is
/// past `TOUCH_MAX`.
pub fn too_big_payload(touch: &Touch) -> String {
    let said = TooBig {
        tool: &touch.tool,
        too_big: true,
    };
    serde_json::to_string(&said).unwrap_or_default()
}

/// What the note mode answered: the notes, and how many notes (shift and rule) there would have
/// been for any touch. An answer from before `--touch` is a plain list: every note is a candidate.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub notes: Vec<Value>,
    pub candidates: f64,
}

pub fn parse_answer(answer: &Value) -> Option<Answer> {
    if let Some(list) = answer.as_array() {
        return Some(Answer {
            notes: list.clone(),
            candidates: list.len() as f64,
        });
    }
    let notes = answer.get("notes")?.as_array()?;
    let candidates = answer["candidates"].as_f64().unwrap_or(notes.len() as f64);
    Some(Answer {
        notes: notes.clone(),
        candidates,
    })
}

/// The calls already put to the note mode for each file, so an identical call does not ask again.
#[derive(Default)]
pub struct Asked {
    calls: HashMap<String, HashSet<String>>,
    quiet: HashSet<String>,
}

impl Asked {
    /// True when the note mode is due for this call: the file is not quiet and this exact call was
    /// not asked. Marks it asked.
    pub fn claim(&mut self, file: &str, digest: &str) -> bool {
        if self.quiet.contains(file) {
            return false;
        }
        let calls = self.calls.entry(file.to_string()).or_default();
        if calls.contains(digest) {
            return false;
        }
        if calls.len() >= ASKED_MAX {
            calls.clear();
        }
        calls.insert(digest.to_string());
        true
    }

    /// The note mode found nothing to say about the file for any call: ask no more while this
    /// engine lives.
    pub fn silence(&mut self, file: &str) {
        self.quiet.insert(file.to_string());
        self.calls.remove(file);
    }
}

/// What the offer needs of the disk, so a test can say what is there and what was read.
pub trait Files: Send + Sync {
    /// `(is a regular file, size in bytes)`; none when it is not there.
    fn stat(&self, path: &str) -> Option<(bool, u64)>;
    fn read(&self, path: &str) -> Option<String>;
}

pub struct Disk;

impl Files for Disk {
    fn stat(&self, path: &str) -> Option<(bool, u64)> {
        let info = std::fs::metadata(path).ok()?;
        Some((info.is_file(), info.len()))
    }

    fn read(&self, path: &str) -> Option<String> {
        let bytes = std::fs::read(path).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Whether the note mode is due for this call, and if so the file as it was before the tool ran: a
/// tool that changes the file may be done before the note mode starts, so the text is read here,
/// before `next`. The size is asked first, so a file past `TOUCH_MAX` is never read into memory
/// ahead of the edit: `too_big`, and the note mode is told so instead.
#[derive(Debug, PartialEq)]
pub struct Due {
    pub before: Before,
    pub too_big: bool,
}

pub async fn claim_offer(
    files: &Arc<dyn Files>,
    asked: &Mutex<Asked>,
    file: &str,
    touch: &Touch,
) -> Option<Due> {
    let claimed = {
        let mut asked = asked.lock().unwrap_or_else(|e| e.into_inner());
        asked.claim(file, &touch_digest(touch))
    };
    if !claimed {
        return None;
    }
    let due = |before, too_big| Some(Due { before, too_big });
    if !changes_file(touch) {
        return due(Before::Unasked, false);
    }
    let (files, path) = (files.clone(), file.to_string());
    let seen = tokio::task::spawn_blocking(move || match files.stat(&path) {
        Some((true, size)) if size <= TOUCH_MAX => (true, false, files.read(&path)),
        Some((true, _)) => (true, true, None),
        _ => (false, false, None),
    })
    .await
    .ok()?;
    match seen {
        (true, true, _) => due(Before::Missing, true),
        (true, false, Some(text)) => due(Before::Text(text), false),
        _ => due(Before::Missing, false),
    }
}

/// Where the notes come from: `(file, sid, payload)`, answered with the note mode's JSON, or none
/// when it failed.
pub type NoteSource = Arc<dyn Fn(String, String, String) -> BoxFuture<Option<Value>> + Send + Sync>;

/// The note mode of `csr-engine companion pane --note FILE --sid SID --touch -`, run here: the
/// payload is what that command reads on stdin.
pub fn note_in_process(paths: &Paths, file: &str, sid: &str, payload: &str) -> Option<Value> {
    let path = paths::realpath(Path::new(file));
    let root = path
        .parent()
        .and_then(|p| paths::git(p, &["rev-parse", "--show-toplevel"]));
    let mut output = note::NotesOutput::default();
    if let Some(root) = root {
        let db = Db::open(paths).ok()?;
        let raw: Value = if payload.len() as u64 > TOUCH_MAX {
            Value::Null
        } else {
            serde_json::from_str(payload).unwrap_or_default()
        };
        let touch = note::touch_of(&raw, &path);
        output = note::notes_for(&db, paths, Path::new(&root), &path, sid, None, Some(&touch));
    }
    serde_json::to_value(output).ok()
}

/// The real source: the engine's own code, on a blocking thread.
pub fn in_process() -> NoteSource {
    Arc::new(|file, sid, payload| {
        Box::pin(async move {
            let asked = move || note_in_process(&Paths::from_env(), &file, &sid, &payload);
            tokio::task::spawn_blocking(asked).await.ok().flatten()
        })
    })
}

/// Ask for the note about `file` and show the first one not seen or known. `tag` is the band's
/// label: `You should know` for a Read, `Heads up` for the rest.
pub async fn offer_for(
    cx: &Ctx,
    source: &NoteSource,
    asked: &Mutex<Asked>,
    file: &str,
    tag: &str,
    touch: &Touch,
    due: &Due,
) {
    let payload = if due.too_big {
        too_big_payload(touch)
    } else {
        touch_payload(touch, &due.before)
    };
    let Some(answered) = source(file.to_string(), cx.sid.clone(), payload).await else {
        return;
    };
    let Some(answer) = parse_answer(&answered) else {
        return;
    };
    if answer.candidates == 0. {
        asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .silence(file);
    }
    let mut skip: HashSet<String> = strings(cx, MACHINE, "seen").into_iter().collect();
    skip.extend(strings(cx, MACHINE, "known"));
    let fresh = answer
        .notes
        .iter()
        .find(|note| !note["id"].as_str().is_some_and(|id| skip.contains(id)));
    let Some(note) = fresh else { return };
    if show(cx, note, tag).unwrap_or(false) {
        let _ = remember(cx, "seen", note["id"].as_str().unwrap_or(""), KEPT);
        let _ = cx.host.call("ui.invalidate", vec![]).await;
    }
}

/// The file a tool call names: `file_path`, else a notebook's `notebook_path`.
fn file_of(e: &Value) -> Option<&str> {
    e["file_path"]
        .as_str()
        .or_else(|| e["notebook_path"].as_str())
        .filter(|file| !file.is_empty())
}

/// The `tool` entry, with the disk and the note source it uses.
pub fn register_with(t: &mut Table, source: NoteSource, files: Arc<dyn Files>) {
    let asked = Arc::new(Mutex::new(Asked::default()));
    t.on(
        "tool",
        "touch",
        handler(move |cx, e| {
            let (source, files, asked) = (source.clone(), files.clone(), asked.clone());
            async move {
                // A subagent's reads raise no note; only the main loop's file tools do.
                let tool = e["tool"].as_str().unwrap_or("");
                let main_loop = e.get("agentId").is_none_or(Value::is_null);
                let Some(file) = file_of(&e).filter(|_| main_loop && FILE_TOOLS.contains(&tool))
                else {
                    return Ok(Reply::none());
                };
                let (file, touch) = (file.to_string(), touch_of(&e));
                let Some(due) = claim_offer(&files, &asked, &file, &touch).await else {
                    return Ok(Reply::none());
                };
                let tag = if tool == "Read" {
                    "You should know"
                } else {
                    "Heads up"
                };
                // Apart from the call: `next` does not wait for the note mode.
                cx.host.detach(Box::new(move |host| {
                    Box::pin(async move {
                        let cx = Ctx { host, ..cx };
                        offer_for(&cx, &source, &asked, &file, tag, &touch, &due).await;
                    })
                }));
                Ok(Reply::none())
            }
        }),
    );
}

pub fn register(t: &mut Table) {
    register_with(t, in_process(), Arc::new(Disk));
}

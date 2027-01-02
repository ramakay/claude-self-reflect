//! What a Codex thread's rollout says about its context and its work: a bounded read of its end
//! (and of its first lines, for the first thing the person asked).

use crate::{
    bridge::codex::parse_apply_patch_paths,
    companion::{
        app::compactor::rules::{commit_in, gate_in, js_trim, rule_in},
        paths,
        send::{own_words, strip_forwards},
    },
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    sync::LazyLock,
};

/// How much of the end is read, and of the start.
const TAIL: u64 = 12 * 1024 * 1024;
const HEAD: u64 = 1024 * 1024;
/// A longer record (a picture, a compaction's whole history) is judged by its first bytes only.
const LINE_MAX: usize = 1024 * 1024;
const KEPT: usize = 12;

/// One compaction as the rollout records it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compaction {
    /// Its record's timestamp, word for word: the name CSR knows it by.
    pub key: String,
    pub at: f64,
    /// The turn it ran in.
    pub turn: Option<String>,
    pub before: Option<f64>,
    pub after: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// Tokens in context at the last request, and when that was.
    pub ctx: Option<f64>,
    pub ctx_at: f64,
    /// The window Codex works in (its own number, already less its reserve).
    pub window: Option<f64>,
    pub compactions: Vec<Compaction>,
    /// Requests of each finished turn, oldest first.
    pub requests: VecDeque<u32>,
    /// The person's own messages, newest last.
    pub said: VecDeque<String>,
    /// The last ones again, each with the turn it began.
    pub asked: Vec<(String, String)>,
    pub first_said: Option<String>,
    pub said_at: Option<f64>,
    pub rules: Vec<String>,
    /// Sentences of the person's that hold work back.
    pub paused: Vec<String>,
    pub answer: String,
    /// The plan's steps still to do: the one under way first.
    pub next: Vec<String>,
    pub files: Vec<String>,
    pub commits: Vec<String>,
    /// Signs of the last turn, for the seam.
    pub turn_edits: u64,
    pub turn_commit: Option<String>,
    pub turn_gate: bool,
    pub cwd: Option<String>,
    /// How long the file was when it was read.
    pub end: u64,
}

static PAUSED: LazyLock<regex::Regex> = LazyLock::new(|| {
    let words = "paused?|on hold|hold off|not yet|wait (?:for|until|with)|for later";
    regex::Regex::new(&format!(r"(?i-u:\b(?:{words})\b)")).unwrap()
});

fn keep_last<T: PartialEq>(list: &mut Vec<T>, item: T, most: usize) {
    list.retain(|held| *held != item);
    list.push(item);
    if list.len() > most {
        list.remove(0);
    }
}

/// The person's own words of a message: no pastes, no harness blocks, no CSR wake line.
fn person_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        _ => content
            .as_array()?
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if crate::bridge::herdr_wake::wake_id(&text).is_some() {
        return None;
    }
    let own = own_words(&strip_forwards(&text));
    let own = js_trim(&own);
    (!own.is_empty()).then(|| own.to_owned())
}

/// The words of a long text's sentence that `re` finds.
fn sentence(text: &str, re: &regex::Regex) -> Option<String> {
    text.split(['\n', '.', '!', '?', ';'])
        .map(str::trim)
        .find(|part| part.len() >= 8 && re.is_match(part))
        .map(str::to_owned)
}

#[derive(Default)]
struct Reader {
    facts: Facts,
    turn: Option<String>,
    count: u32,
    /// A compaction whose first token count after it has not come yet.
    open: bool,
}

impl Reader {
    fn line(&mut self, line: &[u8]) {
        if line.len() > LINE_MAX {
            let start = String::from_utf8_lossy(&line[..line.len().min(400)]).into_owned();
            if start.contains(r#""type":"compacted""#) {
                let stamp = start
                    .split_once(r#""timestamp":""#)
                    .and_then(|(_, rest)| rest.split_once('"'))
                    .map(|(stamp, _)| stamp.to_owned());
                self.compacted(stamp.as_deref());
            }
            return;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let p = &record["payload"];
        let stamp = record["timestamp"].as_str();
        match (record["type"].as_str(), p["type"].as_str()) {
            (Some("compacted"), _) => self.compacted(stamp),
            (Some("session_meta" | "turn_context"), _) => {
                if let Some(cwd) = p["cwd"].as_str() {
                    self.facts.cwd = Some(cwd.into());
                }
            }
            (Some("event_msg"), Some("task_started")) => {
                self.turn = p["turn_id"].as_str().map(str::to_owned);
                self.count = 0;
                self.facts.turn_edits = 0;
                self.facts.turn_commit = None;
                self.facts.turn_gate = false;
                self.window(&p["model_context_window"]);
            }
            (Some("event_msg"), Some("task_complete")) => {
                if self.count > 0 {
                    self.facts.requests.push_back(self.count);
                    if self.facts.requests.len() > 10 {
                        self.facts.requests.pop_front();
                    }
                    self.count = 0;
                }
                if let Some(text) = p["last_agent_message"].as_str() {
                    self.answered(text);
                }
            }
            (Some("event_msg"), Some("token_count")) => self.tokens(&p["info"], stamp),
            (Some("event_msg"), Some("item_completed")) => self.item(&p["item"], stamp),
            (Some("response_item"), Some("function_call" | "custom_tool_call")) => self.call(p),
            _ => (),
        }
    }

    fn window(&mut self, value: &Value) {
        if let Some(window) = value.as_f64().filter(|n| *n > 0.) {
            self.facts.window = Some(window);
        }
    }

    fn compacted(&mut self, stamp: Option<&str>) {
        let Some(stamp) = stamp else { return };
        self.facts.compactions.push(Compaction {
            key: stamp.into(),
            at: paths::epoch(stamp).unwrap_or(0.),
            turn: self.turn.clone(),
            before: self.facts.ctx,
            after: None,
        });
        if self.facts.compactions.len() > KEPT {
            self.facts.compactions.remove(0);
        }
        self.open = true;
    }

    fn tokens(&mut self, info: &Value, stamp: Option<&str>) {
        self.window(&info["model_context_window"]);
        let used = info["last_token_usage"]["total_tokens"].as_f64();
        let Some(used) = used.filter(|n| *n > 0.) else {
            return;
        };
        self.facts.ctx = Some(used);
        self.facts.ctx_at = stamp.and_then(paths::epoch).unwrap_or(0.);
        if std::mem::take(&mut self.open) {
            if let Some(last) = self.facts.compactions.last_mut() {
                last.after = Some(used);
            }
        } else {
            self.count += 1;
        }
    }

    fn answered(&mut self, text: &str) {
        self.facts.answer = text.to_owned();
        if let Some(commit) = commit_in(text) {
            keep_last(&mut self.facts.commits, commit.clone(), 4);
            self.facts.turn_commit = Some(commit);
        }
        self.facts.turn_gate |= gate_in(text);
    }

    fn item(&mut self, item: &Value, stamp: Option<&str>) {
        match item["type"].as_str() {
            Some("UserMessage") => {
                let Some(text) = person_text(&item["content"]) else {
                    return;
                };
                self.facts.said_at = stamp.and_then(paths::epoch);
                if let Some(rule) = rule_in(&text) {
                    keep_last(&mut self.facts.rules, rule, 3);
                }
                if let Some(held) = sentence(&text, &PAUSED) {
                    keep_last(&mut self.facts.paused, held, 2);
                }
                self.facts.first_said.get_or_insert_with(|| text.clone());
                if let Some(turn) = self.turn.clone() {
                    keep_last(&mut self.facts.asked, (turn, text.clone()), KEPT);
                }
                self.facts.said.push_back(text);
                if self.facts.said.len() > 2 {
                    self.facts.said.pop_front();
                }
            }
            Some("FileChange") if item["status"] == "completed" => {
                self.facts.turn_edits += 1;
                for path in item["changes"].as_object().into_iter().flatten() {
                    keep_last(&mut self.facts.files, path.0.clone(), KEPT);
                }
            }
            _ => (),
        }
    }

    fn call(&mut self, p: &Value) {
        let input = p["input"].as_str().or_else(|| p["arguments"].as_str());
        let Some(input) = input else { return };
        match p["name"].as_str() {
            Some("update_plan") => {
                let Ok(plan) = serde_json::from_str::<Value>(input) else {
                    return;
                };
                let steps = |status: &str| -> Vec<String> {
                    let steps = plan["plan"].as_array().into_iter().flatten();
                    steps
                        .filter(|s| s["status"] == status)
                        .filter_map(|s| s["step"].as_str().map(str::to_owned))
                        .collect()
                };
                self.facts.next = steps("in_progress");
                self.facts.next.extend(steps("pending"));
            }
            Some("apply_patch") => {
                for path in parse_apply_patch_paths(input) {
                    keep_last(&mut self.facts.files, path, KEPT);
                }
            }
            _ => (),
        }
    }
}

fn each_line(mut from: impl BufRead, whole: bool, mut each: impl FnMut(&[u8])) {
    let mut line = vec![];
    if !whole && from.read_until(b'\n', &mut line).is_err() {
        return;
    }
    loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            // A line still being written is read next time.
            Ok(n) if n > 0 && line.ends_with(b"\n") => each(&line),
            _ => return,
        }
    }
}

pub fn read(path: &Path) -> Option<Facts> {
    read_within(path, TAIL)
}

pub(super) fn read_within(path: &Path, tail: u64) -> Option<Facts> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok().filter(|m| m.is_file())?.len();
    let start = len.saturating_sub(tail);
    let mut first = None;
    if start > 0 {
        let mut head = Reader::default();
        each_line(BufReader::new((&mut file).take(HEAD)), true, |line| {
            if head.facts.first_said.is_none() {
                head.line(line);
            }
        });
        first = head.facts.first_said;
        file.seek(SeekFrom::Start(start)).ok()?;
    }
    let mut reader = Reader::default();
    each_line(BufReader::new(file), start == 0, |line| reader.line(line));
    let mut facts = reader.facts;
    facts.first_said = first.or(facts.first_said);
    facts.end = len;
    Some(facts)
}

/// Whether the thread was compacted after `end`: only the new bytes are read, so that it fits
/// into the last moment before a request. A file that cannot be read, or is shorter, says yes.
pub fn compacted_since(path: &Path, end: u64) -> bool {
    let news = || -> std::io::Result<bool> {
        let mut file = File::open(path)?;
        if file.metadata()?.len() < end {
            return Ok(true);
        }
        file.seek(SeekFrom::Start(end))?;
        let mut new = vec![];
        file.take(TAIL).read_to_end(&mut new)?;
        Ok(memchr::memmem::find(&new, br#""type":"compacted""#).is_some())
    };
    news().unwrap_or(true)
}

impl Facts {
    /// Requests a turn, as measured over the last turns; none before there are two.
    pub fn per_turn(&self) -> Option<f64> {
        (self.requests.len() >= 2)
            .then(|| f64::from(self.requests.iter().sum::<u32>()) / self.requests.len() as f64)
    }
    /// What the person said to begin `turn`.
    pub fn said_in(&self, turn: &str) -> Option<&str> {
        let asked = self.asked.iter().find(|(id, _)| id == turn);
        asked.map(|(_, said)| said.as_str())
    }
    pub fn last_compaction(&self) -> Option<&Compaction> {
        self.compactions.last()
    }
}

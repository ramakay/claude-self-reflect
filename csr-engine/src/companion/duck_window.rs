//! What stands between a dream and a window of the agent that neither the Bridge nor herdr knows:
//! a question the agent asked, a compaction, an open panel, and which dreams are young and open.
//! The panel's countdown and the prompt hook (`bridge::goals::duck::hook`) both ask here. Files
//! only, and of the growing ones only the end: the hook runs before each of the person's prompts.
use super::{
    dreams,
    paths::{read_json, vendor_session, Paths},
    string,
};
use crate::bridge::goals::duck::FRESH;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, SystemTime},
};

/// How much is read of a transcript's end, and of the dream log's: that is about a thousand rows
/// of it. A dream of the last hour that is further back stays where it is.
const TALK: u64 = 256 * 1024;
const LOG: u64 = 1024 * 1024;
/// The most dreams of a session that are looked at, the newest. Each one is searched for in that
/// text, and no more than ten can go in a day.
const MANY: usize = 12;
/// An open panel touches its pid file every five seconds, for as long as its loop runs or was
/// busy for two minutes. A file older than that is of a process that is gone.
const BEATS: Duration = Duration::from_secs(150);

/// Whether CSR compacts this session now or is about to: a dream must not land in between.
pub(crate) fn compacts(paths: &Paths, sid: &str, now: f64) -> bool {
    if vendor_session(sid).is_some() {
        // `companion::codex_compact` keeps its state there, and beside it a beat while it counts.
        let file = |end: &str| read_json(&paths.keep.join(format!("codex-compact/{sid}{end}")));
        let state = file(".json");
        let age = |of: &Value| now - of["at"].as_f64().unwrap_or(0.);
        return match state["state"].as_str() {
            Some("countdown") => age(&state).min(age(&file(".beat"))) <= 6.,
            Some("compacting") => age(&state) <= 300.,
            _ => false,
        };
    }
    let path = paths.keep.join("companion.db");
    path.is_file()
        && super::store::Store::at(path)
            .get(sid, "compact")
            .ok()
            .flatten()
            .is_some_and(|view| {
                let ends = view["endsAt"].as_f64().or(view["ends_at"].as_f64());
                match view["kind"].as_str() {
                    Some("countdown") => ends.is_none_or(|at| at / 1000. + 5. > now),
                    Some("compacting" | "running") => true,
                    _ => false,
                }
            })
}

/// Whether words end in a question to the person.
pub(crate) fn asks(said: &str) -> bool {
    let last = said.lines().rev().find(|l| !l.trim().is_empty());
    let marks = |c: char| c.is_whitespace() || matches!(c, '*' | '_' | '`' | ')' | '"' | '”');
    last.is_some_and(|l| l.trim_end_matches(marks).ends_with(['?', '？']))
}

/// Whether a panel that can show the countdown is open for this session. The text panel shows
/// none, and one that sleeps draws nothing.
pub(crate) fn panel_counts(paths: &Paths, sid: &str) -> bool {
    let Some(path) = paths.kept_file("panes", sid) else {
        return false;
    };
    let beats = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .map_or(true, |age| age < BEATS)
        });
    if !beats {
        return false;
    }
    let kept = read_json(&path);
    let pid = kept["pid"].as_i64().and_then(|p| i32::try_from(p).ok());
    // Signal 0 only asks whether the process is there.
    kept["counts"] == true && pid.is_some_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0)
}

/// The end of a file, oldest first. The first line may be a part of one, which is no JSON.
fn tail(path: &Path, most: u64) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let from = size.saturating_sub(most);
    file.seek(SeekFrom::Start(from))?;
    let mut raw = Vec::with_capacity((size - from) as usize);
    file.take(most).read_to_end(&mut raw)?;
    Ok(String::from_utf8(raw)
        .unwrap_or_else(|torn| String::from_utf8_lossy(torn.as_bytes()).into_owned()))
}

/// The agent's last words in a transcript of Claude Code or Codex. None: there are none near its
/// end, so nobody can say whether they are a question.
pub(crate) fn last_words(transcript: &Path) -> Option<String> {
    let text = tail(transcript, TALK).ok()?;
    text.lines().rev().find_map(words)
}

fn words(line: &str) -> Option<String> {
    if !line.contains("assistant") {
        return None;
    }
    let row: Value = serde_json::from_str(line).ok()?;
    let content = match row["type"].as_str()? {
        "assistant" if row["isSidechain"] != true => &row["message"]["content"],
        "response_item"
            if row["payload"]["type"] == "message" && row["payload"]["role"] == "assistant" =>
        {
            &row["payload"]["content"]
        }
        _ => return None,
    };
    let part = content.as_array()?.iter().rev().find_map(|part| {
        matches!(part["type"].as_str(), Some("text" | "output_text"))
            .then(|| part["text"].as_str())
            .flatten()
    })?;
    (!part.trim().is_empty()).then(|| part.to_owned())
}

/// Eligible for automatic delivery. A manual attempt stays out of Auto even when its
/// draft was cleared or expired; the person can still rate it or press Ask again.
pub(crate) fn is_open(dream: &Value) -> bool {
    ["answer", "label", "duck", "verdict"]
        .iter()
        .all(|said| dream[*said].is_null())
}

/// This session's dreams of the last hour, the newest first. `sid` as the log has it:
/// `codex:<id>` for Codex.
pub(crate) fn recent_dreams(paths: &Paths, sid: &str, now: f64) -> Vec<Value> {
    let path = paths.keep.join("dreams.jsonl");
    // Most prompts end here: nothing was written for an hour.
    let quiet = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .map_or(true, |at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age.as_secs_f64() > FRESH)
        });
    if quiet {
        return Vec::new();
    }
    let Ok(text) = tail(&path, LOG) else {
        return Vec::new();
    };
    let mut rows: BTreeMap<usize, Value> = lines_with(&text, sid).collect();
    let dreamt = |d: &&Value| d["kind"] == "dream" && d["session"] == sid;
    let mut ids: Vec<String> = rows
        .values()
        .rev()
        .filter(dreamt)
        .map(|d| string(&d["id"]).to_owned())
        .filter(|id| !id.is_empty())
        .take(MANY)
        .collect();
    // A person can Ask on an older card. Its newly written delivery row must still lead
    // the prompt hook to the stored draft even when the dream is outside the usual newest set.
    let draft = rows
        .values()
        .rev()
        .find(|row| row["kind"] == "duck" && row["session"] == sid)
        .filter(|row| matches!(row["state"].as_str(), Some("in_prompt" | "unsure")))
        .map(|row| json!({"id":row["id"],"session":sid,"duck":row["state"],"at":row["at"]}));
    if let Some(draft) = &draft {
        let id = string(&draft["id"]);
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    // An answer names the dream, not always the session.
    for id in &ids {
        rows.extend(lines_with(&text, id));
    }
    let rows: Vec<Value> = rows.into_values().collect();
    let mut found = dreams::load_dream_log(&rows, "");
    found.retain(|d| {
        d["session"] == sid
            && ids.iter().any(|id| d["id"] == id.as_str())
            && (d["duck"] == "in_prompt"
                || d["duck"] == "unsure"
                || d["at"]
                    .as_f64()
                    .is_some_and(|at| (0.0..=FRESH).contains(&(now - at))))
    });
    if let Some(draft) = draft.filter(|row| !found.iter().any(|d| d["id"] == row["id"])) {
        found.push(draft);
    }
    found
}

/// The repository a dream of the last hours was dreamed for, as the log has it.
pub(crate) fn repo_of(paths: &Paths, dream: &str) -> Value {
    let text = tail(&paths.keep.join("dreams.jsonl"), LOG).unwrap_or_default();
    let mut rows = lines_with(&text, dream);
    rows.find(|(_, row)| row["kind"] == "dream" && row["id"] == dream)
        .map_or(Value::Null, |(_, row)| row["repo"].clone())
}

/// The rows that hold these words, each with its place. The text is searched as one: a look at
/// every line would cost more than the hook may.
fn lines_with<'a>(text: &'a str, words: &'a str) -> impl Iterator<Item = (usize, Value)> + 'a {
    let mut read = 0;
    text.match_indices(words).filter_map(move |(at, _)| {
        if at < read {
            return None;
        }
        let from = text[..at].rfind('\n').map_or(0, |n| n + 1);
        read = text[at..].find('\n').map_or(text.len(), |n| at + n + 1);
        let row = serde_json::from_str(text[from..read].trim_end()).ok()?;
        Some((from, row))
    })
}

#[cfg(test)]
#[path = "duck_window_tests.rs"]
mod tests;

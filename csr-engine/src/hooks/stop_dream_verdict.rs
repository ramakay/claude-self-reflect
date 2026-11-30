//! Stop hook, verdict capture: a turn whose prompt forwarded a dream the dreamer sent queues the
//! reply for a verdict.
//!
//! The hook never calls a model and never blocks. When the prompt that opened the turn carries a
//! dream (CSR's own "dreamer asked this while you worked" forward, matched to a dream in the dream
//! log by `dream_sent`), one job row `{dream_id, by:"claude", reply, repo, at}` goes to
//! `<keep>/dream-verdict-queue.jsonl` (`companion::dream_verdict_queue`). The dreamer's look loop
//! reads the queue, asks the reader and records the verdict. Any failure here is swallowed and
//! counted in the `dream_verdict_queue_errors` meta counter.
//!
//! The reply is the Stop input's `last_assistant_message` (Claude Code 2.1.47 and later), else
//! the transcript's closing assistant text. A transcript whose opening prompt is newer than a
//! detached Stop (`bridge_stop_at`) is another turn's, and queues nothing. Subagents queue
//! nothing. `CSR_NO_DREAM_VERDICT=1` queues nothing (with `CSR_NO_DREAMING=1` no dream is ever
//! sent, so none matches).

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use serde_json::Value;

use super::HookInput;
use crate::companion::{
    app::dreamer::text::{dream_sent, DREAMER_SAID, DREAMER_SAID_OLD},
    dream_verdict_queue::{self as queue, Job},
    paths,
};

/// How much of the transcript's end is read to find the turn's opening prompt.
const TAIL_BYTES: u64 = 8 * 1024 * 1024;

/// The turn the transcript's tail ends with.
#[derive(Debug, PartialEq)]
struct Turn {
    /// The prompt that opened it.
    prompt: String,
    /// When that prompt was written, in seconds.
    prompt_at: Option<f64>,
    /// The closing assistant text, when the transcript holds one.
    reply: Option<String>,
}

/// Queue a verdict job for this Stop, if its turn answers a sent dream. Never fails the hook: an
/// error or a panic is counted and swallowed.
pub fn on_stop(engine: &crate::engine::Engine, db_path: &Path, input: &HookInput) {
    let keep = crate::bridge::claude::keep_for_db(db_path);
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        queue_at(&keep, input, paths::now())
    }));
    if !matches!(ran, Ok(Ok(_))) {
        let _ = engine
            .storage()
            .bump_meta_counter_by(queue::ERROR_COUNTER, 1);
    }
}

/// Injectable core of [`on_stop`]. True when a job was queued.
pub fn queue_at(keep: &Path, input: &HookInput, now: f64) -> io::Result<bool> {
    if queue::disabled() || input.subagent().is_some() {
        return Ok(false);
    }
    let Some(path) = input
        .transcript_path
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_file())
    else {
        return Ok(false);
    };
    let Some(turn) = last_turn(path)? else {
        return Ok(false);
    };
    if !turn.prompt.contains(DREAMER_SAID) && !turn.prompt.contains(DREAMER_SAID_OLD) {
        return Ok(false);
    }
    if let (Some(stop), Some(wrote)) = (input.bridge_stop_at, turn.prompt_at) {
        if wrote > stop {
            return Ok(false);
        }
    }
    let reply = input
        .last_assistant_message
        .clone()
        .filter(|text| !text.trim().is_empty())
        .or(turn.reply)
        .filter(|text| !text.trim().is_empty());
    let Some(reply) = reply else {
        return Ok(false);
    };
    let log = std::fs::read_to_string(keep.join("dreams.jsonl")).unwrap_or_default();
    let dreams = queue::read_dreams(&log);
    let Some(dream) = dream_sent(&turn.prompt, &dreams) else {
        return Ok(false);
    };
    if queue::has_verdict(&log, &dream.id) {
        return Ok(false);
    }
    let reply = queue::cap_reply(&crate::redact::redact_secrets(&reply));
    let job = Job {
        dream_id: dream.id.clone(),
        by: "claude".into(),
        reply,
        repo: dream.repo.clone(),
        at: now,
        tries: 0,
    };
    queue::enqueue(keep, &job, now)
}

/// The last turn in the transcript's tail: its opening prompt, and the closing assistant text.
fn last_turn(path: &Path) -> io::Result<Option<Turn>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if start > 0 {
        lines.next(); // a tail cut from the middle starts inside a row
    }
    let rows: Vec<Value> = lines
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let mut reply = None;
    for row in rows.iter().rev() {
        if row["isSidechain"] == true || row["isMeta"] == true {
            continue;
        }
        let message = &row["message"];
        match row["type"].as_str() {
            Some("assistant") if reply.is_none() && message["stop_reason"] != "tool_use" => {
                reply = text_of(&message["content"]).filter(|t| !t.trim().is_empty());
            }
            Some("user") => {
                if let Some(prompt) = text_of(&message["content"]).filter(|t| !t.trim().is_empty())
                {
                    let prompt_at = row["timestamp"]
                        .as_str()
                        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                        .map(|at| at.timestamp_millis() as f64 / 1000.);
                    return Ok(Some(Turn {
                        prompt,
                        prompt_at,
                        reply,
                    }));
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

/// A message's text; none for a tool result row, which is not a prompt.
fn text_of(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    let blocks = content.as_array()?;
    if blocks.iter().any(|b| b["type"] == "tool_result") {
        return None;
    }
    let parts: Vec<&str> = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::app::dreamer::text::ask_claude;
    use serde_json::json;
    use std::io::Write;

    const LINE: &str = "What if the notes also read your side branches?";
    const SENT_AT: f64 = 1_791_547_200.;

    fn transcript(dir: &Path, rows: &[Value]) -> std::path::PathBuf {
        let path = dir.join("sess.jsonl");
        let mut file = File::create(&path).unwrap();
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
        path
    }

    fn input(path: &Path, reply: Option<&str>) -> HookInput {
        HookInput {
            session_id: Some("sess".into()),
            transcript_path: Some(path.to_string_lossy().into_owned()),
            last_assistant_message: reply.map(str::to_string),
            ..Default::default()
        }
    }

    fn log(keep: &Path) {
        let row = json!({"kind":"dream","id":"dream:abc:123","line":LINE,"at":SENT_AT,
            "session":"sess","repo":"/work/repo"});
        std::fs::write(keep.join("dreams.jsonl"), format!("{row}\n")).unwrap();
    }

    fn jobs(keep: &Path) -> Vec<Value> {
        std::fs::read_to_string(keep.join(queue::QUEUE_FILE))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn milestone_t2_3_stop_hook_queues_verdict_for_sent_dream() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        log(&keep);
        let sent = ask_claude(
            LINE,
            "Notes could follow side branches",
            "CSR only checks main.",
        );
        let reply = "That is already done: the notes read every branch since 09-21.";
        let path = transcript(
            dir.path(),
            &[
                json!({"type":"user","message":{"content":sent}}),
                json!({"type":"assistant","message":{"stop_reason":"tool_use","content":[
                    {"type":"text","text":"Let me check."},{"type":"tool_use","id":"t","name":"Read","input":{}}]}}),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"ok"}]}}),
                json!({"type":"assistant","message":{"stop_reason":"end_turn","content":[
                    {"type":"text","text":reply}]}}),
            ],
        );
        // The Stop input's own reply is used; the transcript says the same.
        assert!(queue_at(&keep, &input(&path, Some(reply)), 1000.).unwrap());
        let rows = jobs(&keep);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["dream_id"], "dream:abc:123");
        assert_eq!(rows[0]["by"], "claude");
        assert_eq!(rows[0]["reply"], reply);
        assert_eq!(rows[0]["repo"], "/work/repo");
        assert_eq!(rows[0]["at"], 1000.);
        // The same turn stopping again queues nothing more.
        assert!(!queue_at(&keep, &input(&path, None), 1001.).unwrap());
        assert_eq!(jobs(&keep).len(), 1);

        // A turn with no dream queues nothing, and neither does a forward the dreamer never sent.
        let plain = transcript(
            dir.path(),
            &[
                json!({"type":"user","message":{"content":"Please fix the build."}}),
                json!({"type":"assistant","message":{"stop_reason":"end_turn","content":[
                    {"type":"text","text":"Fixed."}]}}),
            ],
        );
        let other = tempfile::tempdir().unwrap();
        let other_keep = other.path();
        assert!(!queue_at(other_keep, &input(&plain, Some("Fixed.")), 1002.).unwrap());
        assert!(!queue::exists(other_keep));
        let stranger = ask_claude("What if the moon fell?", "Moon", "Reasoning.");
        let forged = transcript(
            other.path(),
            &[json!({"type":"user","message":{"content":stranger}})],
        );
        log(other_keep);
        assert!(!queue_at(other_keep, &input(&forged, Some("No.")), 1003.).unwrap());
        assert!(!queue::exists(other_keep));
    }
}

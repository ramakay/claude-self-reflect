//! Rebuild the current Claude chapter from complete transcript rows. Only a cursor
//! is persisted. A replacement, truncation or compaction starts a new thread.
use crate::import::contamination::{is_csr_tool_payload, remove_hook_wrappers};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub(super) const CAP: usize = 150_000;
// Bound work even when the tail consists entirely of images or discarded tool output.
const MAX_RAW: u64 = 2 * 1024 * 1024;

pub(crate) fn clean(text: &str) -> String {
    if is_csr_tool_payload(text) || crate::extraction::provenance::is_csr_emission(text) {
        return String::new();
    }
    let text = remove_hook_wrappers(text, &mut 0);
    crate::bridge::sanitize::scrub_bridge_text(&text)
        .map(|(cleaned, _)| cleaned)
        .unwrap_or_default()
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub(super) struct Cursor {
    end: u64,
    digest: String,
    #[serde(default)]
    tools: HashSet<String>,
    #[serde(default)]
    turn: usize,
}

#[derive(Default)]
struct Window {
    lines: VecDeque<String>,
    asked: VecDeque<String>,
    size: usize,
    full: bool,
    model_steps: u64,
}

impl Window {
    fn push(&mut self, role: &str, text: &str, limit: usize) {
        let text = clean(text);
        if text.trim().is_empty() {
            return;
        }
        let clipped: String = if limit == CAP && text.len() > CAP - 80 {
            self.full = true;
            text[text.ceil_char_boundary(text.len() - (CAP - 80))..].to_owned()
        } else {
            text.chars().take(limit).collect()
        };
        let line = format!("{role}: {clipped}\n");
        self.size += line.len();
        self.lines.push_back(line);
        while self.size > CAP {
            self.full = true;
            self.size -= self.lines.pop_front().unwrap().len();
        }
    }
}

pub(super) struct View {
    pub text: String,
    pub cursor: Cursor,
    pub resumed: bool,
    pub asked: VecDeque<String>,
    pub reply_digest: blake3::Hash,
    pub settled: bool,
    pub reply_last: bool,
    pub model_steps: u64,
}

impl View {
    /// The agy mirror can omit tool-result rows. For a native session require a closing reply
    /// and a quiet database. Codex's live rollout carries explicit start and completion events.
    pub(super) fn settled_for(
        &self,
        provider: crate::bridge::item::Provider,
        sources: &[std::path::PathBuf],
        now: f64,
    ) -> bool {
        use crate::bridge::item::Provider;
        match provider {
            Provider::Codex => {
                self.settled
                    && sources
                        .iter()
                        .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl") && p.is_file())
                        .all(|p| codex_turn_ended(p))
            }
            Provider::Pi => false,
            Provider::Agy => {
                self.reply_last
                    && sources
                        .iter()
                        .filter(|p| {
                            p.extension()
                                .is_some_and(|ext| ext == "db" || ext == "db-wal")
                                && p.is_file()
                        })
                        .all(|p| {
                            p.metadata()
                                .ok()
                                .and_then(|m| m.modified().ok())
                                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                                .is_some_and(|at| now - at.as_secs_f64() >= 15.)
                        })
            }
            Provider::Claude => false,
        }
    }
}

fn codex_turn_ended(path: &Path) -> bool {
    latest_codex_event(path, |payload| match payload["type"].as_str()? {
        "task_started" => Some(false),
        "task_complete" => Some(true),
        _ => None,
    })
    .unwrap_or(false)
}

fn latest_codex_event<T>(path: &Path, mut pick: impl FnMut(&Value) -> Option<T>) -> Option<T> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(256 * 1024);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![];
    file.take(len - start).read_to_end(&mut bytes).ok()?;
    bytes.rsplit(|b| *b == b'\n').find_map(|line| {
        let row: Value = serde_json::from_slice(line).ok()?;
        (row["type"] == "event_msg")
            .then(|| pick(&row["payload"]))
            .flatten()
    })
}

/// Codex reports cumulative and most recent model spend. A vendor mirror may lack this event.
pub(super) fn codex_usage(sources: &[std::path::PathBuf]) -> Option<(f64, f64)> {
    sources
        .iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
        .find_map(|path| {
            latest_codex_event(path, |payload| {
                if payload["type"] != "token_count" {
                    return None;
                }
                let info = &payload["info"];
                Some((
                    info["total_token_usage"]["total_tokens"].as_u64()? as f64,
                    info["last_token_usage"]["total_tokens"].as_u64()? as f64,
                ))
            })
        })
}

// Tool arguments sometimes contain message blocks themselves (for example a
// forwarded multimodal request). Apply the text policy before serializing them.
fn clean_input(value: &mut Value) {
    if matches!(
        value.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking" | "image" | "image_url")
    ) {
        *value = Value::Null;
        return;
    }
    match value {
        Value::String(s) => *s = clean(s),
        Value::Array(items) => items.iter_mut().for_each(clean_input),
        Value::Object(fields) => fields.values_mut().for_each(clean_input),
        _ => {}
    }
}

pub(super) fn read(path: &Path, previous: Option<&Cursor>) -> io::Result<View> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let previous = match previous {
        Some(c)
            if c.end <= len && len - c.end <= MAX_RAW && anchor(&mut file, c.end)? == c.digest =>
        {
            Some(c)
        }
        _ => None,
    };
    let mut span = CAP as u64;
    loop {
        let start = previous.map_or_else(|| len.saturating_sub(span), |c| c.end);
        file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
        let mut raw = Vec::new();
        (&mut file)
            .take(len - start.saturating_sub(1))
            .read_to_end(&mut raw)?;
        // At an arbitrary seek offset the first bytes can be the middle of a JSON row.
        let skip = if start == 0 {
            0
        } else {
            raw.iter()
                .position(|b| *b == b'\n')
                .map_or(raw.len(), |i| i + 1)
        };
        let mut end = if previous.is_some() { start } else { 0 };
        let mut offset = start.saturating_sub(1) + skip as u64;
        let mut window = Window::default();
        let mut resumed = previous.is_some();
        let mut boundary = false;
        let mut tools = previous.map_or_else(HashSet::new, |c| c.tools.clone());
        let mut turn = previous.map_or(0, |c| c.turn);
        for line in raw[skip..].split_inclusive(|b| *b == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            offset += line.len() as u64;
            end = offset;
            let Ok(row) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if row["type"] == "system" && row["subtype"] == "compact_boundary" {
                boundary = true;
                resumed = false;
                window = Window::default();
                tools.clear();
                turn = 0;
                if let Some(summary) = row["content"].as_str() {
                    window.push("Compaction", summary, CAP);
                }
            } else if row["isSidechain"] != true {
                add_row(&row, &mut tools, &mut turn, &mut window);
            }
        }
        if previous.is_some() || start == 0 || boundary || window.full || span == MAX_RAW {
            let mut replies = blake3::Hasher::new();
            for line in &window.lines {
                if !line.starts_with("Turn ") {
                    replies.update(line.as_bytes());
                }
            }
            return Ok(View {
                settled: tools.is_empty()
                    && window
                        .lines
                        .back()
                        .is_some_and(|line| line.starts_with("Assistant: ")),
                reply_last: window
                    .lines
                    .back()
                    .is_some_and(|line| line.starts_with("Assistant: ")),
                model_steps: window.model_steps,
                text: window.lines.into_iter().collect(),
                asked: window.asked,
                reply_digest: replies.finalize(),
                cursor: Cursor {
                    end,
                    digest: anchor(&mut file, end)?,
                    tools,
                    turn,
                },
                resumed,
            });
        }
        span = (span * 2).min(MAX_RAW);
    }
}

// Check the file identity and the bytes immediately before the last complete row.
// Legacy full-prefix hashes simply cause one cold seed after upgrade.
fn anchor(file: &mut File, end: u64) -> io::Result<String> {
    let metadata = file.metadata()?;
    let start = end.saturating_sub(4096);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (end - start) as usize];
    file.read_exact(&mut tail)?;
    Ok(format!(
        "{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        blake3::hash(&tail)
    ))
}

fn add_row(row: &Value, tools: &mut HashSet<String>, turn: &mut usize, window: &mut Window) {
    let user = row["type"] == "user";
    let summary = user && row["isCompactSummary"] == true;
    let harness = row["promptSource"] == "system"
        || matches!(
            row["origin"]["kind"].as_str(),
            Some("task-notification" | "peer")
        );
    if user && harness && !summary {
        return;
    }
    if (!user && row["type"] != "assistant") || (row["isMeta"] == true && !summary) {
        return;
    }
    let content = &row["message"]["content"];
    if !user && !content.is_null() {
        window.model_steps += 1;
    }
    let mut first = true;
    let mut text = |s: &str, window: &mut Window| {
        if summary {
            window.push("Compaction summary", s, CAP);
        } else if user {
            let own = super::super::send::own_words(&clean(s));
            if !own.trim().is_empty() && !own.trim_start().starts_with('<') {
                if first {
                    *turn += 1;
                    first = false;
                    if window.asked.len() == 3 {
                        window.asked.pop_front();
                    }
                    window.asked.push_back(own.chars().take(2048).collect());
                }
                window.push(&format!("Turn {turn} user"), &own, CAP);
            }
        } else {
            window.push("Assistant", s, CAP);
        }
    };
    if let Some(s) = content.as_str() {
        text(s, window);
    }
    for block in content.as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => text(block["text"].as_str().unwrap_or(""), window),
            Some("tool_use") if !user => {
                let name = block["name"].as_str().unwrap_or("");
                if !name.is_empty() && !crate::import::is_csr_tool_use(block, name) {
                    if let Some(id) = block["id"].as_str() {
                        tools.insert(id.to_owned());
                    }
                    let mut input = block["input"].clone();
                    clean_input(&mut input);
                    super::super::private::redact_value(&mut input);
                    window.push(
                        &format!("Tool {}", clean(name).chars().take(160).collect::<String>()),
                        &input.to_string(),
                        200,
                    );
                }
            }
            Some("tool_result")
                if user && tools.remove(block["tool_use_id"].as_str().unwrap_or("")) =>
            {
                let result = &block["content"];
                let body = result.as_str().map(str::to_owned).unwrap_or_else(|| {
                    result
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|b| b["type"] == "text")
                        .filter_map(|b| b["text"].as_str())
                        .map(clean)
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                window.push("Tool result", &body, 400);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_codex_requires_a_completed_turn_and_reads_real_spend_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture.jsonl");
        let token = serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":4000},"last_token_usage":{"total_tokens":300}}}});
        let started = serde_json::json!({"type":"event_msg","payload":{"type":"task_started"}});
        let completed = serde_json::json!({"type":"event_msg","payload":{"type":"task_complete"}});
        std::fs::write(&path, format!("{token}\n{started}\n")).unwrap();
        assert!(!codex_turn_ended(&path));
        assert_eq!(
            codex_usage(std::slice::from_ref(&path)),
            Some((4000., 300.))
        );
        std::fs::write(&path, format!("{token}\n{started}\n{completed}\n")).unwrap();
        assert!(codex_turn_ended(&path));
    }
    use std::{
        io::Write,
        time::{Duration, Instant},
    };

    #[test]
    fn neon_reader_scrubs_authorization_header() {
        let marker = "Synthetic_Bearer-314159";
        let cleaned = clean(&format!(
            "request\nAuthorization: Bearer {marker}\nresponse"
        ));
        assert!(
            !cleaned.contains(marker),
            "authorization text reached the reader"
        );
        assert!(cleaned.contains("response"));
    }

    #[test]
    fn neon_reader_scrubs_inline_environment_assignment() {
        let marker = "Synthetic_Env-271828";
        let cleaned = clean(&format!("run API_TOKEN={marker} then continue"));
        assert!(
            !cleaned.contains(marker),
            "environment value reached the reader"
        );
        assert!(cleaned.contains("then continue"));
    }

    #[test]
    fn neon_reader_scrubs_private_text() {
        let marker = "synthetic-private-reader-935";
        let cleaned = clean(&format!("before <private>\n{marker}</private> after"));
        assert!(!cleaned.contains(marker), "private text reached the reader");
        assert!(cleaned.contains("after"));
    }

    #[test]
    fn large_cold_tail_and_warm_cursor_skip_history_and_partial_rows() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(136 * 1024 * 1024).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        writeln!(
            file,
            "\n{}",
            serde_json::json!({"type":"user","message":{"content":"Cold end"}})
        )
        .unwrap();
        let complete = file.stream_position().unwrap();
        write!(file, r#"{{"type":"user","message":{{"content":"Warm"#).unwrap();
        let start = Instant::now();
        let cold = read(file.path(), None).unwrap();
        assert_eq!(cold.cursor.end, complete);
        assert!(cold.text.contains("Cold end"));
        assert!(start.elapsed() < Duration::from_secs(2));
        writeln!(file, r#" delta"}}}}"#).unwrap();
        let warm = read(file.path(), Some(&cold.cursor)).unwrap();
        assert!(warm.resumed);
        assert_eq!(warm.text, "Turn 2 user: Warm delta\n");
        writeln!(
            file,
            r#"{{"type":"system","subtype":"compact_boundary","content":"New chapter"}}"#
        )
        .unwrap();
        let next = read(file.path(), Some(&warm.cursor)).unwrap();
        assert!(!next.resumed);
        assert_eq!(next.text, "Compaction: New chapter\n");
    }
}

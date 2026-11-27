//! Rebuild the current Claude chapter from complete transcript rows. Only a cursor
//! is persisted. A replacement, truncation or compaction starts a new thread.
use crate::import::contamination::{is_csr_tool_payload, remove_hook_wrappers};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    io::{self, BufRead, BufReader},
    path::Path,
};

const CAP: usize = 240_000;

pub(crate) fn clean(text: &str) -> String {
    if is_csr_tool_payload(text) || crate::extraction::provenance::is_csr_emission(text) {
        return String::new();
    }
    let text = remove_hook_wrappers(text, &mut 0);
    crate::redact::redact_secrets(&text).into_owned()
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub(super) struct Cursor {
    end: u64,
    digest: String,
}

#[derive(Default)]
struct Window {
    lines: VecDeque<String>,
    size: usize,
}

impl Window {
    fn push(&mut self, role: &str, text: &str, limit: usize) {
        let text = clean(text);
        if text.trim().is_empty() {
            return;
        }
        let clipped: String = if limit == CAP && text.len() > CAP - 80 {
            text[text.ceil_char_boundary(text.len() - (CAP - 80))..].to_owned()
        } else {
            text.chars().take(limit).collect()
        };
        let line = format!("{role}: {clipped}\n");
        self.size += line.len();
        self.lines.push_back(line);
        while self.size > CAP {
            self.size -= self.lines.pop_front().unwrap().len();
        }
    }
}

pub(super) struct View {
    pub text: String,
    pub cursor: Cursor,
    pub resumed: bool,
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
    let mut reader = BufReader::new(File::open(path)?);
    let mut raw = Vec::new();
    let mut hash = blake3::Hasher::new();
    let mut end = 0;
    let mut window = Window::default();
    let mut resumed = false;
    let mut tools = HashSet::new();
    let mut turn = 0;
    loop {
        raw.clear();
        if reader.read_until(b'\n', &mut raw)? == 0 || !raw.ends_with(b"\n") {
            break;
        }
        hash.update(&raw);
        end += raw.len() as u64;
        if let Ok(row) = serde_json::from_slice::<Value>(&raw) {
            if row["type"] == "system" && row["subtype"] == "compact_boundary" {
                resumed = false;
                window = Window::default();
                tools.clear();
                if let Some(summary) = row["content"].as_str() {
                    window.push("Compaction", summary, CAP);
                }
            } else if row["isSidechain"] != true {
                add_row(&row, &mut tools, &mut turn, &mut window);
            }
        }
        if previous.is_some_and(|c| c.end == end && c.digest == hash.finalize().to_hex().as_str()) {
            resumed = true;
            window = Window::default();
        }
    }
    Ok(View {
        text: window.lines.into_iter().collect(),
        cursor: Cursor {
            end,
            digest: hash.finalize().to_hex().to_string(),
        },
        resumed,
    })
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

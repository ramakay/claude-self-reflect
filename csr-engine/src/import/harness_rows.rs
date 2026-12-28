//! Rows Claude Code writes into the user channel itself. Nobody typed them, so
//! none may carry a person's authority. The importer drops some of them whole,
//! cuts a loaded skill's body down to a marker, and files the rest under
//! [`crate::provenance::HARNESS_CHANNEL`], each in a chunk of its own.

use std::collections::HashSet;

use serde_json::Value;

use crate::provenance::Speaker;

/// How a loaded skill's `SKILL.md` body opens. Claude Code writes the whole
/// body as an `isMeta` user row when the Skill tool runs or a person types the
/// skill's slash command.
const SKILL_BODY_PREFIX: &str = "Base directory for this skill:";

/// How the Skill tool's own one-line result opens. It stays in the index.
const SKILL_LAUNCH_PREFIX: &str = "Launching skill:";

/// Longest skill name a marker carries.
const SKILL_NAME_CHARS: usize = 64;

/// Meta key of the running total of skill bodies kept out of the index.
pub(crate) const SKILL_BODIES_SUPPRESSED_KEY: &str = "skill_bodies_suppressed";

/// What the sanitizer does with a row's prose. Tool blocks are judged on their own.
#[derive(Clone, Copy)]
pub(super) enum RowText {
    Keep {
        scrub_wrappers: bool,
    },
    /// The harness wrote this row into the user channel; nobody typed it.
    Drop,
}

/// `isMeta: true` at the top level: Claude Code wrote the row, not a person.
pub(super) fn is_meta_row(message: &Value) -> bool {
    message.get("isMeta").and_then(Value::as_bool) == Some(true)
}

/// Rows whose prose is not indexed at all: task notifications, messages from
/// peer sessions, idle notices. Indexed as prose they came back as the owner's
/// own history. A coordinator's message to a subagent
/// (`origin.kind == "coordinator"`) is a real instruction and stays.
pub(super) fn is_harness_written_row(message: &Value) -> bool {
    let prompt_source = message.get("promptSource").and_then(Value::as_str);
    let origin = message
        .get("origin")
        .and_then(|origin| origin.get("kind"))
        .and_then(Value::as_str);
    prompt_source == Some("system") || matches!(origin, Some("task-notification" | "peer"))
}

/// Keeps a loaded skill's body out of a hidden row, one content place at a
/// time. The body is reference text for the model, tens of kilobytes a load.
/// When the Skill tool's own result line is in the transcript, that line
/// already says which skill ran and the body goes whole; a body with no such
/// line (a typed slash command, a reload) leaves one short marker instead, so
/// the load does not vanish. A person who pastes a skill body into a prompt
/// typed that row: it has no `isMeta` and is left alone.
#[derive(Default)]
pub(super) struct SkillBodyCut {
    /// `isMeta`: Claude Code wrote the row.
    hidden: bool,
    /// The Skill tool's own result line is in the transcript.
    launched: bool,
    /// One of the row's content places held a body.
    held: bool,
}

impl SkillBodyCut {
    /// Read the row before the sanitizer changes it. Only a user row can hold
    /// a body or a Skill launch line; nothing is read from any other row.
    pub(super) fn begin(message: &Value, user_row: bool, launches: &mut HashSet<String>) -> Self {
        if !user_row {
            return Self::default();
        }
        note_skill_launches(message, launches);
        let launched = message
            .get("sourceToolUseID")
            .and_then(Value::as_str)
            .is_some_and(|id| launches.contains(id));
        Self {
            hidden: is_meta_row(message),
            launched,
            held: false,
        }
    }

    /// Cut a body out of one content place, after the sanitizer has scrubbed
    /// that place and before the secret scrub. By then a CSR wrapper in front
    /// of the body is gone and counted, and a row the harness wrote for another
    /// reason is already empty, so it stays dropped and gets no marker. Each
    /// place is judged on its own text: a body the extractor does not read is
    /// cut as well. `read` says the extractor reads this place; a body with no
    /// launch line leaves its marker there, where the index would have read
    /// the body. Tool blocks stay.
    pub(super) fn cut(&mut self, content: &mut Value, read: bool) {
        // Most rows are not hidden: leave before the place's text is copied out.
        if !self.hidden {
            return;
        }
        let body = place_text(content);
        if !body.trim_start().starts_with(SKILL_BODY_PREFIX) {
            return;
        }
        self.held = true;
        clear_text(content);
        if !read || self.launched {
            return;
        }
        let marker = format!("[skill loaded: {}]", skill_name(&body));
        match content {
            Value::Array(items) => {
                items.insert(0, serde_json::json!({"type": "text", "text": marker}));
            }
            Value::String(text) => *text = marker,
            _ => {}
        }
    }

    /// How many bodies the row held: 0 or 1.
    pub(super) fn count(&self) -> usize {
        usize::from(self.held)
    }
}

/// The prose one content place holds, joined as the extractor joins it.
fn place_text(content: &Value) -> String {
    let Some(items) = content.as_array() else {
        return content.as_str().unwrap_or_default().to_string();
    };
    let texts: Vec<&str> = items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .collect();
    texts.join("\n")
}

/// Which of a row's two content places `extract_message_text_raw` reads:
/// `true` for the `content` under `message`, `false` for the top-level
/// `content`. Its order is the block list under `message`, else the top-level
/// string, else the string under `message`.
pub(super) fn reads_nested_content(message: &Value) -> bool {
    let nested = message.get("message").and_then(|m| m.get("content"));
    let top_string = message.get("content").is_some_and(Value::is_string);
    nested.is_some_and(Value::is_array) || !top_string
}

/// One of the two places a row holds content: under `message` (`nested`), or
/// at the top level.
pub(super) fn content_place(message: &mut Value, nested: bool) -> Option<&mut Value> {
    if nested {
        message.get_mut("message")?.get_mut("content")
    } else {
        message.get_mut("content")
    }
}

/// Take the prose out of one `content` value: a string is emptied, a block
/// list loses its text blocks and keeps the rest.
fn clear_text(content: &mut Value) {
    match content {
        Value::Array(items) => {
            items.retain(|item| item.get("type").and_then(Value::as_str) != Some("text"));
        }
        Value::String(text) => text.clear(),
        _ => {}
    }
}

/// Remember the call id of every Skill tool result in this row.
fn note_skill_launches(message: &Value, launches: &mut HashSet<String>) {
    let Some(items) = message
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        let Some(id) = item.get("tool_use_id").and_then(Value::as_str) else {
            continue;
        };
        if super::tool_result_body(item).starts_with(SKILL_LAUNCH_PREFIX) {
            launches.insert(id.to_string());
        }
    }
}

/// The path a skill body's first line names, after the prefix.
fn path_line(body: &str) -> &str {
    let rest = body.trim_start().strip_prefix(SKILL_BODY_PREFIX);
    let line = rest.and_then(|rest| rest.lines().next());
    line.unwrap_or("").trim()
}

/// A character a skill name in a marker may hold.
fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// The skill's folder name from the body's first line, or `unknown`. The
/// marker is CSR's own text, so it must carry nothing the import would have
/// cut. The body goes through the secret scrub and the private-tag strip as
/// indexed text does, and a path line either one changed names nothing. A
/// folder name is then taken whole or not at all: plain characters only, at
/// most [`SKILL_NAME_CHARS`] of them. Nothing is filtered out or cut to fit,
/// so no piece of a path, of prose or of a longer string reaches the marker.
fn skill_name(body: &str) -> String {
    let path = path_line(body);
    let cleaned = super::strip_private_tags(&crate::redact::redact_secrets(body));
    let folder = path.trim_end_matches(['/', '\\']);
    let name = folder.rsplit(['/', '\\']).next().unwrap_or("");
    let fits = !name.is_empty() && name.len() <= SKILL_NAME_CHARS;
    if fits && name.chars().all(is_plain) && path_line(&cleaned) == path {
        name.to_string()
    } else {
        "unknown".to_string()
    }
}

/// Classify who authored a JSONL message. Critical for poisoning defense
/// (§Q6.2): Claude Code delivers `tool_result` blocks inside `type:"user"`
/// messages, and writes rows of its own there too (`isMeta`), so role alone is
/// not enough — only genuine user prose counts as authoritative `User`.
pub(crate) fn classify_message_author(msg: &Value) -> Speaker {
    let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if msg_type == "assistant" {
        return Speaker::Assistant;
    }
    // user / human: genuine text → User; otherwise (a harness row, or
    // tool_result-only / empty) → non-authoritative ToolResult.
    if is_meta_row(msg) || super::extract_message_text_raw(msg).trim().is_empty() {
        Speaker::ToolResult
    } else {
        Speaker::User
    }
}

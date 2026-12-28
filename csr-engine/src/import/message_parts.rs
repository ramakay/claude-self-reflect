//! Read a transcript as the parts of its messages, for the message-part index.
//!
//! The rows go through the importer's own sanitizer, in the same order, so what
//! the chunks leave out (CSR's own calls and answers, hook wrappers, skill
//! bodies, credentials) is left out here too, and a message has the same number
//! here and in the chunks' receipts. Unlike a chunk, a part is one thing (words,
//! thinking, one tool call, one tool output) and is kept whole.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::Value;

use crate::import;
use crate::parts::store::PartRow;
use crate::parts::{cut, Kind, Role, Turn};

type Take<'a> = &'a mut dyn FnMut(PartRow) -> Result<()>;

const NO_TIME: &str = "1970-01-01T00:00:00Z";
/// Marks a row [`thinking_message`] made.
const THINKING: &str = "_csr_thinking";
/// Blocks of thinking stand behind every real block of the message they share
/// a number with.
const THINKING_BLOCKS: u32 = 1_000_000;

/// Openings of a user text block that a harness wrote: a tag, a heading that
/// carries instructions, a skill body, the recap of a compacted session. The
/// rule is funes's (`src/traces.rs`, Apache License 2.0).
fn is_scaffolding(text: &str) -> bool {
    let start = text.trim_start();
    start.starts_with('<')
        || start.starts_with('#')
        || start.starts_with("Base directory for this skill")
        || start.starts_with("This session is being continued from a previous conversation")
}

/// Where a row of a transcript stands.
struct Place {
    seq: usize,
    first_block: u32,
    byte: u64,
    at: String,
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Where a Codex message keeps its call's arguments as they were written.
const ARGUMENTS: &str = "_csr_arguments";

/// The keys of a JSON value in the order they were written. Only keys: what is
/// shown comes from the sanitized row, so nothing a scrub took out comes back.
enum Order {
    Map(Vec<(String, Order)>),
    List(Vec<Order>),
    Leaf,
}

impl<'de> Deserialize<'de> for Order {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = Order;

            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("a JSON value")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Order, A::Error> {
                let mut keys = Vec::new();
                while let Some(entry) = map.next_entry::<String, Order>()? {
                    keys.push(entry);
                }
                Ok(Order::Map(keys))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Order, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = list.next_element()? {
                    items.push(item);
                }
                Ok(Order::List(items))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Order, E> {
                Ok(Order::Leaf)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Order, E> {
                Ok(Order::Leaf)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Order, E> {
                Ok(Order::Leaf)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Order, E> {
                Ok(Order::Leaf)
            }
            fn visit_str<E>(self, _: &str) -> Result<Order, E> {
                Ok(Order::Leaf)
            }
            fn visit_unit<E>(self) -> Result<Order, E> {
                Ok(Order::Leaf)
            }
        }
        from.deserialize_any(Keys)
    }
}

/// `value` as compact JSON with its keys in `order`; a key `order` does not
/// name follows the others.
fn write_in_order(out: &mut String, value: &Value, order: Option<&Order>) -> Result<()> {
    match value {
        Value::Object(map) => {
            let named: &[(String, Order)] = match order {
                Some(Order::Map(keys)) => keys,
                _ => &[],
            };
            let mut done: HashSet<&str> = HashSet::new();
            let first = named.iter().filter_map(|(key, below)| {
                map.get_key_value(key)
                    .map(|(key, value)| (key, value, Some(below)))
            });
            let rest = map.iter().map(|(key, value)| (key, value, None));
            out.push('{');
            for (key, value, below) in first.chain(rest) {
                if !done.insert(key) {
                    continue;
                }
                if done.len() > 1 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key)?);
                out.push(':');
                write_in_order(out, value, below)?;
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                let below = match order {
                    Some(Order::List(orders)) => orders.get(at),
                    _ => None,
                };
                write_in_order(out, item, below)?;
            }
            out.push(']');
        }
        other => out.push_str(&serde_json::to_string(other)?),
    }
    Ok(())
}

#[derive(Deserialize)]
struct RawRow<'a> {
    #[serde(borrow)]
    message: Option<RawMessage<'a>>,
}

#[derive(Deserialize)]
struct RawMessage<'a> {
    #[serde(borrow)]
    content: Vec<RawBlock<'a>>,
}

#[derive(Deserialize)]
struct RawBlock<'a> {
    id: Option<String>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
}

/// The key orders of the calls a row of a Claude Code transcript makes, by id.
fn call_orders(line: &str) -> HashMap<String, Order> {
    let row: Option<RawRow<'_>> = serde_json::from_str(line).ok();
    row.and_then(|row| row.message)
        .map(|message| message.content)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|block| {
            let order = serde_json::from_str(block.input?.get()).ok()?;
            Some((block.id?, order))
        })
        .collect()
}

/// Keep the arguments of a Codex call, as written, beside the message made of
/// it: their key order is lost once they are read as a value.
pub(super) fn keep_arguments(line: &Value, made: &mut [Value]) {
    let written = line
        .get("payload")
        .filter(|payload| string(payload, "type") == Some("function_call"))
        .and_then(|payload| string(payload, "arguments"));
    if let (Some(written), Some(message)) = (written, made.last_mut()) {
        message[ARGUMENTS] = Value::String(written.to_owned());
    }
}

/// How a call's input stands in its part: a plain string as it is, anything
/// else as JSON in the agent's own key order. A Codex call whose arguments are
/// nothing but one string named `input` is a script wrapped to make it JSON,
/// and stands bare.
fn input_text(input: Option<&Value>, order: Option<&Order>, codex: bool) -> Result<String> {
    Ok(match input {
        None | Some(Value::Null) => "{}".to_owned(),
        Some(Value::String(raw)) => raw.clone(),
        Some(other) => {
            let wrapped = other
                .as_object()
                .filter(|map| codex && map.len() == 1)
                .and_then(|map| map.get("input"))
                .and_then(Value::as_str);
            match wrapped {
                Some(script) => script.to_owned(),
                None => {
                    let mut out = String::new();
                    write_in_order(&mut out, other, order)?;
                    out
                }
            }
        }
    })
}

/// The blocks of a row, from the place the importer reads.
fn blocks(message: &Value) -> Cow<'_, [Value]> {
    let nested = message.get("message").and_then(|m| m.get("content"));
    let text = |text: &str| Cow::Owned(vec![serde_json::json!({"type": "text", "text": text})]);
    match (nested, message.get("content")) {
        (Some(Value::Array(items)), _) => Cow::Borrowed(items),
        (_, Some(Value::String(words))) | (Some(Value::String(words)), _) => text(words),
        _ => Cow::Borrowed(&[]),
    }
}

/// A tool's whole output. The importer cuts it at a fixed size.
fn output_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|block| string(block, "type") == Some("text"))
            .filter_map(|block| string(block, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Hand over the parts of one sanitized row. `orders` holds the key orders of
/// its calls by id.
fn emit(
    message: &Value,
    names: &HashMap<String, String>,
    orders: &HashMap<String, Order>,
    place: &Place,
    take: Take<'_>,
) -> Result<()> {
    // A Codex message carries its one call's arguments as they were written.
    let written: Option<Order> =
        string(message, ARGUMENTS).and_then(|raw| serde_json::from_str(raw).ok());
    let codex = message.get("_csr_receipt_ref").is_some();
    let role = if message.get("_csr_channel").is_some() || import::is_meta_row(message) {
        Role::Other
    } else if string(message, "type") == Some("assistant") {
        Role::Assistant
    } else {
        Role::User
    };
    let blocks = blocks(message);
    let answers_a_tool = blocks
        .iter()
        .any(|block| string(block, "type") == Some("tool_result"));
    for (block, item) in (place.first_block..).zip(blocks.iter()) {
        let clean = |text: &str| import::strip_private_tags(text);
        let (kind, role, text) = match string(item, "type") {
            Some("text") => {
                let text = clean(string(item, "text").unwrap_or(""));
                (Kind::Text, role, text)
            }
            Some("thinking") => {
                let text = clean(string(item, "thinking").unwrap_or(""));
                (Kind::Thinking, Role::Assistant, text)
            }
            Some("tool_use") => {
                let order = string(item, "id")
                    .and_then(|id| orders.get(id))
                    .or(written.as_ref());
                let input = input_text(item.get("input"), order, codex)?;
                let name = string(item, "name").unwrap_or("unknown");
                let text = format!("[tool_use {name}] {}", clean(&input));
                (Kind::ToolUse, Role::Assistant, text)
            }
            Some("tool_result") => {
                let output = clean(&output_text(item));
                if output.trim().is_empty() {
                    continue;
                }
                let name = string(item, "tool_use_id").and_then(|id| names.get(id));
                let name = name.map_or(String::new(), |name| format!(" {name}"));
                let text = format!("[tool_result{name}] {output}");
                (Kind::ToolResult, Role::Other, text)
            }
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        let turn = match (kind, role) {
            (Kind::Text, Role::Assistant) => Turn::Answer,
            (Kind::Text, Role::User) if !answers_a_tool && !is_scaffolding(&text) => Turn::Prompt,
            _ => Turn::None,
        };
        take(PartRow {
            seq: u32::try_from(place.seq)?,
            block,
            kind,
            role,
            turn,
            at: place.at.clone(),
            byte: place.byte,
            text,
        })?;
    }
    Ok(())
}

/// The parts of a Claude Code transcript. Nothing for a transcript of one of
/// CSR's own agents, as in the importer.
pub(crate) fn claude(path: &Path, take: Take<'_>) -> Result<()> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    claude_from(BufReader::with_capacity(1 << 20, file), take)
}

/// [`claude`], from the text of a transcript.
pub(crate) fn claude_from(mut reader: impl BufRead, take: Take<'_>) -> Result<()> {
    let mut sanitizer = import::CsrMessageSanitizer::for_chunks();
    let mut names = HashMap::new();
    let mut line = Vec::new();
    let (mut next, mut seq, mut opened) = (0u64, 0usize, false);
    loop {
        let byte = next;
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        next += read as u64;
        let Some(text) = std::str::from_utf8(&line).ok().map(str::trim) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let Ok(mut row) = sonic_rs::from_str::<Value>(text) else {
            continue;
        };
        if !matches!(string(&row, "type"), Some("human" | "user" | "assistant")) {
            continue;
        }
        let number = seq;
        seq += 1;
        if !opened {
            if let Some(prompt) = import::opening_prompt_candidate(&row) {
                opened = true;
                if import::is_csr_agent_prompt(&prompt) {
                    return Ok(());
                }
            }
        }
        cut::strip_base64(&mut row);
        import::sanitize_message_for_search(&mut row, &mut sanitizer);
        import::register_tool_uses(&row, &mut names);
        let place = Place {
            seq: number,
            first_block: 0,
            byte,
            at: string(&row, "timestamp").unwrap_or(NO_TIME).to_owned(),
        };
        let orders = if blocks(&row)
            .iter()
            .any(|block| string(block, "type") == Some("tool_use"))
        {
            call_orders(text)
        } else {
            HashMap::new()
        };
        emit(&row, &names, &orders, &place, take)?;
    }
}

/// The words of a stored note, scrubbed as a transcript's are.
pub(crate) fn note(text: &str) -> String {
    import::strip_private_tags(&crate::redact::redact_secrets(text))
}

/// The readable summary of a reasoning item, as a row of its own. The encrypted
/// form holds nothing to read.
pub(super) fn thinking_message(line: &Value) -> Option<Value> {
    let payload = line.get("payload")?;
    if string(payload, "type") != Some("reasoning") {
        return None;
    }
    let said: Vec<&str> = ["summary", "content"]
        .iter()
        .filter_map(|key| payload.get(*key).and_then(Value::as_array))
        .flatten()
        .filter_map(|item| string(item, "text"))
        .filter(|text| !text.trim().is_empty())
        .collect();
    if said.is_empty() {
        return None;
    }
    let mut message = serde_json::json!({
        "type": "assistant",
        "message": {"content": [{"type": "thinking", "thinking": said.join("\n\n")}]},
    });
    message[THINKING] = Value::Bool(true);
    message["timestamp"] = line.get("timestamp").cloned().unwrap_or(Value::Null);
    Some(message)
}

/// The parts of a Codex rollout, plain or compressed.
pub(crate) fn codex(path: &Path, take: Take<'_>) -> Result<()> {
    let mut names = HashMap::new();
    let (mut seq, mut thoughts) = (0usize, 0u32);
    super::visit_messages_with_thinking(path, |message| {
        // Thinking has no number of its own in the chunks' receipts: it goes
        // with the message that follows it.
        let thinking = message.get(THINKING).is_some();
        let mut place = Place {
            seq,
            first_block: 0,
            byte: string(&message, "_csr_receipt_ref")
                .and_then(|receipt| receipt.rsplit_once("#byte="))
                .and_then(|(_, byte)| byte.parse().ok())
                .unwrap_or(0),
            at: string(&message, "timestamp").unwrap_or(NO_TIME).to_owned(),
        };
        if thinking {
            place.first_block = THINKING_BLOCKS + thoughts;
            thoughts += 1;
        } else {
            seq += 1;
            thoughts = 0;
        }
        import::register_tool_uses(&message, &mut names);
        emit(&message, &names, &HashMap::new(), &place, take)
    })
}

#[cfg(test)]
#[path = "message_parts_tests.rs"]
mod tests;

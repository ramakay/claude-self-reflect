//! Strip base64-encoded image payloads from transcript lines before mirror
//! secret redaction and compression.
//!
//! Only complete image values in structured image blocks and data URIs qualify.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::LazyLock;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};

#[path = "mirror_image_container.rs"]
mod container;

static KEEP_IMAGES: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("CSR_MIRROR_KEEP_IMAGES")
        .ok()
        .is_some_and(|value| parse_keep_images(&value))
});

fn parse_keep_images(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true")
}

#[cfg(test)]
thread_local! {
    static TEST_KEEP_IMAGES: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) struct KeepImagesForTest(Option<bool>);

#[cfg(test)]
impl KeepImagesForTest {
    pub(crate) fn set(keep: bool) -> Self {
        Self(TEST_KEEP_IMAGES.with(|cell| cell.replace(Some(keep))))
    }
}

#[cfg(test)]
impl Drop for KeepImagesForTest {
    fn drop(&mut self) {
        TEST_KEEP_IMAGES.with(|cell| cell.set(self.0));
    }
}

fn keep_images() -> bool {
    #[cfg(test)]
    if let Some(forced) = TEST_KEEP_IMAGES.with(|cell| cell.get()) {
        return forced;
    }
    *KEEP_IMAGES
}

fn header_format(run: &[u8]) -> Option<&'static str> {
    let mut header = [0u8; 24];
    STANDARD.decode_slice(run.get(..32)?, &mut header).ok()?;
    if header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Some("png");
    }
    if header.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("jpeg");
    }
    if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if header.starts_with(b"RIFF") && &header[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

fn detect_format(run: &[u8]) -> Option<&'static str> {
    let format = header_format(run)?;
    container::complete(format, run).then_some(format)
}

fn write_marker(out: &mut Vec<u8>, format: &str, payload: &[u8]) {
    let digest = Sha256::digest(payload);
    let _ = write!(
        out,
        "[image omitted by Self-Reflect: {format} {} base64 chars sha256 {:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}]",
        payload.len(),
        digest[0],
        digest[1],
        digest[2],
        digest[3],
        digest[4],
        digest[5],
        digest[6],
        digest[7],
    );
}

#[derive(Clone, Copy, PartialEq)]
enum Position {
    Value,
    ImageSource,
    Base64Data,
    InputImageUrl,
    ToolContent,
    ToolResult,
    ToolFile,
    FileData(&'static str),
}

/// The caller checks both the declared type and the complete container.
fn file_format(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpeg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// The parser borrows each member value from the original line. Keep the
/// spelling of every other token, including duplicate keys and large numbers.
fn visit(
    raw: &serde_json::value::RawValue,
    position: Position,
    depth: usize,
    nested: bool,
    edits: &mut Vec<(usize, usize, Vec<u8>)>,
) -> Option<()> {
    use serde_json::value::RawValue;

    let text = raw.get();
    if depth > 128 {
        return None;
    }
    match text.as_bytes()[0] {
        b'{' => {
            let mut parser = serde_json::Deserializer::from_str(text);
            let members = serde::Deserializer::deserialize_map(&mut parser, Members).ok()?;
            let mut types = members.iter().filter(|(key, _)| key == "type");
            let kind = types
                .next()
                .and_then(|(_, v)| serde_json::from_str::<String>(v.get()).ok());
            let kind = kind.as_deref().filter(|_| types.next().is_none());
            let unique = |key: &str| members.iter().filter(|(k, _)| k == key).count() == 1;
            let unique_source = kind == Some("image") && unique("source");
            let unique_data = position == Position::ImageSource && unique("data");
            let unique_url = nested && kind == Some("input_image") && unique("image_url");
            let unique_content = !nested && kind == Some("tool_result") && unique("content");
            let unique_tool = depth == 0 && unique("toolUseResult");
            let unique_file = position == Position::ToolResult && unique("file");
            let file_mime = if position == Position::ToolFile && unique("base64") {
                let mut fields = members
                    .iter()
                    .filter(|(k, _)| matches!(k.as_str(), "mimeType" | "media_type"));
                let mime = fields
                    .next()
                    .and_then(|(_, value)| serde_json::from_str::<String>(value.get()).ok());
                mime.as_deref()
                    .filter(|_| fields.next().is_none())
                    .and_then(file_format)
            } else {
                None
            };
            for (key, child) in members {
                let next = match key.as_str() {
                    "source" if unique_source => Position::ImageSource,
                    "data" if unique_data && kind == Some("base64") => Position::Base64Data,
                    "image_url" if unique_url => Position::InputImageUrl,
                    "content" if unique_content => Position::ToolContent,
                    "toolUseResult" if unique_tool => Position::ToolResult,
                    "file" if unique_file => Position::ToolFile,
                    "base64" => file_mime.map_or(Position::Value, Position::FileData),
                    _ => Position::Value,
                };
                visit(child, next, depth + 1, nested, edits)?;
            }
        }
        b'[' => {
            for child in serde_json::from_str::<Vec<&RawValue>>(text).ok()? {
                visit(child, Position::Value, depth + 1, nested, edits)?;
            }
        }
        b'"' => {
            let value: Cow<str> = match serde_json::from_str::<&str>(text) {
                Ok(borrowed) => Cow::Borrowed(borrowed),
                Err(_) => Cow::Owned(serde_json::from_str(text).ok()?),
            };
            // Parse at most one encoded JSON object or array. The inner
            // edits have their own backing allocation. Re-escape only this
            // token, never the enclosing record or an arbitrary prose field.
            if position == Position::ToolContent
                && value.trim_start().starts_with(['{', '['])
                && value.contains("base64")
            {
                if let Cow::Owned(changed) = strip_json(value.as_bytes(), depth + 1, true) {
                    let marker = serde_json::to_vec(std::str::from_utf8(&changed).ok()?).ok()?;
                    edits.push((text.as_ptr() as usize, text.len(), marker));
                }
                return Some(());
            }
            let uri = value
                .strip_prefix("data:image/")
                .and_then(|s| s.split_once(";base64,"))
                .filter(|_| !nested || position == Position::InputImageUrl);
            let payload = match uri {
                Some((_, payload)) => payload,
                None if matches!(position, Position::Base64Data | Position::FileData(_)) => &value,
                None => return Some(()),
            };
            if let Some(format) = detect_format(payload.as_bytes()) {
                if uri.is_some_and(|(subtype, _)| subtype != format)
                    || matches!(position, Position::FileData(expected) if expected != format)
                {
                    return Some(());
                }
                let mut marker = vec![b'"'];
                if uri.is_some() {
                    write!(marker, "data:image/{format};base64,").ok()?;
                }
                write_marker(&mut marker, format, payload.as_bytes());
                marker.push(b'"');
                edits.push((text.as_ptr() as usize, text.len(), marker));
            }
        }
        _ => {}
    }
    Some(())
}

struct Members;

impl<'de> serde::de::Visitor<'de> for Members {
    type Value = Vec<(String, &'de serde_json::value::RawValue)>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut members = Vec::new();
        while let Some(entry) = map.next_entry()? {
            members.push(entry);
        }
        Ok(members)
    }
}

pub fn strip_line(line: &[u8]) -> Cow<'_, [u8]> {
    if keep_images() {
        return Cow::Borrowed(line);
    }
    strip_json(line, 0, false)
}

/// Apply the default media policy for durable mirrors and every searchable
/// ingest path. This deliberately ignores the mirror-only keep-images switch.
pub fn strip_line_for_index(line: &[u8]) -> Cow<'_, [u8]> {
    if !line.windows(5).any(|window| window == b"image") {
        return Cow::Borrowed(line);
    }
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return strip_json(line, 0, false);
    };
    strip_value_for_index(&mut value);
    serde_json::to_vec(&value)
        .map(Cow::Owned)
        .unwrap_or_else(|_| Cow::Borrowed(line))
}

/// Sanitize image-bearing values for search, including inline image data URIs
/// in text. Adjacent words, JSON fields and non-image data URIs are retained.
pub fn strip_value_for_index(value: &mut serde_json::Value) {
    strip_value_for_index_depth(value, 0);
}

fn strip_value_for_index_depth(value: &mut serde_json::Value, depth: usize) {
    if depth > 128 {
        return;
    }
    if has_possible_image(value, 0) {
        if let Ok(raw) = serde_json::to_vec(value) {
            if let Cow::Owned(clean) = strip_json(&raw, 0, false) {
                if let Ok(parsed) = serde_json::from_slice(&clean) {
                    *value = parsed;
                }
            }
        }
    }
    strip_declared_payloads(value, 0);
    strip_inline_uris(value, depth);
}

fn has_possible_image(value: &serde_json::Value, depth: usize) -> bool {
    use serde_json::Value;
    if depth > 128 {
        return false;
    }
    match value {
        Value::String(text) => {
            text.contains("data:image/")
                || (text.contains("base64")
                    && (text.contains("image") || text.trim_start().starts_with(['{', '['])))
        }
        Value::Array(items) => items.iter().any(|item| has_possible_image(item, depth + 1)),
        Value::Object(fields) => {
            fields.get("type").and_then(Value::as_str) == Some("image")
                || (fields.contains_key("base64")
                    && fields
                        .get("mimeType")
                        .or_else(|| fields.get("media_type"))
                        .and_then(Value::as_str)
                        .is_some_and(|mime| mime.starts_with("image/")))
                || fields
                    .values()
                    .any(|item| has_possible_image(item, depth + 1))
        }
        _ => false,
    }
}

fn strip_declared_payloads(value: &mut serde_json::Value, depth: usize) {
    use serde_json::Value;
    if depth > 128 {
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                strip_declared_payloads(item, depth + 1);
            }
        }
        Value::Object(fields) => {
            let image_source = fields.get("type").and_then(Value::as_str) == Some("image")
                && fields
                    .get("source")
                    .and_then(Value::as_object)
                    .is_some_and(|source| {
                        source.get("type").and_then(Value::as_str) == Some("base64")
                    });
            if image_source {
                if let Some(source) = fields.get_mut("source").and_then(Value::as_object_mut) {
                    let format = source
                        .get("media_type")
                        .or_else(|| source.get("mimeType"))
                        .and_then(Value::as_str)
                        .and_then(file_format)
                        .or(Some("unknown"));
                    replace_declared_payload(source, "data", format);
                }
            }
            let file_format = if fields.contains_key("base64") {
                fields
                    .get("mimeType")
                    .or_else(|| fields.get("media_type"))
                    .and_then(Value::as_str)
                    .and_then(file_format)
            } else {
                None
            };
            if file_format.is_some() {
                replace_declared_payload(fields, "base64", file_format);
            }
            for child in fields.values_mut() {
                strip_declared_payloads(child, depth + 1);
            }
        }
        _ => {}
    }
}

fn replace_declared_payload(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    format: Option<&'static str>,
) {
    let Some(payload) = fields
        .get_mut(key)
        .and_then(|value| value.as_str())
        .map(str::to_owned)
    else {
        return;
    };
    if payload.starts_with("[image omitted by Self-Reflect:") {
        return;
    }
    if let Some(format) = format {
        if detect_format(payload.as_bytes()) == Some(format) {
            let mut marker = Vec::new();
            write_marker(&mut marker, format, payload.as_bytes());
            fields.insert(
                key.to_owned(),
                serde_json::Value::String(String::from_utf8(marker).expect("marker is UTF-8")),
            );
        } else {
            let mut marker = Vec::new();
            write_unverified_marker(&mut marker, format, payload.len());
            fields.insert(
                key.to_owned(),
                serde_json::Value::String(String::from_utf8(marker).expect("marker is UTF-8")),
            );
        }
    }
}

fn strip_inline_uris(value: &mut serde_json::Value, depth: usize) {
    if depth > 128 {
        return;
    }
    match value {
        serde_json::Value::String(text) => {
            let trimmed = text.trim_start();
            if text.contains("base64")
                && text.contains("image")
                && (trimmed.starts_with('{') || trimmed.starts_with('['))
            {
                if let Ok(mut nested) = serde_json::from_str::<serde_json::Value>(text) {
                    strip_value_for_index_depth(&mut nested, depth + 1);
                    if let Ok(clean) = serde_json::to_string(&nested) {
                        *text = clean;
                        return;
                    }
                }
            }
            if let Cow::Owned(clean) = without_inline_image_uris(text) {
                *text = clean;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip_inline_uris(item, depth + 1);
            }
        }
        serde_json::Value::Object(fields) => {
            for item in fields.values_mut() {
                strip_inline_uris(item, depth + 1);
            }
        }
        _ => {}
    }
}

fn without_inline_image_uris(text: &str) -> Cow<'_, str> {
    const PREFIX: &str = "data:image/";
    const MARK: &str = ";base64,";
    if !text.contains(PREFIX) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(at) = rest.find(PREFIX) {
        let (before, candidate) = rest.split_at(at);
        out.push_str(before);
        let mut search_end = candidate.len().min(PREFIX.len() + 64 + MARK.len());
        while !candidate.is_char_boundary(search_end) {
            search_end -= 1;
        }
        let Some(mark_at) = candidate[..search_end].find(MARK) else {
            out.push_str(&candidate[..PREFIX.len()]);
            rest = &candidate[PREFIX.len()..];
            continue;
        };
        let mime = &candidate[PREFIX.len()..mark_at];
        if mime.is_empty()
            || mime.len() > 64
            || !mime
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'))
        {
            out.push_str(&candidate[..PREFIX.len()]);
            rest = &candidate[PREFIX.len()..];
            continue;
        }
        let payload_start = mark_at + MARK.len();
        let payload = &candidate[payload_start..];
        let payload_len = payload
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=')))
            .unwrap_or(payload.len());
        if payload_len == 0 {
            out.push_str(&candidate[..payload_start]);
            rest = payload;
            continue;
        }
        out.push_str(&candidate[..payload_start]);
        let _ = write!(
            out,
            "[image omitted by Self-Reflect: image/{mime}; encoded-size={payload_len} base64-bytes]"
        );
        rest = &payload[payload_len..];
        changed = true;
    }
    out.push_str(rest);
    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(text)
    }
}

fn write_unverified_marker(out: &mut Vec<u8>, format: &str, encoded_size: usize) {
    let _ = write!(
        out,
        "[image omitted by Self-Reflect: image/{format}; encoded-size={encoded_size} base64-bytes; verification=unavailable]"
    );
}

fn strip_json(line: &[u8], depth: usize, nested: bool) -> Cow<'_, [u8]> {
    let Ok(root) = serde_json::from_slice::<&serde_json::value::RawValue>(line) else {
        return Cow::Borrowed(line);
    };
    let mut edits = Vec::new();
    if visit(root, Position::Value, depth, nested, &mut edits).is_none() || edits.is_empty() {
        return Cow::Borrowed(line);
    }
    let mut out = Vec::new();
    let mut copied = 0;
    for (address, len, marker) in edits {
        let start = address - line.as_ptr() as usize;
        out.extend_from_slice(&line[copied..start]);
        out.extend_from_slice(&marker);
        copied = start + len;
    }
    out.extend_from_slice(&line[copied..]);
    Cow::Owned(out)
}

#[cfg(test)]
#[path = "mirror_image_fixtures.rs"]
pub(crate) mod fixtures;

#[cfg(test)]
#[path = "mirror_images_tests.rs"]
mod tests;

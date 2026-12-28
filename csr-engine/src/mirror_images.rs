//! Strip base64-encoded image payloads from transcript lines before mirror
//! secret redaction and compression.
//!
//! Only complete image values in structured image blocks and data URIs qualify.

use std::borrow::Cow;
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
}

/// The parser borrows each member value from the original line. Keep the
/// spelling of every other token, including duplicate keys and large numbers.
fn visit(
    raw: &serde_json::value::RawValue,
    position: Position,
    depth: usize,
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
            let unique_source = members.iter().filter(|(k, _)| k == "source").count() == 1;
            let unique_data = members.iter().filter(|(k, _)| k == "data").count() == 1;
            for (key, child) in members {
                let next = match (key.as_str(), kind) {
                    ("source", Some("image")) if unique_source => Position::ImageSource,
                    ("data", Some("base64"))
                        if position == Position::ImageSource && unique_data =>
                    {
                        Position::Base64Data
                    }
                    _ => Position::Value,
                };
                visit(child, next, depth + 1, edits)?;
            }
        }
        b'[' => {
            for child in serde_json::from_str::<Vec<&RawValue>>(text).ok()? {
                visit(child, Position::Value, depth + 1, edits)?;
            }
        }
        b'"' => {
            let value: Cow<str> = match serde_json::from_str::<&str>(text) {
                Ok(borrowed) => Cow::Borrowed(borrowed),
                Err(_) => Cow::Owned(serde_json::from_str(text).ok()?),
            };
            let uri = value
                .strip_prefix("data:image/")
                .and_then(|s| s.split_once(";base64,"));
            let payload = match uri {
                Some((_, payload)) => payload,
                None if position == Position::Base64Data => &value,
                None => return Some(()),
            };
            if let Some(format) = detect_format(payload.as_bytes()) {
                if uri.is_some_and(|(subtype, _)| subtype != format) {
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
    let Ok(root) = serde_json::from_slice::<&serde_json::value::RawValue>(line) else {
        return Cow::Borrowed(line);
    };
    let mut edits = Vec::new();
    if visit(root, Position::Value, 0, &mut edits).is_none() || edits.is_empty() {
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

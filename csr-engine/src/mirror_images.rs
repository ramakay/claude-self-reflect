//! Strip base64-encoded image payloads from transcript lines before mirror
//! secret redaction and compression.
//!
//! Detection sniffs raw base64 runs in a single linear pass rather than walking
//! JSON structure, so both Claude image blocks and Codex stringified tool
//! outputs are handled uniformly without parsing or allocating on clean lines.
//! A matching header starts a streaming container walk. Replace the run
//! only if the complete image occupies every decoded byte.
//! JPEGs require JFIF/JFXX APP0 or Exif APP1 first. Every other JPEG stays because a false match loses transcript text and a missed image costs disk.

use std::borrow::Cow;
use std::io::Write as _;
use std::sync::LazyLock;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};

#[path = "mirror_image_container.rs"]
mod container;

const MIN_BASE64_LEN: usize = 1024;

static B64_CHAR: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        table[i] = b.is_ascii_alphanumeric() || b == b'+' || b == b'/';
        i += 1;
    }
    table
};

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
        let length = u16::from_be_bytes([header[4], header[5]]);
        let tag = &header[6..];
        return match header[3] {
            0xe0 if length >= 7 && (tag.starts_with(b"JFIF\0") || tag.starts_with(b"JFXX\0")) => {
                Some("jpeg")
            }
            0xe1 if length >= 8 && tag.starts_with(b"Exif\0\0") => Some("jpeg"),
            _ => None,
        };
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

/// Strip base64-encoded image payloads (PNG, JPEG, GIF, WebP) from one
/// transcript line, replacing each payload run with a JSON-safe marker.
/// Returns `Cow::Borrowed(line)` unchanged when no image payload is found or
/// when `CSR_MIRROR_KEEP_IMAGES=1` is set.
pub fn strip_line(line: &[u8]) -> Cow<'_, [u8]> {
    if keep_images() || line.len() < MIN_BASE64_LEN {
        return Cow::Borrowed(line);
    }

    let n = line.len();
    let mut i = 0usize;
    let mut last = 0usize;
    let mut out: Option<Vec<u8>> = None;

    while i < n {
        if !B64_CHAR[line[i] as usize] {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && B64_CHAR[line[i] as usize] {
            i += 1;
        }
        let body_end = i;
        if body_end - start + 2 < MIN_BASE64_LEN {
            continue;
        }
        let mut pad_end = body_end;
        while pad_end < n && pad_end - body_end < 2 && line[pad_end] == b'=' {
            pad_end += 1;
        }
        if pad_end - start < MIN_BASE64_LEN {
            continue;
        }
        // Any backslash right before a run can be a JSON escape (`\/` or a
        // double-escaped `\\/` inside a nested JSON string); abstaining is a safe miss.
        if start > 0 && matches!(line[start - 1], b'\\' | b'=') {
            continue;
        }
        // Never strip a valid-looking prefix or suffix of a mispadded run.
        if pad_end > body_end
            && pad_end < n
            && (line[pad_end] == b'=' || B64_CHAR[line[pad_end] as usize])
        {
            continue;
        }
        let Some(format) = detect_format(&line[start..pad_end]) else {
            continue;
        };

        let buf = out.get_or_insert_with(|| Vec::with_capacity(n.min(64 * 1024)));
        buf.extend_from_slice(&line[last..start]);
        write_marker(buf, format, &line[start..pad_end]);
        last = pad_end;
        i = pad_end;
    }

    match out {
        Some(mut buf) => {
            buf.extend_from_slice(&line[last..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(line),
    }
}

#[cfg(test)]
#[path = "mirror_image_fixtures.rs"]
pub(crate) mod fixtures;

#[cfg(test)]
#[path = "mirror_images_tests.rs"]
mod tests;

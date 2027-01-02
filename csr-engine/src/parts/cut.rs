//! Cut one message part into pieces the models can read whole.
//!
//! The method (piece size, overlap, break rule, base64 rule) follows funes
//! 1.14.0, `src/chunk.rs`, Copyright Hugging Face, Apache License 2.0; see
//! NOTICE. This version works on byte offsets into the stored text, so a piece
//! is a range and not a second copy.

use std::borrow::Cow;

const BASE64_MARK: &str = ";base64,";
const ELIDED: &str = "[elided]";

/// Whether `head`, which ends in [`BASE64_MARK`], opens a `data:` address. The
/// mark also stands in prose, so the scheme must begin a word and only a media
/// type may follow it.
fn opens_data_address(head: &str) -> bool {
    let media = &head[..head.len() - BASE64_MARK.len()];
    let Some(at) = media.rfind("data:") else {
        return false;
    };
    let joined = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let outside = |c: char| c.is_whitespace() || matches!(c, ',' | '"' | '\'');
    !media[..at].ends_with(joined) && !media[at + "data:".len()..].contains(outside)
}

/// `text` without the payload of any inline base64 `data:` address. A pasted
/// screenshot is megabytes that hold nothing to recall. Runs before the secret
/// scrub: a marker planted in a payload would end the run this walks.
pub fn without_base64(text: &str) -> Cow<'_, str> {
    if !text.contains(BASE64_MARK) {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(BASE64_MARK) {
        let (head, tail) = rest.split_at(at + BASE64_MARK.len());
        out.push_str(head);
        let payload = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')))
            .unwrap_or(tail.len());
        rest = if payload > 0 && opens_data_address(head) {
            out.push_str(ELIDED);
            &tail[payload..]
        } else {
            tail
        };
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// [`without_base64`] for every string of a JSON value.
pub fn strip_base64(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => {
            if let Cow::Owned(short) = without_base64(text) {
                *text = short;
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_base64),
        serde_json::Value::Object(map) => map.values_mut().for_each(strip_base64),
        _ => {}
    }
}

/// The byte ranges of the pieces of `text`: at most `size` characters each,
/// `overlap` of them shared with the piece before. A cut falls on the last line
/// break of the second half, else on its last space, else at the limit.
pub fn pieces(text: &str, size: usize, overlap: usize) -> Vec<(usize, usize)> {
    let from = text.len() - text.trim_start().len();
    let trimmed = text.trim();
    if trimmed.is_empty() || size == 0 {
        return Vec::new();
    }
    // Byte offset of every character, and of the end.
    let mut at: Vec<usize> = trimmed.char_indices().map(|(i, _)| from + i).collect();
    let n = at.len();
    at.push(from + trimmed.len());
    if n <= size {
        return vec![(at[0], at[n])];
    }
    let bytes = text.as_bytes();
    let last = |byte: u8, start: usize, end: usize| {
        (start + size / 2 + 1..end)
            .rev()
            .find(|&i| bytes[at[i]] == byte)
    };
    let mut out = Vec::new();
    let mut start = 0;
    while start < n {
        let mut end = (start + size).min(n);
        if end < n {
            if let Some(cut) = last(b'\n', start, end).or_else(|| last(b' ', start, end)) {
                end = cut;
            }
        }
        let piece = &text[at[start]..at[end]];
        let lead = piece.len() - piece.trim_start().len();
        let kept = piece.trim();
        if !kept.is_empty() {
            out.push((at[start] + lead, at[start] + lead + kept.len()));
        }
        if end >= n {
            break;
        }
        start = end.saturating_sub(overlap).max(start + 1);
    }
    out
}

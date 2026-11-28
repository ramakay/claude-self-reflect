//! Length-delimited protobuf fields can contain a message, text, or arbitrary bytes.
//! Validate the complete nested frame before interpreting its fields as another message.
use super::agy::varint;

fn fields(mut bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut children = Vec::new();
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        if tag >> 3 == 0 || tag >> 3 > 0x1fff_ffff {
            return None;
        }
        let size = match tag & 7 {
            0 => {
                varint(&mut bytes)?;
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let (value, rest) = bytes.split_at_checked(size)?;
        if tag & 7 == 2 && !value.is_empty() {
            children.push(value);
        }
        bytes = rest;
    }
    Some(children)
}

pub(super) fn strings<'a>(bytes: &'a [u8], mapped: &[&str]) -> Vec<&'a str> {
    let mut work = vec![bytes];
    let mut strings = Vec::new();
    while let Some(part) = work.pop() {
        if mapped.iter().any(|s| std::ptr::eq(s.as_bytes(), part)) {
            continue;
        }
        if let Some(children) = fields(part).filter(|c| !c.is_empty()) {
            work.extend(children.into_iter().rev());
        } else if let Ok(text) = std::str::from_utf8(part) {
            // Formatted tool output can contain ANSI escapes and backspaces. JSON
            // escapes these on disk. A lone binary control such as 0x01 is not prose.
            if text.chars().any(|c| !c.is_control() || c.is_whitespace()) {
                strings.push(text);
            }
        }
    }
    strings
}

pub(super) fn complete_frame(bytes: &[u8]) -> bool {
    fields(bytes).is_some()
}

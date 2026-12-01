//! The final Claude reply from the last turn in a bounded transcript tail.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

const TAIL_BYTES: u64 = 2 * 1024 * 1024;

pub(super) fn last_reply(path: &Path, cutoff: Option<f64>) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    let full_lines = if start == 0 {
        bytes.as_slice()
    } else {
        &bytes[bytes.iter().position(|b| *b == b'\n')? + 1..]
    };
    for line in full_lines.rsplit(|b| *b == b'\n') {
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if row["isSidechain"] == true || row["isMeta"] == true {
            continue;
        }
        if cutoff.is_some_and(|stop| {
            row["timestamp"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .is_none_or(|at| at.timestamp_millis() as f64 / 1000. > stop)
        }) {
            continue;
        }
        let message = &row["message"];
        let content = &message["content"];
        let text = || {
            content.as_str().map(str::to_owned).or_else(|| {
                let parts: Vec<_> = content
                    .as_array()?
                    .iter()
                    .filter(|p| p["type"] == "text")
                    .filter_map(|p| p["text"].as_str())
                    .collect();
                (!parts.is_empty()).then(|| parts.join("\n"))
            })
        };
        match row["type"].as_str() {
            Some("user") if text().is_some() => return None,
            Some("assistant") if message["stop_reason"] != "tool_use" => {
                if let Some(reply) = text().filter(|s| !s.trim().is_empty()) {
                    return Some(reply);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn detached_stop_cannot_read_a_reply_for_a_newer_prompt() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let old = "2026-11-27T20:10:01Z";
        let stopped = chrono::DateTime::parse_from_rfc3339("2026-11-27T20:10:02Z")
            .unwrap()
            .timestamp() as f64;
        for (kind, at, text) in [
            ("assistant", old, "First reply."),
            ("user", "2026-11-27T20:10:03Z", "Second prompt."),
            ("assistant", "2026-11-27T20:10:04Z", "Second reply."),
        ] {
            let row =
                serde_json::json!({"type": kind, "timestamp": at, "message": {"content": text}});
            writeln!(file, "{row}").unwrap();
        }
        assert_eq!(
            last_reply(file.path(), Some(stopped)).as_deref(),
            Some("First reply.")
        );
        assert_eq!(
            last_reply(file.path(), None).as_deref(),
            Some("Second reply.")
        );
    }
}

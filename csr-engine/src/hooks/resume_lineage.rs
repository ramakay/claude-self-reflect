//! Resume lineage: which session did `claude --resume` / `claude -c` continue?
//!
//! Claude Code starts a NEW session id on resume. The new transcript names no
//! predecessor; the OLD one gets a `{"type":"continued-in","sessionId":<old>,
//! "continuedInSessionId":<new>}` row near its end. This is a bounded,
//! read-only scan for that row. Every I/O or parse problem reads as `None`,
//! and the caller then keeps today's newest-by-timestamp order.
//!
//! The row may not be written yet when SessionStart fires; that case is the
//! same `None`, so nothing here may be relied on for correctness.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Only transcripts touched this recently can have just been continued.
pub(crate) const MAX_AGE: Duration = Duration::from_secs(15 * 60);
/// Most sibling transcripts opened per scan (newest first).
pub(crate) const MAX_FILES: usize = 64;
/// Most bytes read from the end of each transcript.
pub(crate) const MAX_TAIL_BYTES: u64 = 256 * 1024;
/// Most directory entries looked at, so a huge project dir cannot stall startup.
const MAX_DIR_ENTRIES: usize = 8192;

/// The `sessionId` of the sibling transcript whose `continued-in` row names
/// `current_sid` as its successor. `None` on no match or any error.
pub(crate) fn resume_predecessor(transcript_dir: &Path, current_sid: &str) -> Option<String> {
    resume_predecessor_at(transcript_dir, current_sid, SystemTime::now())
}

fn resume_predecessor_at(
    transcript_dir: &Path,
    current_sid: &str,
    now: SystemTime,
) -> Option<String> {
    if current_sid.is_empty() {
        return None;
    }
    let mut candidates: Vec<(SystemTime, std::path::PathBuf)> = std::fs::read_dir(transcript_dir)
        .ok()?
        .take(MAX_DIR_ENTRIES)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                return None;
            }
            // The new session's own transcript cannot hold its own parent's row.
            if path.file_stem().and_then(|s| s.to_str()) == Some(current_sid) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().ok()?;
            // A future mtime (clock skew) reads as age zero.
            let age = now.duration_since(modified).unwrap_or_default();
            (age <= MAX_AGE).then_some((modified, path))
        })
        .collect();
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
    candidates.truncate(MAX_FILES);
    candidates
        .iter()
        .find_map(|(_, path)| continued_in_target(path, current_sid))
}

/// A pane may be opened long after SessionStart. Keep its birth-time window
/// rather than the hook's fifteen-minute budget, using the same bounded reader.
pub(crate) fn pane_predecessor(mine: &Path, current_sid: &str) -> Option<String> {
    let since = mine
        .metadata()
        .ok()?
        .created()
        .ok()
        .and_then(|t| t.checked_sub(Duration::from_secs(120)));
    let mut files: Vec<_> = std::fs::read_dir(mine.parent()?)
        .ok()?
        .take(MAX_DIR_ENTRIES)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path == mine || path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified = metadata.modified().ok()?;
            if since.is_some_and(|t| modified < t) {
                return None;
            }
            Some((modified, path))
        })
        .collect();
    files.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    files
        .into_iter()
        .take(200)
        .find_map(|(_, path)| continued_in_target_checked(&path, current_sid, true))
}

/// The `sessionId` of a `continued-in` row in the tail of `path` whose
/// `continuedInSessionId` is `current_sid`.
fn continued_in_target(path: &Path, current_sid: &str) -> Option<String> {
    continued_in_target_checked(path, current_sid, false)
}

fn continued_in_target_checked(path: &Path, current_sid: &str, owner: bool) -> Option<String> {
    let tail = read_tail(path)?;
    let text = String::from_utf8_lossy(&tail);
    text.lines()
        .rev()
        .filter(|line| line.contains("continued-in"))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find_map(|row| {
            let is_row = row.get("type").and_then(|v| v.as_str()) == Some("continued-in");
            let names_us =
                row.get("continuedInSessionId").and_then(|v| v.as_str()) == Some(current_sid);
            let old = row.get("sessionId").and_then(|v| v.as_str())?;
            (is_row
                && names_us
                && !old.is_empty()
                && old != current_sid
                && (!owner
                    || (path.file_stem().and_then(|s| s.to_str()) == Some(old)
                        && old
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '-'))))
            .then(|| old.to_string())
        })
}

/// The last `MAX_TAIL_BYTES` of the file, starting on a line boundary.
fn read_tail(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(MAX_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.take(MAX_TAIL_BYTES).read_to_end(&mut buf).ok()?;
    if start > 0 {
        // The first line is cut mid-way: drop it.
        let cut = buf
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buf.len(), |i| i + 1);
        buf.drain(..cut);
    }
    Some(buf)
}

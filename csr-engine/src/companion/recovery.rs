//! Save an independently verified Ask receipt. This module has no terminal interface.
use super::{digest, key, valid_draft};
use crate::companion::{dreams, paths::Paths, private};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NeedsReview,
    Recorded,
    AlreadySaved,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Inspect,
    ConfirmSave,
}
pub fn review(
    paths: &Paths,
    sid: &str,
    id: &str,
    draft: &str,
    at: f64,
    decision: Decision,
) -> Status {
    checked(paths, sid, id, draft, at, decision).unwrap_or(Status::NeedsReview)
}
fn checked(
    paths: &Paths,
    sid: &str,
    id: &str,
    draft: &str,
    at: f64,
    decision: Decision,
) -> Option<Status> {
    let session = sid.strip_prefix("codex:")?;
    if id.is_empty()
        || !valid_draft(draft)
        || draft.ends_with('\n')
        || !at.is_finite()
        || uuid::Uuid::parse_str(session).ok()?.to_string() != session
    {
        return None;
    }
    let key = key(sid, id);
    let dir = paths.keep.join("ask-intents");
    let uid = unsafe { libc::geteuid() };
    let parent = fs::symlink_metadata(&dir).ok()?;
    if !parent.is_dir()
        || parent.mode() & 0o7777 != 0o700
        || parent.uid() != uid
        || dir.canonicalize().ok()? != dir
    {
        return None;
    }
    let _guard = dreams::history_lock(paths).ok()?;
    let log_path = paths.keep.join("dreams.jsonl");
    let mut log = OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&log_path)
        .ok()?;
    let lm = log.metadata().ok()?;
    if !lm.is_file() || lm.uid() != uid || lm.nlink() != 1 || lm.mode() & 0o7777 != 0o600 {
        return None;
    }
    fs2::FileExt::try_lock_exclusive(&log).ok()?;
    // Fail closed if an uncoordinated rotation replaced the open history.
    let same_log = || {
        fs::symlink_metadata(&log_path).ok().is_some_and(|m| {
            m.is_file() && m.dev() == lm.dev() && m.ino() == lm.ino() && m.nlink() == 1
        })
    };
    if !same_log() {
        return None;
    }
    let claim = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(&key))
        .ok()?;
    let m = claim.metadata().ok()?;
    if !m.is_file()
        || m.uid() != uid
        || m.mode() & 0o7777 != 0o600
        || m.nlink() != 1
        || m.len() > 512
    {
        return None;
    }
    let mut body = String::new();
    claim.take(513).read_to_string(&mut body).ok()?;
    let raw = body
        .strip_prefix(&format!("pending {} {key}:{session}:", digest(draft)))?
        .strip_suffix(&format!(" {}:{}\nverified\n", lm.dev(), lm.ino()))?;
    let nonce = uuid::Uuid::parse_str(raw).ok()?;
    if nonce.get_version_num() != 4 || nonce.to_string() != raw {
        return None;
    }
    let mut found = false;
    let mut saved = false;
    // A rating that stands. One refuses the Ask, as every other answer does.
    let mut rated: Option<String> = None;
    let mut reader = BufReader::new(&log);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        if !line.ends_with('\n') {
            return None;
        }
        let row: Value = serde_json::from_str(&line).ok()?;
        match row["kind"].as_str()? {
            "answer" if row["id"] == id => {
                let said = row["answer"].as_str()?;
                if rated
                    .as_deref()
                    .is_some_and(|r| dreams::takes_back(&row, r))
                {
                    // Taken back: the dream is open again.
                    rated = None;
                } else if !found || saved || rated.is_some() {
                    return None;
                } else if dreams::RATINGS.contains(&said) {
                    rated = Some(said.to_owned());
                } else if said == "ask_claude" {
                    saved = true;
                } else {
                    return None;
                }
            }
            "batch" | "dream" => {
                let count = if row["kind"] == "dream" {
                    usize::from(row["id"] == id)
                } else {
                    row["dreams"]
                        .as_array()?
                        .iter()
                        .filter(|item| item["id"] == id)
                        .count()
                };
                if count > 0 {
                    if found || count != 1 || row["session"] != sid {
                        return None;
                    }
                    found = true
                }
            }
            _ => {}
        }
    }
    if !found || rated.is_some() {
        return None;
    }
    if !same_log() {
        return None;
    }
    if saved {
        log.sync_all().ok()?;
        if !same_log() {
            return None;
        }
        return Some(Status::AlreadySaved);
    }
    if decision != Decision::ConfirmSave {
        return None;
    }
    let record = json!({"kind":"answer","id":id,"answer":"ask_claude","at":at,"by":"pane"});
    log.write_all((private::dumps_record(&record) + "\n").as_bytes())
        .ok()?;
    #[cfg(test)]
    if let Some(marker) = std::env::var_os("CSR_TEST_ASK_BEFORE_SYNC") {
        fs::write(marker, b"written before sync").ok()?;
        std::thread::sleep(std::time::Duration::from_secs(15));
    }
    log.sync_all().ok()?;
    if !same_log() {
        return None;
    }
    Some(Status::Recorded)
}

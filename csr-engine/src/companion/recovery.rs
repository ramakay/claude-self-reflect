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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::PermissionsExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    /// A rating that was taken back does not stand in the way of the Ask's receipt.
    #[test]
    fn a_rating_taken_back_leaves_the_ask_to_be_saved() {
        const SID: &str = "codex:12345678-1234-4234-8234-123456789abc";
        let said = |answer: &str| json!({"kind":"answer","id":"a","answer":answer,"at":1.});
        let undo = |rating: &str| dreams::undo_row("a", rating, 2.);
        let cases = [
            (vec![], Status::Recorded),
            (vec![said("helpful")], Status::NeedsReview),
            (vec![said("helpful"), undo("helpful")], Status::Recorded),
            // Changed for another one, which stands.
            (
                vec![said("helpful"), undo("helpful"), said("not_relevant")],
                Status::NeedsReview,
            ),
            // An undo that names nothing that stands is a log we do not understand.
            (vec![undo("helpful")], Status::NeedsReview),
            (
                vec![said("helpful"), undo("helpful"), said("ask_claude")],
                Status::AlreadySaved,
            ),
        ];
        for (rows, wanted) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let paths = Paths::new(tmp.path().canonicalize().unwrap());
            dreams::keep(&paths, &json!({"kind":"dream","session":SID,"id":"a"})).unwrap();
            let log = paths.keep.join("dreams.jsonl");
            let mut text = fs::read_to_string(&log).unwrap();
            rows.iter().for_each(|row| text += &format!("{row}\n"));
            fs::write(&log, text).unwrap();
            let meta = fs::metadata(&log).unwrap();
            let (key, session) = (key(SID, "a"), &SID["codex:".len()..]);
            let dir = paths.keep.join("ask-intents");
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            let (draft, token) = (digest("draft"), uuid::Uuid::new_v4());
            let (dev, ino) = (meta.dev(), meta.ino());
            let claim = format!("pending {draft} {key}:{session}:{token} {dev}:{ino}\nverified\n");
            fs::write(dir.join(&key), claim).unwrap();
            fs::set_permissions(dir.join(&key), fs::Permissions::from_mode(0o600)).unwrap();
            let came = review(&paths, SID, "a", "draft", 3., Decision::ConfirmSave);
            assert_eq!(came, wanted, "{rows:?}");
        }
    }

    #[test]
    fn killed_after_write_before_sync_does_not_duplicate() {
        const SID: &str = "codex:12345678-1234-4234-8234-123456789abc";
        const ID: &str = "before-sync";
        const DRAFT: &str = "draft";
        if let Some(home) = std::env::var_os("CSR_TEST_ASK_CHILD_HOME") {
            let paths = Paths::new(home.into());
            let _ = review(&paths, SID, ID, DRAFT, 1., Decision::ConfirmSave);
            panic!("child should be killed before sync");
        }
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().canonicalize().unwrap());
        dreams::keep(&paths, &json!({"kind":"dream","session":SID,"id":ID})).unwrap();
        let log = paths.keep.join("dreams.jsonl");
        let meta = fs::metadata(&log).unwrap();
        let session = SID.strip_prefix("codex:").unwrap();
        let key = key(SID, ID);
        let token = uuid::Uuid::new_v4();
        let dir = paths.keep.join("ask-intents");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let claim = dir.join(&key);
        fs::write(
            &claim,
            format!(
                "pending {} {key}:{session}:{token} {}:{}\nverified\n",
                digest(DRAFT),
                meta.dev(),
                meta.ino()
            ),
        )
        .unwrap();
        fs::set_permissions(&claim, fs::Permissions::from_mode(0o600)).unwrap();
        let marker = paths.home.join("before-sync");
        let mut child=Command::new(std::env::current_exe().unwrap())
            .args(["--exact","companion::send::ask::recovery::tests::killed_after_write_before_sync_does_not_duplicate"])
            .env("CSR_TEST_ASK_CHILD_HOME",&paths.home).env("CSR_TEST_ASK_BEFORE_SYNC",&marker)
            .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !marker.exists() && Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let reached = marker.exists();
        let _ = child.kill();
        let _ = child.wait();
        assert!(reached, "child did not reach the pre-sync boundary");
        let written = fs::read_to_string(&log).unwrap();
        assert_eq!(
            review(&paths, SID, ID, DRAFT, 1., Decision::ConfirmSave),
            Status::AlreadySaved
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), written);
        assert_eq!(
            written
                .lines()
                .filter(|l| l.contains("\"kind\":\"answer\""))
                .count(),
            1
        );
    }
}

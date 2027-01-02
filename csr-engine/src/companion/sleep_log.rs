//! The decision journal of a resting pane: one JSON line for each time a pane rests, wakes,
//! stays awake or reads past something that could have kept it awake, so that "why is this pane
//! not asleep" has an answer in a file. It is always on and cheap: one small append at a decision
//! (never in a loop), in `<keep>/panes/<sid>.sleep.jsonl`, private like the other keep files, and
//! cut back to its last lines when it passes `KEEP_LINES`.
//!
//! The same cause comes at most once a minute (with a count of how many it stands for): a wake
//! byte per tool call or an agent that stays "working" would otherwise fill it. Nothing here
//! reads `render` or `pane`: a resting pane links this and stays small.
//!
//! The journal never holds a pane back. It is written only if what is at its path is a plain
//! file (a link, a pipe or a folder there is skipped, and the file is opened without waiting, so
//! that a pipe with no reader cannot stop a wake), and two panes of one session share it under
//! a lock that is tried for a moment and then given up on: a line is lost before a pane waits.
use super::{dormant::Focus, paths::valid_session_id as valid_id, private};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, Write},
    os::fd::AsRawFd,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// The lines a journal grows to before it is cut back.
pub const KEEP_LINES: usize = 200;
/// And the lines it is cut back to.
const CUT_TO: usize = 100;
/// The same cause is written at most this often.
pub const SAME_CAUSE: Duration = Duration::from_secs(60);
/// A journal bigger than this is not read: it is replaced by its newest lines.
const MAX_READ: u64 = 1 << 20;
/// A journal of a pane that has not written for this long is removed when a pane starts.
const STALE: Duration = Duration::from_secs(14 * 86_400);

/// What the pane did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    /// Went to rest.
    Rest,
    /// Woke from rest.
    Wake,
    /// Was due to rest, or had its idle clock reset, and stayed up.
    StayAwake,
    /// Saw something that looks like activity and read past it.
    Ignore,
    /// Ended.
    Exit,
}
impl Decision {
    fn word(self) -> &'static str {
        match self {
            Self::Rest => "rest",
            Self::Wake => "wake",
            Self::StayAwake => "stay_awake",
            Self::Ignore => "ignore",
            Self::Exit => "exit",
        }
    }
}

/// What a look at one herdr pane came to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    /// herdr described the pane.
    Ok,
    /// herdr answered and has no such pane.
    Absent,
    /// herdr could not be asked, or its answer was not understood.
    Failed,
    /// There was no pane id to ask about.
    NoId,
}
impl Probe {
    fn word(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Absent => "absent",
            Self::Failed => "failed",
            Self::NoId => "no_id",
        }
    }
}
/// What herdr answered about the agent's pane and about this one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Asked {
    pub agent: Probe,
    pub own: Probe,
}

/// Where the lock of the journal of `sid` is: whoever holds it is writing or cutting the journal.
pub fn lock_path(keep: &Path, sid: &str) -> Option<PathBuf> {
    valid_id(sid).then(|| keep.join("panes").join(format!("{sid}.sleep.lock")))
}
/// How long a lock is tried for, all told, before the line is let go.
const LOCK_TRIES: u32 = 20;
const LOCK_WAIT: Duration = Duration::from_millis(5);

/// `path` opened for reading, and for appending or writing, if it is a plain file: never through
/// a link, never waiting on a pipe, and the opened thing is looked at again. None for anything
/// else, and for a file that is not there when `create` is false.
fn open_plain(path: &Path, create: bool, append: bool) -> Option<fs::File> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.file_type().is_file() => return None,
        Ok(_) => (),
        Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return None,
    }
    let mut open = fs::OpenOptions::new();
    open.read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if append {
        open.append(true);
    } else if create {
        open.write(true);
    }
    if create {
        open.create(true).mode(0o600);
    }
    let file = open.open(path).ok()?;
    file.metadata().ok()?.file_type().is_file().then_some(file)
}
/// The lock on `path`: held while the returned file is. None if it is not a plain file or
/// someone holds it for longer than a moment.
fn take_lock(path: &Path) -> Option<fs::File> {
    let file = open_plain(path, true, false)?;
    for _ in 0..LOCK_TRIES {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Some(file);
        }
        std::thread::sleep(LOCK_WAIT);
    }
    None
}

/// Where the journal of `sid` is.
pub fn path(keep: &Path, sid: &str) -> Option<PathBuf> {
    valid_id(sid).then(|| keep.join("panes").join(format!("{sid}.sleep.jsonl")))
}

/// Remove the journals nobody has written to for two weeks: their sessions are over.
pub fn prune(keep: &Path) {
    let now = SystemTime::now();
    for entry in std::fs::read_dir(keep.join("panes"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".sleep.jsonl")
            && !name.ends_with(".sleep.lock")
            && !name.ends_with(".frames.jsonl")
        {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age >= STALE);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Bytes submitted to the terminal for each completed draw. A separate bounded file
/// keeps fast animation frames from displacing the pane's sleep decisions.
pub struct FrameJournal {
    path: Option<PathBuf>,
}

impl FrameJournal {
    pub fn new(keep: &Path, sid: &str) -> Self {
        let dir = keep.join("panes");
        let path = (valid_id(sid) && private::ensure_dir(&dir, keep).is_ok())
            .then(|| dir.join(format!("{sid}.frames.jsonl")));
        Self { path }
    }

    pub fn record(&self, reason: &str, bytes: usize) {
        let Some(mut file) = self.path.as_ref().and_then(|p| open_plain(p, true, true)) else {
            return;
        };
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return;
        }
        if file.metadata().is_ok_and(|m| m.len() >= MAX_READ) && file.set_len(0).is_err() {
            return;
        }
        let line = json!({"t": super::paths::now(), "pid": std::process::id(), "reason": reason, "bytes": bytes});
        let _ = writeln!(file, "{line}");
    }
}

pub struct Journal {
    keep: PathBuf,
    path: Option<PathBuf>,
    lock: Option<PathBuf>,
    /// For each cause written lately: when, and how many came since.
    lately: HashMap<String, (Instant, u32)>,
}
impl Journal {
    pub fn new(keep: &Path, sid: &str) -> Self {
        Self {
            keep: keep.to_path_buf(),
            path: path(keep, sid),
            lock: lock_path(keep, sid),
            lately: HashMap::new(),
        }
    }
    /// One line, now. A failure to write, or a path that is not a plain file, or a lock that
    /// does not come, is nobody's business: the line is not written.
    pub fn write(
        &mut self,
        decision: Decision,
        cause: &str,
        asked: Option<Asked>,
        focus: Focus,
        count: u32,
    ) -> bool {
        let (Some(path), Some(lock)) = (self.path.as_deref(), self.lock.as_deref()) else {
            return false;
        };
        let mut line = json!({
            "t": (super::paths::now() * 1000.0).round() / 1000.0,
            "pid": std::process::id(),
            "decision": decision.word(),
            "cause": cause,
            "herdr": asked.map_or(Value::Null, |a| json!({
                "agent": a.agent.word(),
                "own": a.own.word(),
            })),
            "focus": focus.word(),
        });
        if count > 1 {
            line["count"] = json!(count);
        }
        let line = format!("{line}\n");
        if let Some(panes) = path.parent() {
            if private::ensure_dir(panes, &self.keep).is_err() {
                return false;
            }
        }
        // Held for the whole append, and for the whole read, cut and rename: another pane of the
        // session cannot append between a cut's read and its rename and lose its line.
        let Some(_held) = take_lock(lock) else {
            return false;
        };
        let Some(mut file) = open_plain(path, true, true) else {
            return false;
        };
        let mut text = String::new();
        let size = file.metadata().map_or(0, |m| m.len());
        if size <= MAX_READ {
            let _ = file.rewind();
            let _ = (&file).take(MAX_READ).read_to_string(&mut text);
        }
        if file.write_all(line.as_bytes()).is_err() {
            return false;
        }
        let lines = text.matches('\n').count() + 1;
        if lines > KEEP_LINES || size > MAX_READ {
            text.push_str(&line);
            let all: Vec<&str> = text.lines().collect();
            let kept = &all[all.len().saturating_sub(CUT_TO)..];
            let mut out = kept.join("\n");
            out.push('\n');
            let _ = private::write_atomic(path, &out, &self.keep);
        }
        true
    }
    /// Like `write`, but the same decision and cause come at most once a minute; the line that
    /// finally comes says how many it stands for.
    pub fn note(
        &mut self,
        now: Instant,
        decision: Decision,
        cause: &str,
        asked: Option<Asked>,
        focus: Focus,
    ) {
        let key = format!("{}:{cause}", decision.word());
        match self.lately.get_mut(&key) {
            Some((at, held)) if now.saturating_duration_since(*at) < SAME_CAUSE => {
                *held += 1;
            }
            Some((at, held)) => {
                let count = *held + 1;
                *at = now;
                *held = 0;
                let _ = self.write(decision, cause, asked, focus, count);
            }
            None => {
                self.lately.insert(key, (now, 0));
                let _ = self.write(decision, cause, asked, focus, 1);
            }
        }
    }
}

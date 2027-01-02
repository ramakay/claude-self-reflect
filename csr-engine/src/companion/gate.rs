//! Gate 1 of the pane's idle cost: whether a frame has anything new to read.
//!
//! A frame reads files, the database and the clock, then draws. When none of them moved since
//! the last frame, and nothing the last frame drew is due to change, the watch loop skips the
//! frame altogether. What it checks, cheaply and at most once a second:
//!
//! - a [`Snapshot`] of the files this pane's own session writes: device, inode, length and
//!   modification time to the nanosecond, its file inside each folder of the keep folder, its
//!   transcript, the settings and the daemon's lock. The files every session shares (dreams, usage,
//!   spend) are not in it, nor are the pane's heartbeat files: any session's hook moves the
//!   first, and the pane itself touches the second every five seconds. What they hold shows at
//!   the floor.
//! - work still in flight, the draw's own next deadline, and a floor so nothing goes unread for
//!   long.
//!
//! The database is not watched. It commits every few seconds all day, mostly other sessions'
//! imports, and a frame for each commit kept an idle pane drawing about every 8 s. What the
//! session's own rows show changes with its own transcript and files (both in the snapshot); a
//! commit that reaches only the database shows at the floor.
use super::paths::{valid_session_id, vendor_session, Paths};
use crate::bridge::item::Provider;
use std::{
    cell::RefCell,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

/// The longest a pane goes without reading anything, however quiet the files are: liveness
/// checks (the daemon's pid, herdr's layout) and anything that ages out of its source live here.
pub const FLOOR: f64 = 30.;
/// How often the cheap checks run.
pub const PROBE: f64 = 1.;

/// The moment after `at` that all kept sources share, twice a minute: a second past the minute,
/// when the labels that count minutes have moved too, and half a minute later. Each source is kept
/// a minute from its own last read, so on their own clocks four of them made a pane at rest read
/// everything five to seven times a minute.
pub fn together(at: f64) -> f64 {
    step_after(at, 30.)
}
fn step_after(at: f64, step: f64) -> f64 {
    ((at - 1.) / step).ceil() * step + 1.
}

/// A file's or folder's identity and state.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_ns: i128,
}
impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|m| Self::from_metadata(&m))
    }

    pub(crate) fn from_metadata(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            mtime_ns: i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
        }
    }
    /// Only which file this is: a database is rewritten all day, but replacing it is news.
    fn identity(path: &Path) -> Option<Self> {
        Self::of(path).map(|s| Self {
            len: 0,
            mtime_ns: 0,
            ..s
        })
    }
}

/// The files a frame reads, as they were.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Snapshot(Vec<(PathBuf, Option<Stamp>)>);

/// A session's files are still probed every second. Only enumeration of the keep directory
/// can be reused until that directory changes. A symlink's target can change independently,
/// so those entries still get their directory check on each probe.
fn session_folders(keep: &Path) -> Option<Vec<(PathBuf, bool)>> {
    let mut folders = Vec::new();
    for entry in fs::read_dir(keep).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        if name == "panes" || name.to_string_lossy().starts_with("companion.db") {
            continue;
        }
        let kind = entry.file_type().ok();
        if kind.is_none_or(|k| k.is_dir() || k.is_symlink()) {
            folders.push((entry.path(), kind.is_none_or(|k| !k.is_dir())));
        }
    }
    folders.sort_unstable();
    Some(folders)
}

type Folders = Rc<Vec<(PathBuf, bool)>>;
thread_local! {
    static FOLDERS: RefCell<Option<(PathBuf, Stamp, Folders)>> = const { RefCell::new(None) };
}
/// `session_folders`, kept while the keep folder stays as it was, and only when it last changed at
/// least a second before it was read. Linux writes a file's time in steps of up to 10 ms, so two
/// changes inside one step leave the same time: a list kept between them would miss the second one
/// until the folder changes again.
fn kept_folders(keep: &Path) -> Folders {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    // Stamped before the read: a change during it shows at the next look.
    let stamp = Stamp::of(keep);
    let hit = FOLDERS.with_borrow(|kept| match kept {
        Some((path, was, list)) if path == keep && Some(*was) == stamp => Some(list.clone()),
        _ => None,
    });
    if let Some(list) = hit {
        return list;
    }
    let Some(list) = session_folders(keep).map(Rc::new) else {
        return Folders::default();
    };
    let at_rest = |s: &Stamp| {
        now.is_ok_and(|now| now.as_nanos() as i128 - s.mtime_ns >= (PROBE * 1e9) as i128)
    };
    if let Some(stamp) = stamp.filter(at_rest) {
        FOLDERS.set(Some((keep.to_path_buf(), stamp, list.clone())));
    }
    list
}

impl Snapshot {
    /// What changes the frame for `sid`, and only that: `<folder>/<sid>.json` (and the drafts
    /// beside it) in each folder of the keep folder, the transcript, the settings and the
    /// daemon's lock, and which database file this is. Not the keep folder or its folders as
    /// folders, and not the files every
    /// session shares (`dreams.jsonl`, `spend.json`, the usage log and the rest): another
    /// session's hook moves those, and it would redraw every pane about every two seconds while
    /// any session works. A change in one of those, or a commit in the database, shows within
    /// `FLOOR`, or sooner through the relay's wake. A file that is not there is not listed, so a folder that
    /// comes or goes shows only through this session's own file in it.
    pub fn take(paths: &Paths, sid: &str, transcript: Option<&Path>) -> Self {
        let mut out = vec![];
        let entry = |path: PathBuf| {
            let stamp = Stamp::of(&path);
            (path, stamp)
        };
        if valid_session_id(sid) {
            for (folder, check) in kept_folders(&paths.keep).iter() {
                if *check && !folder.is_dir() {
                    continue;
                }
                // `handoffs` keeps the session's drafts beside its state.
                for name in [format!("{sid}.json"), format!("{sid}.drafts.jsonl")] {
                    let own = entry(folder.join(name));
                    if own.1.is_some() {
                        out.push(own);
                    }
                }
            }
        }
        if let Some(path) = transcript {
            out.push(entry(path.to_path_buf()));
        }
        if matches!(vendor_session(sid), Some((Provider::Codex, _))) {
            out.push(entry(paths.home.join(".codex/session_index.jsonl")));
        }
        out.push(entry(paths.home.join(".claude/settings.json")));
        out.push(entry(paths.home.join(".claude-self-reflect/daemon.lock")));
        let db = Stamp::identity(&paths.db);
        out.push((paths.db.clone(), db));
        Self(out)
    }
    pub(super) fn watching(mut self, sources: &[PathBuf]) -> Self {
        self.0
            .extend(sources.iter().map(|path| (path.clone(), Stamp::of(path))));
        self
    }
    /// Also a number that stands for something outside the files above (the rollouts of another
    /// tool, say): the snapshot differs when it does.
    pub fn including(mut self, what: &str, fingerprint: u64) -> Self {
        self.0.retain(|(path, _)| path != Path::new(what));
        self.0.push((
            PathBuf::from(what),
            Some(Stamp {
                dev: fingerprint,
                ino: 0,
                len: 0,
                mtime_ns: 0,
            }),
        ));
        self
    }
}

/// What the last frame saw, and what it left running.
pub struct Seen {
    snapshot: Snapshot,
    at: f64,
    /// The frame was a plain main-page frame with nothing in flight: only then may a later one
    /// be skipped.
    settled: bool,
}
#[derive(Default)]
pub struct Gate {
    seen: Option<Seen>,
    probed: f64,
    /// Nobody has touched the pane for a while.
    pub calm: bool,
}
impl Gate {
    /// When a label that changes at `at` is drawn. They count minutes, each from its own start: in
    /// a pane nobody touches they move together, at most 15 seconds late.
    pub fn label(&self, at: f64) -> f64 {
        if self.calm {
            step_after(at, 15.)
        } else {
            at
        }
    }
    pub fn saw(&mut self, snapshot: Snapshot, at: f64, settled: bool) {
        self.seen = Some(Seen {
            snapshot,
            at,
            settled,
        });
    }
    /// Whether a frame at `now` would read anything the last one did not. `deadline` is when the
    /// last frame's drawing next changes by itself. `look` takes the snapshot; it runs at most
    /// once a `PROBE`.
    pub fn due(
        &mut self,
        now: f64,
        deadline: Option<f64>,
        look: impl FnOnce() -> Snapshot,
    ) -> bool {
        let Some(seen) = &self.seen else {
            return true;
        };
        if !seen.settled
            || deadline.is_some_and(|t| now >= t)
            || !(0. ..FLOOR).contains(&(now - seen.at))
        {
            return true;
        }
        if (0. ..PROBE).contains(&(now - self.probed)) {
            return false;
        }
        self.probed = now;
        look() != seen.snapshot
    }
}

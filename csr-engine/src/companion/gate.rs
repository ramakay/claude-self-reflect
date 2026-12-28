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

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().into());
        fs::create_dir_all(p.keep.join("agents")).unwrap();
        fs::create_dir_all(p.keep.join("panes")).unwrap();
        (d, p)
    }
    fn take(p: &Paths) -> Snapshot {
        Snapshot::take(p, "s", None)
    }

    #[test]
    fn session_folders_are_kept_but_new_files_and_directories_are_seen() {
        let (_d, p) = paths();
        let before = take(&p);
        let folder = p.keep.join("new");
        fs::create_dir(&folder).unwrap();
        // The folder by itself is not an input. A file for this session is.
        assert_eq!(take(&p), before);
        fs::write(folder.join("s.json"), "one").unwrap();
        let first = take(&p);
        assert_ne!(first, before);
        fs::write(folder.join("s.json"), "two more").unwrap();
        assert_ne!(take(&p), first);
        fs::remove_dir_all(folder).unwrap();
        assert_eq!(take(&p), before);
    }

    /// Two changes in one step of a coarse file clock: the folder has one time for both.
    #[test]
    fn a_folder_made_in_the_same_clock_step_as_the_last_look_is_seen() {
        let (_d, p) = paths();
        let made_at = |at: SystemTime| {
            let folder = fs::File::open(&p.keep).unwrap();
            folder.set_modified(at).unwrap();
        };
        let step = SystemTime::now();
        made_at(step);
        let before = take(&p);
        fs::create_dir(p.keep.join("new")).unwrap();
        fs::write(p.keep.join("new/s.json"), "one").unwrap();
        made_at(step);
        assert_ne!(take(&p), before);
        // At rest the list is kept, and a new folder still shows.
        made_at(step - std::time::Duration::from_secs(60));
        let before = take(&p);
        let list = kept_folders(&p.keep);
        assert!(Rc::ptr_eq(&list, &kept_folders(&p.keep)));
        fs::create_dir(p.keep.join("later")).unwrap();
        fs::write(p.keep.join("later/s.json"), "two").unwrap();
        assert_ne!(take(&p), before);
    }

    #[test]
    fn pane_heartbeats_and_the_relays_store_are_not_inputs() {
        let (_d, p) = paths();
        fs::write(p.keep.join("panes/s.json"), "{}").unwrap();
        fs::write(p.keep.join("companion.db-wal"), "x").unwrap();
        let before = take(&p);
        // Written in place, as a heartbeat and a store are.
        fs::write(p.keep.join("panes/s.json"), "{\"pid\":1}").unwrap();
        fs::write(p.keep.join("panes/other.json"), "{}").unwrap();
        fs::write(p.keep.join("companion.db-wal"), "xyz").unwrap();
        assert_eq!(take(&p), before);
    }

    #[test]
    fn codex_thread_rename_invalidates_the_frame() {
        let (_dir, p) = paths();
        fs::create_dir_all(p.home.join(".codex")).unwrap();
        let index = p.home.join(".codex/session_index.jsonl");
        fs::write(&index, r#"{"id":"session","thread_name":"Initial"}"#).unwrap();
        let mut gate = Gate::default();
        let snapshot = || Snapshot::take(&p, "codex:session", None);
        let claude = take(&p);
        gate.saw(snapshot(), 100., true);
        assert!(!gate.due(101., None, snapshot));
        fs::write(
            &index,
            r#"{"id":"session","thread_name":"Renamed Codex thread"}"#,
        )
        .unwrap();
        assert!(gate.due(102., None, snapshot));
        assert_eq!(take(&p), claude);
    }

    #[test]
    fn append_truncate_replace_delete_and_recreate_of_the_sessions_own_file_each_change_it() {
        let (_d, p) = paths();
        let file = p.keep.join("agents/s.json");
        fs::write(&file, "{}").unwrap();
        let mut last = take(&p);
        let moved = |what: &str, last: &mut Snapshot| {
            let now = take(&p);
            assert_ne!(&now, last, "{what}");
            *last = now;
        };
        fs::write(&file, "{\"a\":1}").unwrap();
        moved("append", &mut last);
        fs::write(&file, "{}").unwrap();
        moved("truncate", &mut last);
        let aside = p.keep.join("agents/s.json.tmp");
        fs::write(&aside, "{}").unwrap();
        fs::rename(&aside, &file).unwrap();
        moved("atomic replace", &mut last);
        fs::remove_file(&file).unwrap();
        moved("delete", &mut last);
        fs::write(&file, "{}").unwrap();
        moved("recreate", &mut last);
        // The same file in a folder that comes later is this session's too.
        fs::create_dir_all(p.keep.join("usage")).unwrap();
        fs::write(p.keep.join("usage/s.json"), "{}").unwrap();
        moved("the session's file in a new folder", &mut last);
        fs::create_dir_all(p.keep.join("handoffs")).unwrap();
        fs::write(p.keep.join("handoffs/s.drafts.jsonl"), "{}\n").unwrap();
        moved("the session's drafts", &mut last);
        fs::write(p.keep.join("handoffs/other.drafts.jsonl"), "{}\n").unwrap();
        assert_eq!(take(&p), last, "another session's drafts");
    }

    #[test]
    fn another_sessions_files_and_the_shared_files_wake_no_other_pane() {
        let (_d, p) = paths();
        fs::create_dir_all(p.keep.join("usage")).unwrap();
        fs::write(p.keep.join("agents/s.json"), "{}").unwrap();
        fs::write(p.keep.join("dreams.jsonl"), "{}\n").unwrap();
        fs::write(p.keep.join("spend.json"), "{}").unwrap();
        let before = take(&p);
        // Session B's files, the folders' own modification times, and the fleet's shared files.
        fs::write(p.keep.join("agents/other.json"), "{}").unwrap();
        fs::write(p.keep.join("usage/other.json"), "{}").unwrap();
        fs::write(p.keep.join("usage-history.jsonl"), "{}\n").unwrap();
        fs::write(p.keep.join("dreams.jsonl"), "{}\n{}\n").unwrap();
        fs::write(p.keep.join("spend.json"), "{\"week\":1}").unwrap();
        fs::write(p.keep.join("likes.jsonl"), "{}\n").unwrap();
        fs::create_dir_all(p.keep.join("dreamer-lease")).unwrap();
        fs::write(p.keep.join("dreamer-lease/other.json"), "{}").unwrap();
        fs::remove_file(p.keep.join("agents/other.json")).unwrap();
        assert_eq!(take(&p), before);
    }

    #[test]
    fn the_sessions_transcript_and_the_settings_and_the_lock_each_change_it() {
        let (d, p) = paths();
        let transcript = d.path().join("s.jsonl");
        fs::write(&transcript, "{}\n").unwrap();
        fs::create_dir_all(p.home.join(".claude")).unwrap();
        fs::create_dir_all(p.home.join(".claude-self-reflect")).unwrap();
        let at = |t: Option<&Path>| Snapshot::take(&p, "s", t);
        let before = at(Some(&transcript));
        assert_eq!(at(Some(&transcript)), before);
        fs::write(&transcript, "{}\n{}\n").unwrap();
        let after = at(Some(&transcript));
        assert_ne!(after, before, "an append to the transcript");
        fs::write(p.home.join(".claude/settings.json"), "{}").unwrap();
        let settings = at(Some(&transcript));
        assert_ne!(settings, after, "the settings");
        fs::write(p.home.join(".claude-self-reflect/daemon.lock"), "1").unwrap();
        assert_ne!(at(Some(&transcript)), settings, "the daemon's lock");
    }

    #[test]
    fn four_sources_kept_a_minute_are_read_twice_a_minute_and_not_four_times() {
        let from = 1_792_320_000.;
        let mut read = [3., 17., 29., 44.].map(|at| from + at - 60.);
        let (mut reads, mut oldest) = (0, 0_f64);
        for tick in 0..1200 {
            let now = from + f64::from(tick) * 0.5;
            let due = read.map(|at| together(at + 60.));
            if due.iter().any(|at| now >= *at) {
                reads += 1;
                for at in read.iter_mut().filter(|at| now - **at >= 60.) {
                    oldest = oldest.max(now - *at);
                    *at = now;
                }
            }
        }
        assert!(reads <= 21, "{reads} reads in ten minutes");
        assert!(oldest <= 90.5, "{oldest} s");
        // A label waits for the others only in a pane that nobody touches.
        let mut gate = Gate::default();
        assert_eq!(gate.label(from + 20.), from + 20.);
        gate.calm = true;
        assert_eq!(gate.label(from + 20.), from + 31.);
        assert_eq!(gate.label(from + 60.01), from + 61.);
    }

    #[test]
    fn a_gate_looks_once_a_second_and_opens_for_a_changed_file() {
        let (_d, p) = paths();
        let mut gate = Gate::default();
        assert!(gate.due(100., None, || unreachable!()), "nothing seen yet");
        gate.saw(take(&p), 100., true);
        let looks = std::cell::Cell::new(0);
        let look = || {
            looks.set(looks.get() + 1);
            take(&p)
        };
        assert!(!gate.due(101., None, look));
        assert!(!gate.due(101.5, None, || unreachable!()), "once a second");
        assert!(!gate.due(102., None, look));
        // The session's own file moved: the next look sees it.
        fs::write(p.keep.join("agents/s.json"), "{}").unwrap();
        assert!(gate.due(103., None, look));
        assert_eq!(looks.get(), 3);
        // The deadline, the floor and work in flight each open it without looking.
        gate.saw(take(&p), 200., true);
        assert!(!gate.due(210., Some(220.), look));
        assert!(gate.due(220., Some(220.), || unreachable!()));
        assert!(gate.due(230., None, || unreachable!()));
        gate.saw(take(&p), 300., false);
        assert!(gate.due(300.1, None, || unreachable!()));
    }
}

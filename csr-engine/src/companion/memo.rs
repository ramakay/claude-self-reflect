//! What a frame read from a file, kept while the file stays as it was.
//!
//! An awake pane draws a frame every few seconds while the database is busy, and each frame used
//! to parse the same logs again: `dreams.jsonl` alone is megabytes. A parse kept here is served
//! again while the file's stamp (device, inode, length, modification time to the nanosecond) is
//! the one it was read at, and for no longer than [`KEEP_FOR`] (plus the gate's floor: see
//! there). An append, a truncate, a
//! replace or a delete changes the stamp, so the next frame reads the file again.
use super::{gate::Stamp, tail::Tail};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

/// The longest a kept parse is served without reading the file again. Only a rewrite that leaves
/// the stamp as it was (same length and the same modification time) goes unseen, and for no
/// longer than this plus the gate's floor (30 s): the expiry is not a deadline, so the frame
/// that reads the file again is the next one the gate opens.
pub const KEEP_FOR: Duration = Duration::from_secs(300);

type Kept = (Option<Stamp>, Instant, Rc<dyn Any>);
thread_local! {
    static KEPT: RefCell<HashMap<(PathBuf, String), Kept>> = RefCell::new(HashMap::new());
    static PARSES: Cell<usize> = const { Cell::new(0) };
}

/// `parse(path)`, or what it gave the last time, while `path` is as it was then. `what` names
/// the parse: one file can be read for more than one thing.
pub fn parsed<T: 'static>(path: &Path, what: &str, parse: impl FnOnce(&Path) -> T) -> Rc<T> {
    let key = (path.to_path_buf(), what.to_owned());
    // Stamped before the read: a write during it shows as a change at the next look.
    let stamp = Stamp::of(path);
    let hit = KEPT.with_borrow(|kept| {
        kept.get(&key)
            .filter(|(was, at, _)| *was == stamp && at.elapsed() < KEEP_FOR)
            .and_then(|(_, _, value)| value.clone().downcast::<T>().ok())
    });
    if let Some(hit) = hit {
        return hit;
    }
    PARSES.set(PARSES.get() + 1);
    let value = Rc::new(parse(path));
    let any: Rc<dyn Any> = value.clone();
    KEPT.with_borrow_mut(|kept| {
        kept.insert(key, (stamp, Instant::now(), any));
    });
    value
}

/// The bytes before the place a log was read to: the same ones there still say it only grew.
const MARK: u64 = 256;
struct Grown {
    period: i64,
    stamp: Option<Stamp>,
    tail: Tail,
    mark: Vec<u8>,
    /// A last line without its newline was taken in: it may still grow, so the next change reads
    /// the log from its start.
    open_end: bool,
    value: Rc<dyn Any>,
}
thread_local! {
    static GROWN: RefCell<HashMap<(PathBuf, String), Grown>> = RefCell::new(HashMap::new());
}
fn mark(path: &Path, end: u64) -> Option<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let size = end.min(MARK);
    let mut bytes = vec![0; size as usize];
    let file = std::fs::File::open(path).ok()?;
    file.read_exact_at(&mut bytes, end - size).ok()?;
    Some(bytes)
}

#[cfg(test)]
pub(super) fn cached_log<T: 'static>(path: &Path, what: &str) -> Rc<T> {
    GROWN.with_borrow(|logs| {
        logs[&(path.to_owned(), what.to_owned())]
            .value
            .clone()
            .downcast()
            .unwrap()
    })
}

/// `take` of every line of a log, kept while the log stays as it was. A log that grew is read on
/// from where it was read to: `dreams.jsonl` is tens of megabytes after some months, every session
/// writes it, and an awake pane read all of it again for each new line. A log that was replaced,
/// cut or written anew is read from its start.
pub fn grown<T: Default + 'static>(
    path: &Path,
    what: &str,
    take: impl FnMut(&mut T, &[u8]),
) -> Rc<T> {
    grown_in(path, what, 0, take)
}

/// Replace the same entry when a time window moves, even on an unchanged file.
pub(super) fn grown_in<T: Default + 'static>(
    path: &Path,
    what: &str,
    period: i64,
    mut take: impl FnMut(&mut T, &[u8]),
) -> Rc<T> {
    let key = (path.to_path_buf(), what.to_owned());
    // Stamped before the read: a write during it shows as a change at the next look.
    let stamp = Stamp::of(path);
    let had = GROWN.with_borrow_mut(|grown| match grown.get(&key) {
        Some(had) if had.period == period && had.stamp == stamp => {
            Err(had.value.clone().downcast::<T>())
        }
        _ => Ok(grown.remove(&key).filter(|had| had.period == period)),
    });
    let had = match had {
        Err(Ok(hit)) => return hit,
        Err(Err(_)) => None,
        Ok(had) => had,
    };
    PARSES.set(PARSES.get() + 1);
    let had = had
        .filter(|had| !had.open_end && mark(path, had.tail.offset).as_ref() == Some(&had.mark))
        .and_then(|had| {
            let value = had.value.downcast::<T>().ok()?;
            Some((had.tail, Rc::try_unwrap(value).ok()?))
        });
    let (mut tail, mut value) = had.unwrap_or_default();
    let read = tail.poll(
        path,
        usize::MAX,
        || false,
        |line| match line {
            Some(line) => take(&mut value, line),
            None => value = T::default(),
        },
    );
    if read.is_err() {
        // Gone, or not to be read: nothing, as for a log that was never written.
        (tail, value) = Default::default();
    }
    let open_end = !tail.unfinished().is_empty();
    if open_end {
        take(&mut value, tail.unfinished());
    }
    let value = Rc::new(value);
    let kept = Grown {
        period,
        stamp,
        mark: mark(path, tail.offset).unwrap_or_default(),
        tail,
        open_end,
        value: value.clone(),
    };
    GROWN.with_borrow_mut(|grown| grown.insert(key, kept));
    value
}

/// How many times this thread read a file through [`parsed`] or [`grown`]: what the idle tests
/// count.
pub fn parses() -> usize {
    PARSES.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn count(path: &Path) -> Rc<usize> {
        parsed(path, "lines", |p| {
            fs::read_to_string(p).map_or(0, |text| text.lines().count())
        })
    }

    #[test]
    fn a_file_as_it_was_is_parsed_once_and_each_change_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("log.jsonl");
        assert_eq!(*count(&file), 0, "a missing file");
        let before = parses();
        assert_eq!(*count(&file), 0);
        assert_eq!(parses(), before, "a missing file stays missing: kept");
        fs::write(&file, "a\n").unwrap();
        assert_eq!(*count(&file), 1, "created");
        let before = parses();
        for _ in 0..5 {
            assert_eq!(*count(&file), 1);
        }
        assert_eq!(parses(), before, "five frames, no parse");
        fs::write(&file, "a\nb\n").unwrap();
        assert_eq!(*count(&file), 2, "appended");
        let aside = dir.path().join("aside");
        fs::write(&aside, "x\ny\nz\n").unwrap();
        fs::rename(&aside, &file).unwrap();
        assert_eq!(*count(&file), 3, "replaced");
        fs::remove_file(&file).unwrap();
        assert_eq!(*count(&file), 0, "deleted");
    }

    /// The log's lines through `grown`, and how many of them this call read.
    fn grown_lines(path: &Path) -> (Vec<String>, usize) {
        let mut read = 0;
        let kept = grown(path, "lines", |all: &mut Vec<String>, line| {
            read += 1;
            all.push(String::from_utf8_lossy(line).trim_end().to_owned());
        });
        (kept.to_vec(), read)
    }

    #[test]
    fn a_log_that_grew_is_read_on_and_any_other_change_reads_it_from_its_start() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("log.jsonl");
        let said = |lines: &[&str], read: usize| {
            let lines = lines.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            (lines, read)
        };
        assert_eq!(grown_lines(&file), said(&[], 0), "a missing log");
        fs::write(&file, "a\nb\n").unwrap();
        assert_eq!(grown_lines(&file), said(&["a", "b"], 2));
        let before = parses();
        assert_eq!(grown_lines(&file), said(&["a", "b"], 0));
        assert_eq!(parses(), before, "as it was: not read");
        let append = |text: &str| {
            let mut log = fs::OpenOptions::new().append(true).open(&file).unwrap();
            log.write_all(text.as_bytes()).unwrap();
        };
        append("c\n");
        assert_eq!(grown_lines(&file), said(&["a", "b", "c"], 1), "one new");
        // Still held by a frame when the log grows: read anew, not lost.
        let held = grown(&file, "lines", |_: &mut Vec<String>, _| {});
        append("d\n");
        assert_eq!(grown_lines(&file), said(&["a", "b", "c", "d"], 4), "held");
        drop(held);
        // A last line with no newline counts, once, also when the rest of it comes.
        append("e");
        assert_eq!(grown_lines(&file), said(&["a", "b", "c", "d", "e"], 1));
        append("f\n");
        assert_eq!(grown_lines(&file), said(&["a", "b", "c", "d", "ef"], 5));
        // Written anew under the same name and longer than before, cut, replaced, removed.
        fs::write(&file, "1\n2\n3\n4\n5\n6\n7\n").unwrap();
        let anew = ["1", "2", "3", "4", "5", "6", "7"];
        assert_eq!(grown_lines(&file), said(&anew, 7));
        fs::write(&file, "x\n").unwrap();
        assert_eq!(grown_lines(&file), said(&["x"], 1), "cut");
        let aside = dir.path().join("aside");
        fs::write(&aside, "x\ny\n").unwrap();
        fs::rename(&aside, &file).unwrap();
        assert_eq!(grown_lines(&file), said(&["x", "y"], 2), "replaced");
        fs::remove_file(&file).unwrap();
        assert_eq!(grown_lines(&file), said(&[], 0), "removed");
    }

    #[test]
    fn two_parses_of_one_file_are_kept_apart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("log.jsonl");
        fs::write(&file, "a\nb\n").unwrap();
        let lines = parsed(&file, "lines", |p| {
            fs::read_to_string(p).unwrap().lines().count()
        });
        let bytes = parsed(&file, "bytes", |p| fs::read(p).unwrap().len());
        assert_eq!((*lines, *bytes), (2, 4));
    }
}

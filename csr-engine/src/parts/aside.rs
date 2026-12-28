//! What only an old index holds, when the index is built again.
//!
//! Other settings, or another form of the stored rows, need another index. A pass
//! reads most conversations again, from their transcript, the mirror or the
//! chunks. It cannot read one whose transcript is gone when the mirror has less
//! of it than the index: the index is the only whole copy. So an index with one
//! such conversation is not deleted. It gets another name in the same folder,
//! and the rows it has of conversations whose source is gone go into the new
//! index, cut anew. It is removed when a pass has read everything else too and
//! the new index, on the disk, has all of it. Until then `status` says that it
//! is there and why.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};

use super::build::is_transcript;
use super::mirrored::{mirror_file, MirrorSource};
use super::store::{same_text, PartRow, PartStore, FORMAT};
use super::vectors::VectorFile;
use super::PartSettings;
use crate::storage::Storage;

/// What a pass knows of the conversations the main database holds: the project
/// and the transcript of each.
pub(super) type Known<'a> = HashMap<&'a str, (&'a str, Option<&'a Path>)>;

/// How long a search may hold up the renaming, and the removal later.
const WAIT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 30_000 });

/// The name of an index that was set aside, and of the ones after it with a
/// number: `parts-kept.db`, `parts-kept-2.db`.
const NAME: &str = "parts-kept";
/// The key in its `meta`: the conversations only it holds, a JSON list of ids.
const ONLY_HERE: &str = "only_here";

fn name(dir: &Path, number: usize) -> PathBuf {
    match number {
        1 => dir.join(format!("{NAME}.db")),
        n => dir.join(format!("{NAME}-{n}.db")),
    }
}

/// Every index set aside in `dir`, by its number.
fn kept(dir: &Path) -> Vec<PathBuf> {
    let number = |entry: std::fs::DirEntry| -> Option<usize> {
        let file = entry.file_name();
        let rest = file.to_str()?.strip_prefix(NAME)?.strip_suffix(".db")?;
        match rest.strip_prefix('-') {
            None => rest.is_empty().then_some(1),
            Some(n) => n.parse().ok(),
        }
    };
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut numbers: Vec<usize> = files.filter_map(number).collect();
    numbers.sort_unstable();
    numbers.into_iter().map(|n| name(dir, n)).collect()
}

/// The first name nobody has: an index that was set aside before stays.
fn free_name(dir: &Path) -> PathBuf {
    let mut names = (1..).map(|n| name(dir, n));
    names.find(|file| !file.exists()).unwrap_or_default()
}

/// The source a conversation of `store` keeps its rows under although it is
/// gone, as `mirrored::instead` decides it: its transcript, else the mirror.
fn gone_source(
    store: &PartStore,
    data_dir: &Path,
    conversation_id: &str,
    original: Option<&Path>,
) -> Result<Option<(String, String)>> {
    if original.is_some_and(|file| file.is_file() && is_transcript(conversation_id, file)) {
        return Ok(None);
    }
    let mirror = mirror_file(data_dir, conversation_id, original);
    for file in [original, mirror.as_deref()].into_iter().flatten() {
        let path = file.to_string_lossy().into_owned();
        if let Some(stamp) = store.source_stamp(&path)?.filter(|_| !file.exists()) {
            return Ok(Some((path, stamp)));
        }
    }
    Ok(None)
}

/// Whether the mirror still has every text `held` has of a conversation.
fn mirror_has(
    storage: &Storage,
    data_dir: &Path,
    held: &HashSet<i64>,
    conversation_id: &str,
    original: Option<&Path>,
) -> Result<bool> {
    let source = mirror_file(data_dir, conversation_id, original)
        .and_then(|file| MirrorSource::at(file, conversation_id));
    let Some(source) = source else {
        return Ok(false);
    };
    let mut there = HashSet::new();
    let whole = source.read(storage, &mut |row| {
        there.insert(same_text(&row.text));
        Ok(())
    })?;
    Ok(whole && held.is_subset(&there))
}

/// The conversations of `store` that no pass can read again as they are there.
/// `known` are those the main database holds, with their transcripts: one that
/// left it leaves the index too. `None`: `stopped` said to stop.
fn only_in(
    store: &PartStore,
    storage: &Storage,
    data_dir: &Path,
    known: &Known<'_>,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Vec<String>>> {
    let mut found = Vec::new();
    for (number, id, _) in store.conversations()? {
        if stopped() {
            return Ok(None);
        }
        let Some((_, original)) = known.get(id.as_str()) else {
            continue;
        };
        if gone_source(store, data_dir, &id, *original)?.is_none() {
            continue;
        }
        let held = store.texts_of(number)?;
        // A mirror that cannot be read is no copy.
        if !mirror_has(storage, data_dir, &held, &id, *original).unwrap_or(false) {
            found.push(id);
        }
    }
    Ok(Some(found))
}

/// Before the index in `dir` is built again as `stamp` says: set it aside if it
/// holds what nothing else does. `false`: `stopped` said to stop, and nothing
/// was changed.
pub(super) fn make_way(
    dir: &Path,
    stamp: &str,
    storage: &Storage,
    data_dir: &Path,
    known: &Known<'_>,
    stopped: &dyn Fn() -> bool,
) -> Result<bool> {
    let Some(held) = stamp_of(dir)?.filter(|held| held != stamp) else {
        return Ok(true);
    };
    let only_here = if held.starts_with(&format!("format {FORMAT},")) {
        // A stop in `set_aside` can leave the index without them.
        VectorFile::open(dir, true)?;
        let store = PartStore::open_read(dir)?.context("an index with a stamp")?;
        match only_in(&store, storage, data_dir, known, stopped)? {
            None => return Ok(false),
            Some(found) if found.is_empty() => return Ok(true),
            some => some,
        }
    } else {
        // Rows of another form cannot be looked through: they may be the only
        // ones.
        None
    };
    set_aside(dir, only_here.as_deref())?;
    Ok(true)
}

/// Whether the index in `dir` is built as `stamp` says and stands alone. Otherwise a
/// pass needs to know everything the main database holds.
pub(super) fn fits(dir: &Path, stamp: &str) -> Result<bool> {
    Ok(stamp_of(dir)?.as_deref() == Some(stamp) && kept(dir).is_empty())
}

/// What an index says it was built with, read without its vectors or tables of
/// another form.
fn stamp_of(dir: &Path) -> Result<Option<String>> {
    let path = dir.join("parts.db");
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open(&path)?;
    db.busy_timeout(WAIT)?;
    let there: bool = db.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE name = 'meta'",
        [],
        |r| r.get(0),
    )?;
    if !there {
        return Ok(None);
    }
    let mut stmt = db.prepare("SELECT value FROM meta WHERE key = 'stamp'")?;
    let mut rows = stmt.query([])?;
    Ok(rows.next()?.map(|row| row.get(0)).transpose()?)
}

fn remove(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Give the index in `dir` another name. The rows are in one file under one of
/// the two names at every moment, so a stop in between loses nothing: before the
/// rename the next pass begins here again.
fn set_aside(dir: &Path, only_here: Option<&[String]>) -> Result<()> {
    let path = dir.join("parts.db");
    let db = Connection::open(&path)?;
    db.busy_timeout(WAIT)?;
    if let Some(ids) = only_here {
        // With this stamp it answers no question and fits no settings, also
        // when they are changed back: its vectors go below.
        let stamp = format!("format {FORMAT}, set aside");
        db.execute(
            "INSERT INTO meta(key, value) VALUES('stamp', ?1), (?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [&stamp, ONLY_HERE, &serde_json::to_string(ids)?],
        )?;
    }
    // One file, with everything in it. A search that reads the index now holds
    // this up; then the old index stays and the next pass tries again.
    let mode: String = db
        .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
        .context("the old message index is in use")?;
    ensure!(mode == "delete", "the old message index is in use");
    db.close().map_err(|(_, error)| error)?;
    // The vectors first: they are made again, and beside a new index they would
    // stand for other pieces.
    for name in ["heads.bin", "vectors.bin"] {
        remove(&dir.join(name))?;
    }
    let to = free_name(dir);
    std::fs::rename(&path, &to).with_context(|| format!("name it {}", to.display()))?;
    std::fs::File::open(dir)?.sync_all()?;
    tracing::info!(file = %to.display(), "the old message index is kept");
    Ok(())
}

/// Bring every conversation whose source is gone from the indexes set aside in
/// `dir` into `store`, cut as `settings` say, and count the new pieces. Not only
/// the listed ones: a transcript can go after the list was made. Each is one
/// transaction under the source it had, so the pass that follows leaves it alone
/// and a pass that stops goes on where it was. No old index is changed here, and
/// one that cannot be read holds up no pass. `None`: `stopped` said to stop.
pub(super) fn bring_over(
    dir: &Path,
    store: &mut PartStore,
    settings: &PartSettings,
    data_dir: &Path,
    known: &Known<'_>,
    stopped: &dyn Fn() -> bool,
) -> Option<usize> {
    let mut pieces = 0;
    for file in kept(dir) {
        let mut all = || -> Result<bool> {
            let Some((old, _)) = readable(dir, &file)? else {
                return Ok(true);
            };
            for (number, id, _) in old.conversations()? {
                if stopped() {
                    return Ok(false);
                }
                // One that left the main database leaves the index too.
                let Some(at) = known.get(id.as_str()) else {
                    continue;
                };
                match bring_one(&old, store, settings, data_dir, (number, &id), *at) {
                    Ok(new) => pieces += new,
                    Err(error) => {
                        tracing::warn!(conversation = %id, "from the old message index: {error:#}");
                    }
                }
            }
            Ok(true)
        };
        match all() {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => tracing::warn!(file = %file.display(), "an old message index: {error:#}"),
        }
    }
    Some(pieces)
}

/// Bring one conversation from `old` into `store`, if its source is gone, and
/// say how many pieces that made.
fn bring_one(
    old: &PartStore,
    store: &mut PartStore,
    settings: &PartSettings,
    data_dir: &Path,
    (number, id): (i64, &str),
    (project, original): (&str, Option<&Path>),
) -> Result<usize> {
    // Where its source is there again, the pass reads it from that.
    let Some((path, stamp)) = gone_source(old, data_dir, id, original)? else {
        return Ok(0);
    };
    if store.source_stamp(&path)?.as_deref() == Some(stamp.as_str()) {
        return Ok(0);
    }
    let conv = store.conversation(id, project)?;
    // What the new index has from a source that is gone too, from a second old
    // index or read before it went, may be the only copy as well.
    if gone_source(store, data_dir, id, original)?.is_some() {
        let (held, there) = (old.texts_of(number)?, store.texts_of(conv)?);
        if held.is_subset(&there) {
            return Ok(0);
        }
        ensure!(
            there.is_subset(&held),
            "the new index has other rows of it, so both stay"
        );
    }
    let rows = old.rows_of(number)?;
    let written = store.write_rows(&path, &stamp, conv, settings, false, |take| {
        rows.iter().cloned().try_for_each(take)
    })?;
    ensure!(store.rows_of(conv)? == rows, "not every row came over");
    Ok(written.pieces)
}

/// Remove each index set aside in `dir` that `store` has all of. Asked when a
/// pass has read every source; one that is still needed, or that cannot be
/// looked through, stays as it is.
pub(super) fn let_go(
    dir: &Path,
    store: &PartStore,
    data_dir: &Path,
    known: &Known<'_>,
    stopped: &dyn Fn() -> bool,
) {
    for file in kept(dir) {
        let go = || -> Result<bool> {
            let there = all_there(dir, &file, store, data_dir, known, stopped)?;
            if there {
                remove(&file)?;
                std::fs::File::open(dir)?.sync_all()?;
            }
            Ok(there)
        };
        match go() {
            Ok(true) => {
                tracing::info!(file = %file.display(), "all of it is in the new message index");
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(file = %file.display(), "an old message index: {error:#}"),
        }
    }
}

/// Whether nothing would be lost with the old index in `file`: first by the
/// numbers of the texts, then, with everything on the disk, row by row as read
/// from there.
fn all_there(
    dir: &Path,
    file: &Path,
    store: &PartStore,
    data_dir: &Path,
    known: &Known<'_>,
    stopped: &dyn Fn() -> bool,
) -> Result<bool> {
    let Some((old, listed)) = readable(dir, file)? else {
        return Ok(false);
    };
    let has_all = |new: &PartStore, by_row: bool| -> Result<bool> {
        let numbers: HashMap<String, i64> = new
            .conversations()?
            .into_iter()
            .map(|(number, id, _)| (id, number))
            .collect();
        for (number, id, _) in old.conversations()? {
            if stopped() {
                return Ok(false);
            }
            let Some((_, original)) = known.get(id.as_str()) else {
                continue;
            };
            let there = numbers.get(&id).copied();
            let gone = gone_source(&old, data_dir, &id, *original)?;
            if gone.is_none() && !listed.contains(&id) {
                // Its source is where it was, and the new index has read it.
                if there.map_or(Ok(false), |conv| new.has_source(conv))? {
                    continue;
                }
            }
            let has = match there {
                None => old.texts_of(number)?.is_empty(),
                Some(conv) if by_row => {
                    let came = match &gone {
                        Some((path, stamp)) => new.source_stamp(path)?.as_ref() == Some(stamp),
                        None => false,
                    };
                    let (was, is) = (old.rows_of(number)?, new.rows_of(conv)?);
                    was == is || (!came && texts(&was).is_subset(&texts(&is)))
                }
                Some(conv) => old.texts_of(number)?.is_subset(&new.texts_of(conv)?),
            };
            if !has {
                tracing::debug!(conversation = %id, "only the old message index has it whole");
                return Ok(false);
            }
        }
        Ok(true)
    };
    if !has_all(store, false)? || !store.settled(WAIT)? {
        return Ok(false);
    }
    has_all(&PartStore::open_aside(dir, &dir.join("parts.db"))?, true)
}

fn texts(rows: &[PartRow]) -> HashSet<i64> {
    rows.iter().map(|row| same_text(&row.text)).collect()
}

/// An index that was set aside, with the conversations it was kept for. `None`
/// when it does not name them or has rows of another form: it stays as it is.
fn readable(dir: &Path, file: &Path) -> Result<Option<(PartStore, HashSet<String>)>> {
    let Some(ids) = only_here(file) else {
        return Ok(None);
    };
    let old = PartStore::open_aside(dir, file)?;
    Ok(Some((old, ids.into_iter().collect())))
}

/// The line a person is shown while an old index is kept: how large it is, where
/// it is and why. `None` when there is none.
pub(crate) fn line(dir: &Path) -> Option<String> {
    let files = kept(dir);
    let names: Vec<String> = files
        .iter()
        .filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned()))
        .collect();
    if names.is_empty() {
        return None;
    }
    let bytes: u64 = files
        .iter()
        .filter_map(|file| Some(file.metadata().ok()?.len()))
        .sum();
    // `None` for one that cannot say.
    let ids: Option<Vec<Vec<String>>> = files.iter().map(|file| only_here(file)).collect();
    const NEXT: &str = "Self-Reflect brings them into the new index and removes this one \
                        when all of it is there.";
    const STAYS: &str = "This version cannot read it, and Self-Reflect does not delete it.";
    let what = match ids.map(|ids| ids.iter().map(Vec::len).sum::<usize>()) {
        Some(1) => format!("It alone holds 1 session whole: its transcript is gone. {NEXT}"),
        Some(n) => {
            format!("It alone holds {n} sessions whole: their transcripts are gone. {NEXT}")
        }
        None => format!("It may hold sessions whose transcripts are gone. {STAYS}"),
    };
    Some(format!(
        "An older message index is kept ({}, {} in {}). {what}",
        size(bytes),
        names.join(" and "),
        dir.display()
    ))
}

/// The conversations an index set aside was kept for, if it can say and its rows
/// have this version's form.
fn only_here(file: &Path) -> Option<Vec<String>> {
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let value = |key: &str| -> Option<String> {
        let sql = "SELECT value FROM meta WHERE key = ?1";
        db.query_row(sql, [key], |r| r.get(0)).ok()
    };
    let form = format!("format {FORMAT},");
    value("stamp").filter(|stamp| stamp.starts_with(&form))?;
    serde_json::from_str(&value(ONLY_HERE)?).ok()
}

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 1000. {
        format!("{:.1} GB", mb / 1000.)
    } else {
        format!("{:.0} MB", mb.max(1.))
    }
}

#[cfg(test)]
mod tests {
    use super::super::store::{PartRow, Written};
    use super::super::{Kind, Role, Turn};
    use super::*;

    const GONE: [&str; 3] = ["/gone/a.jsonl", "/gone/b.jsonl", "/gone/c.jsonl"];

    fn put(store: &mut PartStore, settings: &PartSettings, id: &str, path: &str) -> Written {
        let conv = store.conversation(id, "doors").unwrap();
        let said = |n: u32| PartRow {
            seq: n,
            block: 0,
            kind: Kind::Text,
            role: Role::User,
            turn: Turn::Prompt,
            at: format!("2026-10-01T08:0{n}:00Z"),
            byte: u64::from(n) * 100,
            text: format!("{id} says {n}. ").repeat(400),
        };
        let write =
            |take: &mut dyn FnMut(PartRow) -> Result<()>| (0..9).map(said).try_for_each(take);
        store
            .write_source(path, "s", conv, settings, write)
            .unwrap()
    }
    fn all(store: &PartStore) -> Vec<(String, Vec<PartRow>)> {
        let mut out: Vec<_> = store
            .conversations()
            .unwrap()
            .into_iter()
            .map(|(number, id, _)| (id, store.rows_of(number).unwrap()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Stopped after one session, then with a full disk, then to the end: until
    /// the last row is over, the old index is whole and in its place.
    #[test]
    fn a_stop_and_a_full_disk_leave_the_old_index_until_every_row_is_over() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let settings = |piece_chars| PartSettings {
            piece_chars,
            ..PartSettings::default()
        };
        let mut old = PartStore::open_write(dir, &settings(1200)).unwrap();
        for (id, path) in ["a", "b", "c"].into_iter().zip(GONE) {
            put(&mut old, &settings(1200), id, path);
        }
        let rows = all(&old);
        drop(old);
        let ids = ["a", "b", "c"].map(str::to_owned);
        set_aside(dir, Some(&ids)).unwrap();
        let held = std::fs::read(name(dir, 1)).unwrap();
        let known: Known<'_> = ["a", "b", "c"]
            .into_iter()
            .zip(GONE.map(|path| ("doors", Some(Path::new(path)))))
            .collect();
        let mut new = PartStore::open_write(dir, &settings(300)).unwrap();
        // What a pass does with the old index; it may ask `left` times.
        let over = |new: &mut PartStore, left: i32| {
            let left = std::cell::Cell::new(left);
            let stop = || left.replace(left.get() - 1) <= 0;
            let made = bring_over(dir, new, &settings(300), dir, &known, &stop);
            let_go(dir, new, dir, &known, &stop);
            made
        };
        assert_eq!(over(&mut new, 1), None, "stopped");
        assert_eq!(all(&new).len(), 1);
        assert_eq!(std::fs::read(name(dir, 1)).unwrap(), held);
        new.full(true);
        let made = over(&mut new, 99);
        assert!(made.is_some(), "a session that fails holds up no pass");
        assert_eq!(std::fs::read(name(dir, 1)).unwrap(), held);
        assert_ne!(all(&new), rows);
        new.full(false);
        // Told to stop while it looks whether the old index may go.
        assert!(over(&mut new, 4).is_some_and(|made| made > 0));
        assert_eq!(all(&new), rows);
        assert_eq!(std::fs::read(name(dir, 1)).unwrap(), held);
        assert_eq!(over(&mut new, 99), Some(0));
        assert!(kept(dir).is_empty());
        // Told again: there is nothing to do.
        assert_eq!(over(&mut new, 99), Some(0));
        assert_eq!(all(&new), rows);
    }

    /// One row of a session changed in the new index: the texts by their numbers
    /// are not looked at alone, and the old index stays.
    #[test]
    fn an_old_index_stays_while_one_row_differs() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let settings = PartSettings::default();
        let mut old = PartStore::open_write(dir, &settings).unwrap();
        put(&mut old, &settings, "a", GONE[0]);
        drop(old);
        set_aside(dir, Some(&["a".to_owned()])).unwrap();
        let known: Known<'_> = [("a", ("doors", Some(Path::new(GONE[0]))))].into();
        let mut new = PartStore::open_write(dir, &settings).unwrap();
        let go_on = || false;
        assert!(bring_over(dir, &mut new, &settings, dir, &known, &go_on).is_some());
        let rows = all(&new)[0].1.clone();
        let write = |new: &mut PartStore, rows: &[PartRow]| {
            let conv = new.conversation("a", "doors").unwrap();
            let give = |take: &mut dyn FnMut(PartRow) -> Result<()>| {
                rows.iter().cloned().try_for_each(take)
            };
            new.write_rows(GONE[0], "s", conv, &settings, false, give)
                .unwrap();
        };
        let mut other = rows.clone();
        other[4].role = Role::Assistant;
        write(&mut new, &other);
        let_go(dir, &new, dir, &known, &go_on);
        assert_eq!(kept(dir), [name(dir, 1)]);
        write(&mut new, &rows);
        let_go(dir, &new, dir, &known, &go_on);
        assert!(kept(dir).is_empty());
    }
}

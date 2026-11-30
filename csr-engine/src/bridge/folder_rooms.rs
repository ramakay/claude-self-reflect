//! Named folder rooms: a folder that is not a git repository gets a bridge room
//! only when the person names it (`companion bridge room add <folder>`).
//!
//! The list lives in `<keep>/bridge-folders`, one canonical absolute path per
//! line, written `0600`. `scope::resolve_room` asks this list only when git
//! finds nothing, so a git repository always wins and no git room id changes.
//! Nothing here ever adds a folder on its own.
//!
//! Hook budget: with no list file the miss path is one `stat`. With a list, the
//! parsed entries are cached by (path, inode, mtime, size) so a hook re-reads
//! the file only after `room add` or `room remove` changed it.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{bail, Context, Result};

use crate::bridge::item::room_id;
use crate::companion::private;
use crate::extraction::repo_root::git_place_cached;

/// File name inside `<keep>`.
pub const FILE: &str = "bridge-folders";

type Stamp = (PathBuf, u64, i64, i64, u64);

static LIST_CACHE: Mutex<Option<(Stamp, Vec<PathBuf>)>> = Mutex::new(None);

/// What `add` did.
#[derive(Debug, PartialEq, Eq)]
pub enum AddOutcome {
    /// The folder was written to the list.
    Added(PathBuf),
    /// The folder was already on the list; nothing written.
    AlreadyListed(PathBuf),
    /// The folder sits in a git repository; its repository room covers it.
    CoveredByGit(PathBuf),
}

/// Room id of a named folder. The hash input starts with `folder:`, so it can
/// never equal a git room id (those hash an absolute git common directory).
pub fn folder_room_id(folder: &Path) -> String {
    room_id(&format!("folder:{}", folder.to_string_lossy()))
}

fn parse(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect()
}

fn stamp(path: &Path, meta: &std::fs::Metadata) -> Stamp {
    (
        path.to_path_buf(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.len(),
    )
}

/// The named folders, or empty when the file is missing. One `stat` when the
/// file is absent; a cache hit when it is unchanged.
pub fn list(keep: &Path) -> Vec<PathBuf> {
    let path = keep.join(FILE);
    let Ok(meta) = std::fs::metadata(&path) else {
        return Vec::new();
    };
    let stamp = stamp(&path, &meta);
    let mut cache = LIST_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((cached, entries)) = cache.as_ref() {
        if *cached == stamp {
            return entries.clone();
        }
    }
    let entries = std::fs::read_to_string(&path)
        .map(|t| parse(&t))
        .unwrap_or_default();
    *cache = Some((stamp, entries.clone()));
    entries
}

/// `(room_id, folder)` when `cwd` is a named folder or inside one; the deepest
/// match wins. `None` when no folder is named.
pub fn named_room(keep: &Path, cwd: &Path) -> Option<(String, String)> {
    let folders = list(keep);
    if folders.is_empty() {
        return None;
    }
    let here = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let best = folders
        .iter()
        .filter(|f| here.starts_with(f))
        .max_by_key(|f| f.components().count())?;
    // `git_place` also answers None when git timed out or refused. A git
    // checkout between `cwd` and the folder must never fall into the folder
    // room, so any `.git` on the way up means "no room" here.
    if here
        .ancestors()
        .take_while(|dir| dir.starts_with(best))
        .any(|dir| dir.join(".git").exists())
    {
        return None;
    }
    Some((folder_room_id(best), best.to_string_lossy().into_owned()))
}

fn write_list(keep: &Path, folders: &[PathBuf]) -> Result<()> {
    let path = keep.join(FILE);
    if folders.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("remove bridge-folders"),
        }
        return Ok(());
    }
    let mut text = String::new();
    for f in folders {
        text.push_str(&f.to_string_lossy());
        text.push('\n');
    }
    private::write_atomic(&path, &text, keep).context("write bridge-folders")?;
    Ok(())
}

/// Name a folder. Refuses `/`, any folder that contains the home folder
/// (including home itself), anything that is not a directory, and paths with a
/// newline. A folder inside a git repository is not written: the repository
/// room covers it.
pub fn add(keep: &Path, home: &Path, folder: &Path, deadline: Instant) -> Result<AddOutcome> {
    let canon = std::fs::canonicalize(folder)
        .with_context(|| format!("{} does not exist", folder.display()))?;
    if !canon.is_dir() {
        bail!("{} is not a directory", canon.display());
    }
    if canon.to_string_lossy().contains('\n') {
        bail!("refusing a path that contains a newline");
    }
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    if canon == Path::new("/") {
        bail!("refusing / as a room");
    }
    if home.starts_with(&canon) {
        bail!(
            "refusing {}: it is the home folder or contains it",
            canon.display()
        );
    }
    if let Some(place) = git_place_cached(&canon, deadline) {
        return Ok(AddOutcome::CoveredByGit(place.toplevel));
    }
    let mut folders = list(keep);
    if folders.contains(&canon) {
        return Ok(AddOutcome::AlreadyListed(canon));
    }
    folders.push(canon.clone());
    write_list(keep, &folders)?;
    Ok(AddOutcome::Added(canon))
}

/// Un-name a folder. Returns the removed path, or `None` when it was not listed.
/// Works for a folder that no longer exists on disk.
pub fn remove(keep: &Path, folder: &Path) -> Result<Option<PathBuf>> {
    let mut wanted = vec![folder.to_path_buf()];
    if let Ok(canon) = std::fs::canonicalize(folder) {
        wanted.push(canon);
    }
    let mut folders = list(keep);
    let Some(at) = folders.iter().position(|f| wanted.contains(f)) else {
        return Ok(None);
    };
    let gone = folders.remove(at);
    write_list(keep, &folders)?;
    Ok(Some(gone))
}

#[cfg(test)]
#[path = "folder_rooms_tests.rs"]
mod tests;

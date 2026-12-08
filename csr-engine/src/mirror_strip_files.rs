use super::{Report, BACKUP_PREFIX};
use crate::mirror::{append_name, ensure_private_dir, frame_boundaries, private_file_options};
use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::OsStr,
    fs::{self, File, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub(super) fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn same_inode(left: &Metadata, right: &Metadata) -> bool {
    (left.dev(), left.ino()) == (right.dev(), right.ino())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Identity {
    pub(super) len: u64,
    pub(super) b3: String,
}

pub(super) fn identity(path: &Path) -> Result<Option<Identity>> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut file = File::open(path)?;
    ensure!(
        same_inode(&meta, &file.metadata()?),
        "{} changed while opening",
        path.display()
    );
    let mut hash = blake3::Hasher::new();
    hash.update_reader(&mut file)?;
    ensure!(
        file.metadata()?.len() == meta.len(),
        "{} changed length while reading",
        path.display()
    );
    Ok(Some(Identity {
        len: meta.len(),
        b3: hash.finalize().to_hex().to_string(),
    }))
}

pub(super) fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("{}: directory not confirmed on disk", path.display()))
}

pub(super) fn sync_through(dir: &Path, root: &Path) -> Result<()> {
    for ancestor in dir.ancestors() {
        sync_dir(ancestor)?;
        if ancestor == root {
            return Ok(());
        }
    }
    bail!("{} is outside {}", dir.display(), root.display())
}

pub(super) fn sync_tree(dir: &Path) -> Result<()> {
    for child in fs::read_dir(dir)? {
        let child = child?;
        if child.file_type()?.is_dir() {
            sync_tree(&child.path())?;
        }
    }
    sync_dir(dir)
}

pub(super) fn create_file(path: &Path) -> io::Result<File> {
    private_file_options()
        .create_new(true)
        .write(true)
        .open(path)
}

pub(super) fn remove_work(work: &Path, hooks: &super::Hooks) -> Result<()> {
    if let Some(meta) = metadata(work)? {
        ensure!(meta.is_dir(), "{} is not a directory", work.display());
        // The content proof and its owner outlive every staged transcript,
        // including after a directory write is replayed following power loss.
        for name in [
            "new",
            "PENDING.part",
            super::JOURNAL,
            "accepted.json",
            "plan.json",
            "owner.json",
        ] {
            let path = work.join(name);
            if metadata(&path)?.is_none() {
                continue;
            }
            if name == "new" {
                remove_empty_stage_dirs(&path, hooks)?;
            } else {
                fs::remove_file(path)?;
            }
            sync_dir(work)?;
            hooks.after(super::Step::Cleanup(name))?;
        }
        fs::remove_dir(work)?;
        hooks.after(super::Step::Cleanup(super::WORK))?;
        sync_dir(work.parent().unwrap())?;
    }
    Ok(())
}

fn remove_empty_stage_dirs(dir: &Path, hooks: &super::Hooks) -> Result<()> {
    for child in fs::read_dir(dir)? {
        let child = child?;
        ensure!(
            child.file_type()?.is_dir(),
            "unverified staged file {}",
            child.path().display()
        );
        remove_empty_stage_dirs(&child.path(), hooks)?;
        sync_dir(dir)?;
        hooks.after(super::Step::Cleanup("staged directory"))?;
    }
    fs::remove_dir(dir)?;
    Ok(())
}

/// Check descendants component by component, without following symlinks.
/// Missing directories can be created only under the staging or backup root.
pub(super) fn directories(root: &Path, dir: &Path, create: bool) -> Result<bool> {
    let mut parent = root.to_path_buf();
    for component in dir.strip_prefix(root)?.components() {
        ensure!(
            matches!(component, Component::Normal(_)),
            "invalid directory path"
        );
        parent.push(component);
        match metadata(&parent)? {
            Some(meta) => ensure!(
                meta.is_dir(),
                "{} is not a real directory",
                parent.display()
            ),
            None if create => ensure_private_dir(&parent)?,
            None => return Ok(false),
        }
    }
    Ok(true)
}

#[derive(Clone, Copy)]
pub(super) enum Skip {
    NoRow,
    Length,
    Decode,
    LineCap,
    NoImage,
    NonUtf8,
    NonRegular,
    Symlink,
    Device,
    Seal,
    Kept,
    ChangedRow,
    SharedInode,
}

impl Skip {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NoRow => "no row",
            Self::Length => "length differs from row",
            Self::Decode => "decode error",
            Self::LineCap => "line over cap",
            Self::NoImage => "no image",
            Self::NonUtf8 => "name not UTF-8",
            Self::NonRegular => "not a regular file",
            Self::Symlink => "symbolic link in path",
            Self::Device => "different filesystem",
            Self::Seal => "unfinished seal (.part present)",
            Self::Kept => "kept with images",
            Self::ChangedRow => "row changed before commit",
            Self::SharedInode => "archive has another hard link",
        }
    }
}

pub(super) struct Archive {
    pub(super) path: PathBuf,
    pub(super) len: u64,
}

/// Walk by OS strings and never traverse a symbolic link. A path error is
/// recorded locally so it does not hide a different readable archive.
pub(super) fn archives(root: &Path, report: &mut Report) -> Vec<Archive> {
    let mut found = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        match metadata(&dir) {
            Ok(None) if dir == root => continue,
            Ok(Some(meta)) if meta.is_dir() => {}
            Ok(Some(meta)) if meta.is_symlink() => {
                report.skip(Skip::Symlink, &dir);
                continue;
            }
            Ok(_) => {
                report.error(&dir, "not a directory");
                continue;
            }
            Err(error) => {
                report.error(&dir, error);
                continue;
            }
        }
        let children = match fs::read_dir(&dir) {
            Ok(children) => children,
            Err(error) => {
                report.error(&dir, error);
                continue;
            }
        };
        for child in children {
            let child = match child {
                Ok(child) => child,
                Err(error) => {
                    report.error(&dir, error);
                    continue;
                }
            };
            let path = child.path();
            let meta = match child.metadata() {
                Ok(meta) => meta,
                Err(error) => {
                    report.error(&path, error);
                    continue;
                }
            };
            if meta.is_symlink() {
                report.skip(Skip::Symlink, &path);
            } else if meta.is_dir() {
                if path.extension() == Some(OsStr::new("zst")) {
                    report.skip(Skip::NonRegular, &path);
                }
                dirs.push(path);
            } else if path.extension() == Some(OsStr::new("zst")) {
                if meta.is_file() {
                    found.push(Archive {
                        path,
                        len: meta.len(),
                    });
                } else {
                    report.skip(Skip::NonRegular, &path);
                }
            }
        }
    }
    found.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    found
}

pub(super) fn partial_detail(path: &Path, size: u64, error: &io::Error) -> String {
    let verified = frame_boundaries(path)
        .ok()
        .and_then(|ends| ends.last().copied())
        .unwrap_or(0);
    let unverified = size.saturating_sub(verified);
    format!("{size} compressed bytes, {unverified} unverified bytes: {error}")
}

pub(super) fn check_archive(path: &Path, device: u64) -> io::Result<Option<Skip>> {
    if fs::symlink_metadata(path)?.nlink() != 1 {
        return Ok(Some(Skip::SharedInode));
    }
    if fs::metadata(path.parent().unwrap())?.dev() != device {
        return Ok(Some(Skip::Device));
    }
    if metadata(&append_name(path, ".part"))?.is_some() {
        return Ok(Some(Skip::Seal));
    }
    Ok(None)
}

fn tree_bytes(root: &Path) -> io::Result<u64> {
    let mut bytes = 0;
    for item in fs::read_dir(root)? {
        let item = item?;
        let meta = item.metadata()?;
        if meta.is_dir() {
            bytes += tree_bytes(&item.path())?;
        } else if meta.is_file() {
            bytes += meta.len();
        }
    }
    Ok(bytes)
}

pub(super) fn backups(root: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let children = match fs::read_dir(root) {
        Ok(children) => children,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut folders = Vec::new();
    for child in children {
        let child = child?;
        if child
            .file_name()
            .as_encoded_bytes()
            .starts_with(BACKUP_PREFIX.as_bytes())
            && child.file_type()?.is_dir()
        {
            let path = child.path();
            let size = tree_bytes(&path).with_context(|| format!("counting {}", path.display()))?;
            folders.push((path, size));
        }
    }
    folders.sort_unstable();
    Ok(folders)
}

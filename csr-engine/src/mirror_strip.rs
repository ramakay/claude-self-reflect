//! Offline replacement of old image-bearing mirrors. The journal, SQLite
//! commit ID and verified compressed identities determine every retry.

#[path = "mirror_strip_files.rs"]
mod files;
#[path = "mirror_strip_proof.rs"]
mod proof;
#[path = "mirror_strip_scan.rs"]
mod scan;
#[cfg(test)]
#[path = "mirror_strip_tests.rs"]
mod tests;

use super::{
    is_agent_mirror_rel, mirror_root, now_stamp, FileLock, LOCK_WAIT, MIRROR_LOCK_NAME,
    SEAL_LDM_MIN_ZST_BYTES, WINDOW_LOG, ZSTD_LEVEL,
};
use crate::{
    mirror_images::strip_line,
    storage::{
        queries,
        transcript_mirror::{self, MirrorRow},
        Storage,
    },
};
use anyhow::{ensure, Context, Result};
use files::{Archive, Identity, Skip};
use scan::Counts;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    fmt::Display,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const WORK: &str = "strip-work";
const PENDING: &str = "PENDING";
const JOURNAL: &str = "journal.json";
const BACKUP_PREFIX: &str = "strip-old-";
const META: &str = "mirror_strip_committed";
const OFFLINE: &str =
    "Do not run uninstall or restore the data folder while strip-images --apply runs.";
pub(super) const PENDING_MESSAGE: &str =
    "the mirror is paused for image stripping; run csr-engine mirror strip-images --apply";

pub(super) fn pending_exists(root: &Path) -> io::Result<bool> {
    Ok(files::metadata(&root.join(WORK).join(PENDING))?.is_some())
}

struct Paths {
    root: PathBuf,
    work: PathBuf,
    transcripts: PathBuf,
}

impl Paths {
    fn new(data: &Path) -> Self {
        let root = mirror_root(data);
        Self {
            work: root.join(WORK),
            transcripts: root.join("transcripts"),
            root,
        }
    }

    fn staged(&self, rel: &str) -> PathBuf {
        self.work.join("new").join(format!("{rel}.zst"))
    }

    fn original(&self, rel: &str) -> PathBuf {
        self.transcripts.join(format!("{rel}.zst"))
    }

    fn backup(&self, id: &str, rel: &str) -> PathBuf {
        self.root
            .join(format!("{BACKUP_PREFIX}{id}"))
            .join(format!("{rel}.zst"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Pending {
    id: String,
    db: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Journal {
    run: Pending,
    entries: Vec<Entry>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Entry {
    rel: String,
    old: Identity,
    new: Identity,
    old_row: MirrorRow,
    new_row: MirrorRow,
    counts: Counts,
}

struct Candidate {
    archive: Archive,
    row: MirrorRow,
    counts: Counts,
}

#[derive(Default)]
struct Report {
    reads: u64,
    partial: u64,
    stripped: u64,
    resumed: u64,
    before: u64,
    after: u64,
    counts: Counts,
    untouched: BTreeMap<&'static str, u64>,
    details: Vec<String>,
    errors: Vec<String>,
    retained: Vec<(PathBuf, u64)>,
}

impl Report {
    fn skip(&mut self, reason: Skip, path: &Path) {
        *self.untouched.entry(reason.label()).or_default() += 1;
        if matches!(
            reason,
            Skip::NonUtf8 | Skip::Symlink | Skip::Device | Skip::Seal
        ) {
            self.detail(path, reason.label());
        }
    }

    fn kept(&mut self, path: &Path, row_state: &str) {
        self.skip(Skip::Kept, path);
        self.detail(path, format!("kept with images ({row_state})"));
    }

    fn detail(&mut self, path: &Path, detail: impl Display) {
        self.details
            .push(format!("{:?}: {detail}", path.as_os_str()));
    }

    fn error(&mut self, path: &Path, error: impl Display) {
        self.errors.push(format!("{:?}: {error}", path.as_os_str()));
    }

    fn published(&mut self, entry: &Entry, resumed: bool) {
        if resumed {
            self.resumed += 1;
        } else {
            self.stripped += 1;
        }
        self.before += entry.old.len;
        self.after += entry.new.len;
        let mut counts = entry.counts;
        // The fresh plan already counted remaining runs for its candidates.
        if !resumed {
            counts.long_base64 = 0;
        }
        self.counts.add(counts);
    }

    fn exit(&self, apply: bool) -> i32 {
        if !self.errors.is_empty() {
            1
        } else if self.partial > 0
            || (apply
                && self
                    .untouched
                    .keys()
                    .any(|&reason| reason != Skip::NoImage.label()))
        {
            3
        } else {
            0
        }
    }

    fn print(&self, apply: bool) {
        if apply {
            println!(
                "Files stripped: {}. Files resumed: {}.",
                self.stripped, self.resumed
            );
            println!(
                "Compressed bytes before: {}. After: {}.",
                self.before, self.after
            );
        } else {
            println!(
                "Files read: {}. Files read in part: {}.",
                self.reads, self.partial
            );
        }
        for (format, count) in self.counts.by_format() {
            println!("{format} images: {count}");
        }
        println!(
            "Image base64 bytes {}: {}",
            if apply { "removed" } else { "removable" },
            self.counts.base64_bytes
        );
        println!(
            "Long base64 runs left in place: {}",
            self.counts.long_base64
        );
        for (reason, count) in &self.untouched {
            println!("Files untouched ({reason}): {count}");
        }
        for detail in &self.details {
            println!("{detail}");
        }
        for error in &self.errors {
            eprintln!("error: {error}");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Locked,
    Planned,
    Built,
    Pending,
    Committed,
    Renamed(usize),
    Published,
    Closed,
}

#[cfg(test)]
type TestTransform = for<'a> fn(&'a [u8]) -> Cow<'a, [u8]>;

#[derive(Default)]
struct Hooks {
    #[cfg(test)]
    stop: Option<Step>,
    #[cfg(test)]
    transform: Option<TestTransform>,
    #[cfg(test)]
    rename_error: Option<i32>,
    #[cfg(test)]
    device: Option<u64>,
}

impl Hooks {
    fn after(&self, step: Step) -> Result<()> {
        #[cfg(test)]
        ensure!(self.stop != Some(step), "test stop after {step:?}");
        #[cfg(not(test))]
        let _ = step;
        Ok(())
    }

    fn transform<'a>(&self, line: &'a [u8]) -> Cow<'a, [u8]> {
        #[cfg(test)]
        if let Some(transform) = self.transform {
            return transform(line);
        }
        strip_line(line)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(test)]
        if let Some(code) = self.rename_error {
            return Err(io::Error::from_raw_os_error(code));
        }
        fs::rename(from, to)
    }

    fn device(&self, root: &Path) -> io::Result<u64> {
        #[cfg(test)]
        if let Some(device) = self.device {
            return Ok(device);
        }
        Ok(fs::metadata(root)?.dev())
    }
}

fn dry_run(paths: &Paths, report: &mut Report) {
    for file in files::archives(&paths.transcripts, report) {
        if file.path.to_str().is_none() {
            report.skip(Skip::NonUtf8, &file.path);
            continue;
        }
        match scan::scan(&file.path) {
            Ok(scan) => {
                if let Some(error) = scan.decode_error {
                    report.counts.add(scan.counts);
                    report.partial += 1;
                    report.detail(
                        &file.path,
                        files::partial_detail(&file.path, file.len, &error),
                    );
                } else if scan.over_cap {
                    report.skip(Skip::LineCap, &file.path);
                    report.detail(&file.path, Skip::LineCap.label());
                } else {
                    report.counts.add(scan.counts);
                    report.reads += 1;
                }
            }
            Err(error) => report.error(&file.path, error),
        }
    }
}

fn plan(
    paths: &Paths,
    db: &Storage,
    archives: Vec<Archive>,
    already_handled: &HashSet<String>,
    report: &mut Report,
    hooks: &Hooks,
) -> Result<Vec<Candidate>> {
    let device = hooks.device(&paths.root)?;
    let mut rows = db.mirror_rows()?;
    let mut candidates = Vec::new();
    for archive in archives {
        let path = &archive.path;
        let Some(rel) = path.strip_prefix(&paths.transcripts)?.to_str() else {
            report.skip(Skip::NonUtf8, path);
            continue;
        };
        let rel = rel.strip_suffix(".zst").unwrap();
        if already_handled.contains(rel) {
            continue;
        }
        match files::check_archive(path, device) {
            Ok(None) => {}
            Ok(Some(reason)) => {
                report.skip(reason, path);
                continue;
            }
            Err(error) => {
                report.error(path, error);
                continue;
            }
        }
        let Some(row) = rows.remove(rel) else {
            report.skip(Skip::NoRow, path);
            continue;
        };
        if row.zst_bytes != archive.len {
            report.skip(Skip::Length, path);
            continue;
        }
        let scan = match scan::scan(path) {
            Ok(scan) => scan,
            Err(error) => {
                report.error(path, error);
                continue;
            }
        };
        if let Some(error) = scan.decode_error {
            report.skip(Skip::Decode, path);
            report.detail(path, files::partial_detail(path, archive.len, &error));
            continue;
        }
        report.counts.long_base64 += scan.counts.long_base64;
        if scan.over_cap {
            report.skip(Skip::LineCap, path);
        } else if scan.counts.base64_bytes == 0 {
            report.skip(Skip::NoImage, path);
        } else {
            candidates.push(Candidate {
                archive,
                row,
                counts: scan.counts,
            });
        }
    }
    let need = candidates
        .iter()
        .map(|candidate| candidate.archive.len)
        .sum::<u64>();
    let free = fs2::available_space(&paths.root)?;
    ensure!(
        free >= need,
        "mirror image strip needs {need} bytes; {free} bytes are available"
    );
    Ok(candidates)
}

fn build_candidate(
    paths: &Paths,
    candidate: Candidate,
    staged: &Path,
    hooks: &Hooks,
) -> Result<Entry> {
    let Candidate {
        archive,
        row: old_row,
        counts,
    } = candidate;
    let old = files::identity(&archive.path)?.context("original file disappeared")?;
    ensure!(
        old.len == old_row.zst_bytes,
        "original file length changed since planning"
    );
    files::directories(&paths.work, staged.parent().unwrap(), true)?;
    let mut input = scan::decoder(File::open(&archive.path)?)?;
    let out = files::create_file(staged)?;
    let mut encoder =
        zstd::stream::write::Encoder::new(BufWriter::with_capacity(1 << 20, out), ZSTD_LEVEL)?;
    encoder.include_checksum(true)?;
    if old.len >= SEAL_LDM_MIN_ZST_BYTES {
        encoder.long_distance_matching(true)?;
        encoder.window_log(WINDOW_LOG)?;
    }
    let mut line = Vec::new();
    while scan::read_line(&mut input, &mut line)? != 0 {
        encoder.write_all(&hooks.transform(&line))?;
    }
    let out = encoder
        .finish()?
        .into_inner()
        .map_err(|error| error.into_error())?;
    out.sync_all()?;
    drop(out);
    drop(line);
    let mut verified = scan::verify(&archive.path, staged)?;
    verified.counts.long_base64 = counts.long_base64;
    ensure!(
        counts == verified.counts,
        "verified image counts differ from the plan"
    );
    let new = files::identity(staged)?.context("verified replacement disappeared")?;
    let rel = old_row.rel_path.clone();
    let mut new_row = MirrorRow {
        zst_bytes: new.len,
        frames: 1,
        sealed: true,
        updated_at: now_stamp(),
        ..old_row.clone()
    };
    if is_agent_mirror_rel(&rel) {
        new_row.source_bytes = verified.decoded_len;
        new_row.tail_hash = verified.decoded_hash.to_hex().to_string();
    }
    Ok(Entry {
        rel,
        old,
        new,
        old_row,
        new_row,
        counts,
    })
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let mut file = BufWriter::new(files::create_file(path)?);
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.get_ref().sync_all()?;
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "{} is not a regular file",
        path.display()
    );
    Ok(serde_json::from_reader(BufReader::new(File::open(path)?))?)
}

fn durable_journal(paths: &Paths, journal: &Journal) -> Result<()> {
    write_json(&paths.work.join(JOURNAL), journal)?;
    files::sync_tree(&paths.work)?;
    // Publish a complete marker even if the process dies while writing it.
    let marker_part = paths.work.join("PENDING.part");
    write_json(&marker_part, &journal.run)?;
    fs::rename(marker_part, paths.work.join(PENDING))?;
    files::sync_dir(&paths.work)?;
    files::sync_dir(&paths.root)
}

fn verify_active(paths: &Paths, lock: &FileLock, pending: &Pending) -> Result<()> {
    let lock_path = paths.root.join(MIRROR_LOCK_NAME);
    let found = files::metadata(&lock_path)?;
    let held = lock.0.metadata()?;
    ensure!(
        found.is_some_and(|meta| meta.is_file() && files::same_inode(&meta, &held)),
        "{} changed during image stripping",
        lock_path.display()
    );
    let marker = paths.work.join(PENDING);
    let found: Pending = read_json(&marker)
        .with_context(|| format!("{} changed during image stripping", marker.display()))?;
    ensure!(
        &found == pending,
        "{} changed during image stripping",
        marker.display()
    );
    Ok(())
}

fn valid_rel(rel: &str) -> bool {
    !rel.contains('\0') && rel.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn validate_journal(journal: &Journal, pending: &Pending) -> Result<()> {
    ensure!(&journal.run == pending, "journal does not match PENDING");
    ensure!(
        uuid::Uuid::parse_str(&pending.id).is_ok(),
        "invalid image strip identifier"
    );
    let mut seen = HashSet::new();
    for item in &journal.entries {
        ensure!(
            valid_rel(&item.rel)
                && seen.insert(&item.rel)
                && item.rel == item.old_row.rel_path
                && item.rel == item.new_row.rel_path
                && item.old.len == item.old_row.zst_bytes
                && item.new.len == item.new_row.zst_bytes
                && item.new_row.frames == 1
                && item.new_row.sealed,
            "invalid or duplicate journal entry {:?}",
            item.rel
        );
    }
    Ok(())
}

fn commit(db: &Storage, journal: &Journal) -> Result<()> {
    db.with_transaction(|tx| {
        for entry in &journal.entries {
            transcript_mirror::upsert(tx, &entry.new_row)?;
        }
        queries::set_meta(tx, META, &journal.run.id)?;
        Ok(())
    })
}

fn close(paths: &Paths, db: &Storage, restore: &[&MirrorRow], resolved: bool) -> Result<()> {
    db.with_transaction(|tx| {
        for row in restore {
            transcript_mirror::upsert(tx, row)?;
        }
        if resolved {
            tx.execute("DELETE FROM meta WHERE key = ?1", [META])?;
        }
        Ok(())
    })?;
    if resolved {
        fs::remove_file(paths.work.join(JOURNAL))?;
        files::sync_dir(&paths.work)?;
        fs::remove_file(paths.work.join(PENDING))?;
        files::remove_work(&paths.work)?;
    }
    Ok(())
}

fn link_original(paths: &Paths, original: &Path, backup: &Path) -> Result<()> {
    files::directories(&paths.root, backup.parent().unwrap(), true)?;
    match files::metadata(backup)? {
        Some(meta) => ensure!(
            meta.is_file() && files::same_inode(&meta, &fs::symlink_metadata(original)?),
            "{} already names a different inode",
            backup.display()
        ),
        None => fs::hard_link(original, backup)?,
    }
    Ok(())
}

fn entry_identity(paths: &Paths, path: &Path) -> Result<Option<Identity>> {
    if files::directories(&paths.root, path.parent().unwrap(), false)? {
        files::identity(path)
    } else {
        Ok(None)
    }
}

fn sync_rename(original: &Path, replacement: &Path) -> Result<()> {
    files::sync_dir(original.parent().unwrap())?;
    files::sync_dir(replacement.parent().unwrap())
}

/// Returns false when a file or row needs manual recovery. A durable marker
/// still guards it, even though the other entries can finish.
fn publish(
    paths: &Paths,
    lock: &FileLock,
    db: &Storage,
    journal: &Journal,
    resumed: bool,
    report: &mut Report,
    hooks: &Hooks,
) -> Result<bool> {
    verify_active(paths, lock, &journal.run)?;
    let mut restore = Vec::new();
    let mut resolved = true;
    let mut renamed = 0;
    for entry in &journal.entries {
        let original = paths.original(&entry.rel);
        let staged = paths.staged(&entry.rel);
        let backup = paths.backup(&journal.run.id, &entry.rel);
        let current = entry_identity(paths, &original);
        let current_is_old = matches!(&current, Ok(Some(found)) if found == &entry.old);
        let current_is_new = matches!(&current, Ok(Some(found)) if found == &entry.new);
        // The exclusive lock also protects the row through rename. A previous
        // close may have restored it while another entry kept PENDING alive.
        let row = db.mirror_row(&entry.rel)?;
        let row_is_new = row.as_ref() == Some(&entry.new_row);
        let row_is_old = row.as_ref() == Some(&entry.old_row);
        if current_is_old && row_is_old && !row_is_new {
            report.kept(&original, "old row already restored");
            continue;
        }
        if current_is_new && row_is_new {
            // A preceding process may have stopped immediately after rename.
            match entry_identity(paths, &backup) {
                Ok(Some(found)) if found == entry.old => {
                    files::sync_through(backup.parent().unwrap(), &paths.root)?;
                }
                _ => report.error(
                    &original,
                    format!(
                        "published; old copy not found or changed at {}",
                        backup.display()
                    ),
                ),
            }
            sync_rename(&original, &staged)?;
            report.published(entry, resumed);
            continue;
        }
        let replacement = entry_identity(paths, &staged);
        if !current_is_old || !row_is_new {
            let actual = current
                .as_ref()
                .ok()
                .and_then(|found| found.as_ref())
                .map(|found| found.len);
            let staged_len = replacement
                .as_ref()
                .ok()
                .and_then(|found| found.as_ref())
                .map(|found| found.len);
            let row_state = if row_is_new {
                "new row"
            } else if row_is_old {
                "old row"
            } else if row.is_none() {
                "missing row"
            } else {
                "unexpected row"
            };
            report.error(&original, format!(
                "cannot reconcile the public file with its {row_state}. Public length {actual:?}, staged length {staged_len:?}, recorded old length {}, recorded new length {}. Mirror stays paused",
                entry.old.len, entry.new.len
            ));
            resolved = false;
            continue;
        }
        let replacement = match replacement {
            Ok(found) => found,
            Err(error) => {
                report.error(
                    &staged,
                    format!("could not verify replacement; mirror stays paused: {error:#}"),
                );
                resolved = false;
                continue;
            }
        };
        if replacement.as_ref() != Some(&entry.new) {
            report.kept(
                &original,
                "replacement missing or changed, new row queued for restoration",
            );
            restore.push(&entry.old_row);
            continue;
        }
        if let Err(error) = link_original(paths, &original, &backup) {
            report.error(
                &original,
                format!("could not link original at {}: {error:#}", backup.display()),
            );
            report.kept(&original, "link failed, new row queued for restoration");
            restore.push(&entry.old_row);
            continue;
        }
        // Make the second name durable BEFORE replacing the public name.
        files::sync_through(backup.parent().unwrap(), &paths.root)?;
        verify_active(paths, lock, &journal.run)?;
        match hooks.rename(&staged, &original) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
                report.error(&original, error);
                report.kept(
                    &original,
                    "rename crossed filesystems, new row queued for restoration",
                );
                restore.push(&entry.old_row);
                continue;
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("publishing {}; mirror stays paused", original.display())
                })
            }
        }
        renamed += 1;
        hooks.after(Step::Renamed(renamed))?;
        sync_rename(&original, &staged)?;
        report.published(entry, resumed);
    }
    hooks.after(Step::Published)?;
    verify_active(paths, lock, &journal.run)?;
    close(paths, db, &restore, resolved)?;
    hooks.after(Step::Closed)?;
    Ok(resolved)
}

fn marker(paths: &Paths, db_path: &Path, report: &mut Report) -> Result<Option<Pending>> {
    let Some(work) = files::metadata(&paths.work)? else {
        return Ok(None);
    };
    ensure!(
        work.is_dir(),
        "{} is not a real directory",
        paths.work.display()
    );
    if !pending_exists(&paths.root)? {
        files::remove_work(&paths.work)?;
        report.detail(&paths.work, "discarded staging without a pending marker");
        return Ok(None);
    }
    let pending: Pending = read_json(&paths.work.join(PENDING))
        .context("cannot read the pending image strip marker; the mirror stays paused")?;
    let canonical = db_path.canonicalize().with_context(|| {
        format!(
            "cannot resolve {}; pending image strip belongs to {}",
            db_path.display(),
            pending.db.display()
        )
    })?;
    ensure!(
        canonical == pending.db,
        "pending image strip belongs to {}; requested database is {}; the mirror stays paused",
        pending.db.display(),
        canonical.display()
    );
    Ok(Some(pending))
}

#[derive(PartialEq, Eq, Debug)]
enum Outcome {
    Done,
    Busy,
}

fn apply(paths: &Paths, db_path: &Path, report: &mut Report, hooks: &Hooks) -> Result<Outcome> {
    ensure!(
        std::env::var_os("CSR_MIRROR_KEEP_IMAGES").is_none(),
        "CSR_MIRROR_KEEP_IMAGES is set; cannot apply image stripping"
    );
    let Some(root) = files::metadata(&paths.root)? else {
        return Ok(Outcome::Done);
    };
    ensure!(
        root.is_dir(),
        "{} is not a real directory",
        paths.root.display()
    );
    let Some(lock) = exclusive_lock(paths)? else {
        return Ok(Outcome::Busy);
    };
    let result = apply_locked(paths, db_path, &lock, report, hooks);
    match files::backups(&paths.root) {
        Ok(folders) => report.retained = folders,
        Err(error) => report.error(&paths.root, format!("{error:#}")),
    }
    result
}

fn exclusive_lock(paths: &Paths) -> Result<Option<FileLock>> {
    let path = paths.root.join(MIRROR_LOCK_NAME);
    if let Some(meta) = files::metadata(&path)? {
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "{} is not a private lock file",
            path.display()
        );
    }
    Ok(FileLock::acquire(&path, true, LOCK_WAIT)?)
}

fn apply_locked(
    paths: &Paths,
    db_path: &Path,
    lock: &FileLock,
    report: &mut Report,
    hooks: &Hooks,
) -> Result<Outcome> {
    hooks.after(Step::Locked)?;
    let pending = marker(paths, db_path, report)?;
    let db = Storage::open(db_path)?;
    db.with_connection(|conn| {
        conn.execute_batch("PRAGMA synchronous=FULL")?;
        Ok(())
    })?;
    let mut handled = HashSet::new();
    let committed = db.get_meta(META)?.unwrap_or_default();
    if let Some(pending) = pending {
        if committed.is_empty() {
            files::remove_work(&paths.work)?;
            report.detail(
                &paths.work,
                "discarded staging with no committed run ID in this database",
            );
        } else {
            ensure!(
                committed == pending.id,
                "pending image strip ID differs from committed ID; the mirror stays paused"
            );
            let journal = (|| {
                let journal = read_json(&paths.work.join(JOURNAL))?;
                validate_journal(&journal, &pending)?;
                Ok::<_, anyhow::Error>(journal)
            })()
            .context("cannot read the committed image strip journal; rows may describe files that were not published; the mirror stays paused")?;
            if !publish(paths, lock, &db, &journal, true, report, hooks)? {
                return Ok(Outcome::Done);
            }
            handled.extend(journal.entries.into_iter().map(|entry| entry.rel));
        }
    } else {
        ensure!(
            committed.is_empty(),
            "image strip commit ID exists without a pending marker"
        );
    }
    let archives = files::archives(&paths.transcripts, report);
    let candidates = plan(paths, &db, archives, &handled, report, hooks)?;
    hooks.after(Step::Planned)?;
    if candidates.is_empty() {
        return Ok(Outcome::Done);
    }
    let run = Pending {
        id: uuid::Uuid::new_v4().to_string(),
        db: db_path.canonicalize()?,
    };
    files::directories(&paths.root, &paths.work, true)?;
    let mut journal = Journal {
        run,
        entries: Vec::new(),
    };
    for candidate in candidates {
        let path = candidate.archive.path.clone();
        let staged = paths.staged(&candidate.row.rel_path);
        match build_candidate(paths, candidate, &staged, hooks) {
            Ok(entry) => journal.entries.push(entry),
            Err(error) => {
                report.error(
                    &path,
                    format!("could not build a verified replacement: {error:#}"),
                );
                match fs::remove_file(&staged) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => report.error(&staged, error),
                }
            }
        }
    }
    hooks.after(Step::Built)?;
    if journal.entries.is_empty() {
        files::remove_work(&paths.work)?;
        return Ok(Outcome::Done);
    }
    if let Err(error) = durable_journal(paths, &journal) {
        if let Err(cleanup) = files::remove_work(&paths.work) {
            report.error(
                &paths.work,
                format!("could not discard uncommitted staging: {cleanup:#}"),
            );
        }
        return Err(error).context("could not make the image strip journal durable");
    }
    hooks.after(Step::Pending)?;
    verify_active(paths, lock, &journal.run)?;
    commit(&db, &journal)?;
    hooks.after(Step::Committed)?;
    publish(paths, lock, &db, &journal, false, report, hooks)?;
    Ok(Outcome::Done)
}

fn purge_old(paths: &Paths, yes: bool) -> Result<i32> {
    let _lock = if yes {
        let Some(root) = files::metadata(&paths.root)? else {
            println!("No retained original folders.");
            return Ok(0);
        };
        ensure!(
            root.is_dir(),
            "{} is not a real directory",
            paths.root.display()
        );
        let Some(lock) = exclusive_lock(paths)? else {
            eprintln!("the mirror is busy; try again");
            return Ok(75);
        };
        ensure!(!pending_exists(&paths.root)?, "{PENDING_MESSAGE}");
        Some(lock)
    } else {
        None
    };
    let folders = files::backups(&paths.root)?;
    for (folder, size) in &folders {
        if yes {
            fs::remove_dir_all(folder).with_context(|| format!("removing {}", folder.display()))?;
        }
        println!(
            "{} ({} bytes){}",
            folder.display(),
            size,
            if yes { " deleted" } else { "" }
        );
    }
    if folders.is_empty() {
        println!("No retained original folders.");
    } else if yes {
        files::sync_dir(&paths.root)?;
    }
    Ok(0)
}

pub(crate) fn run(data: &Path, db: &Path, apply_flag: bool, purge: bool, yes: bool) -> Result<i32> {
    let paths = Paths::new(data);
    if purge {
        return purge_old(&paths, yes);
    }
    let mut report = Report::default();
    if apply_flag {
        println!("{OFFLINE}");
        match apply(&paths, db, &mut report, &Hooks::default()) {
            Ok(Outcome::Done) => {}
            Ok(Outcome::Busy) => {
                eprintln!("the mirror is busy; try again");
                return Ok(75);
            }
            Err(error) => report.error(&paths.root, format!("{error:#}")),
        }
        for (path, bytes) in &report.retained {
            println!("Retained originals at {} ({bytes} bytes)", path.display());
        }
        let db_arg = db.display().to_string().replace('\'', "'\\''");
        println!("Purge retained originals with csr-engine --db-path '{db_arg}' mirror strip-images --purge-old --yes");
    } else {
        dry_run(&paths, &mut report);
    }
    report.print(apply_flag);
    Ok(report.exit(apply_flag))
}

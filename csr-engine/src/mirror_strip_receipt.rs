//! SQLite commits a compact receipt with the rows. Its digest authenticates
//! the manifest, which can grow with the number of candidates.
use super::*;
use std::io::Read;

const PREFIX: &str = "mirror_strip_receipt:";
const ACCEPTED: &str = "accepted.json";
type Manifest = BTreeMap<String, (Identity, Identity, MirrorRow)>;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum State {
    Active,
    Closed,
    Purging,
    Purged,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    run: Pending,
    journal_digest: String,
    manifest_digest: String,
    count: usize,
    state: State,
}

fn key(id: &str) -> String {
    format!("{PREFIX}{id}")
}

fn digest(value: &impl serde::Serialize) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(value)?)
        .to_hex()
        .to_string())
}

fn retained_manifest(paths: &Paths, id: &str) -> PathBuf {
    paths.root.join("strip-receipts").join(format!("{id}.json"))
}

fn next_manifest(path: &Path, previous: &str, selected: &str) -> Result<PathBuf> {
    let old = blake3::Hash::from_hex(previous)?;
    let new = blake3::Hash::from_hex(selected)?;
    Ok(path.with_extension(format!("{old}.{new}.next")))
}

fn prepare_subset(path: &Path, bytes: &[u8]) -> Result<()> {
    // A kill may leave a prefix in this digest-specific slot. Never replace
    // an unknown file just because it has a reserved-looking name.
    if let Some(meta) = files::metadata(path)? {
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.len() <= bytes.len() as u64,
            "unexpected subset manifest at {}",
            path.display()
        );
        let prefix = fs::read(path)?;
        ensure!(
            bytes.starts_with(&prefix),
            "subset manifest differs at {}",
            path.display()
        );
        let mut out = fs::OpenOptions::new().append(true).open(path)?;
        out.write_all(&bytes[prefix.len()..])?;
        out.sync_all()?;
    } else {
        let mut out = files::create_file(path)?;
        out.write_all(bytes)?;
        out.sync_all()?;
    }
    files::sync_dir(path.parent().unwrap())
}

impl Receipt {
    fn save(&self, conn: &rusqlite::Connection) -> Result<()> {
        queries::set_meta(conn, &key(&self.run.id), &serde_json::to_string(self)?)
    }

    fn load_manifest(&self, path: &Path) -> Result<Manifest> {
        let manifest: Manifest = read_json(path)
            .with_context(|| format!("cannot read committed manifest {}", path.display()))?;
        ensure!(
            manifest.len() == self.count && digest(&manifest)? == self.manifest_digest,
            "committed manifest differs at {}",
            path.display()
        );
        Ok(manifest)
    }
}

pub(super) fn commit(paths: &Paths, db: &Storage, journal: &Journal, hooks: &Hooks) -> Result<()> {
    let journal_digest = digest(journal)?;
    db.with_transaction(|tx| {
        // Take the write lock before comparing rows. If the manifest cannot
        // reach disk, this transaction rolls back all accepted rows and META.
        queries::set_meta(tx, META, &journal.run.id)?;
        let mut accepted = Manifest::new();
        for entry in &journal.entries {
            if transcript_mirror::lookup(tx, &entry.rel)?.as_ref() == Some(&entry.old_row) {
                transcript_mirror::upsert(tx, &entry.new_row)?;
                accepted.insert(
                    entry.rel.clone(),
                    (entry.old.clone(), entry.new.clone(), entry.new_row.clone()),
                );
            }
        }
        write_json(&paths.work.join(ACCEPTED), &accepted)?;
        hooks.after(Step::AcceptedWrite)?;
        files::sync_dir(&paths.work)?;
        Receipt {
            run: journal.run.clone(),
            journal_digest,
            manifest_digest: digest(&accepted)?,
            count: accepted.len(),
            state: State::Active,
        }
        .save(tx)
    })
}

fn read(db: &Storage, run: &Pending) -> Result<Receipt> {
    let json = db.get_meta(&key(&run.id))?.context("no database receipt; inspect and preserve the retained originals, then remove the reviewed folder manually")?;
    let receipt: Receipt = serde_json::from_str(&json)?;
    ensure!(
        &receipt.run == run,
        "receipt belongs to another run or database"
    );
    Ok(receipt)
}

pub(super) fn require_absent_or_closed(paths: &Paths, db: &Storage, run: &Pending) -> Result<()> {
    if db.get_meta(&key(&run.id))?.is_some() {
        let state = read(db, run)?.state;
        // Purge may itself have stopped after the marker was lifted and
        // before the last strip metadata was cleaned. Its receipt still
        // identifies that run. It cannot authorize discarding staged text.
        ensure!(
            state == State::Closed
                || (matches!(state, State::Purging | State::Purged)
                    && !pending_exists(&paths.root)?
                    && recovery::metadata_only(&paths.work)?),
            "committed receipt is still open; staging preserved"
        );
        let retained = plan_purge(paths, &run.db, db, run.id.clone())?;
        if pending_exists(&paths.root)? {
            for file in retained.files {
                file.verify(paths, db)?;
            }
        }
    } else {
        let backup = paths.root.join(format!("{BACKUP_PREFIX}{}", run.id));
        ensure!(
            files::metadata(&backup)?.is_none()
                && files::metadata(&retained_manifest(paths, &run.id))?.is_none(),
            "retained originals without a matching database receipt; preserve staging and inspect the database and mirror backups"
        );
    }
    Ok(())
}

pub(super) fn accepted(paths: &Paths, db: &Storage, journal: &Journal) -> Result<HashSet<String>> {
    let receipt = read(db, &journal.run)?;
    ensure!(
        receipt.state == State::Active && receipt.journal_digest == digest(journal)?,
        "journal differs from the active committed receipt"
    );
    Ok(receipt
        .load_manifest(&paths.work.join(ACCEPTED))?
        .into_keys()
        .collect())
}

/// Publish the retained subset durably before clearing the active key.
/// Repetition after a crash uses the still-authoritative active manifest.
pub(super) fn finish(
    paths: &Paths,
    tx: &rusqlite::Transaction<'_>,
    run: &Pending,
    hooks: &Hooks,
) -> Result<()> {
    let k = key(&run.id);
    let json = queries::get_meta(tx, &k)?.context("missing active receipt")?;
    let mut receipt: Receipt = serde_json::from_str(&json)?;
    ensure!(
        receipt.run == *run && receipt.state == State::Active,
        "wrong receipt at close"
    );
    let folder = paths.root.join(format!("{BACKUP_PREFIX}{}", run.id));
    if files::metadata(&folder)?.is_none() {
        tx.execute("DELETE FROM meta WHERE key=?1", [&k])?;
        return Ok(());
    }
    let mut kept = Manifest::new();
    for (rel, identities) in receipt.load_manifest(&paths.work.join(ACCEPTED))? {
        let path = paths.backup(&run.id, &rel);
        if let Some(actual) = entry_identity(paths, &path)? {
            ensure!(
                actual == identities.0 && fs::metadata(&path)?.nlink() == 1,
                "retained file is changed or linked at {}; mirror stays paused",
                path.display()
            );
            kept.insert(rel, identities);
        }
    }
    let target = retained_manifest(paths, &run.id);
    let dir = target.parent().unwrap();
    files::directories(&paths.root, dir, true)?;
    let tmp = paths.work.join("retained.part");
    clear_scratch(paths, || Ok(serde_json::to_vec(&kept)?))?;
    write_metadata(&tmp, &kept, hooks, Step::ReceiptWrite)?;
    let kept_digest = digest(&kept)?;
    if let Some(found) = files::identity(&target)? {
        ensure!(
            found.b3 == kept_digest,
            "existing retained manifest differs at {}; preserve it before retrying",
            target.display()
        );
    }
    fs::rename(tmp, &target)?;
    files::sync_through(dir, &paths.root)?;
    files::sync_dir(&paths.work)?;
    receipt.manifest_digest = kept_digest;
    receipt.count = kept.len();
    receipt.state = State::Closed;
    receipt.save(tx)
}

pub(super) fn clear_closed_scratch(paths: &Paths, db: &Storage, run: &Pending) -> Result<()> {
    clear_scratch(paths, || {
        let receipt = read(db, run)?;
        ensure!(
            receipt.state == State::Closed,
            "cannot identify closed receipt scratch"
        );
        Ok(serde_json::to_vec(
            &receipt.load_manifest(&retained_manifest(paths, &run.id))?,
        )?)
    })
}

fn clear_scratch(paths: &Paths, expected: impl FnOnce() -> Result<Vec<u8>>) -> Result<()> {
    let mut scratch = Vec::new();
    for entry in fs::read_dir(&paths.work)? {
        let entry = entry?;
        if is_receipt_temp(&entry.file_name()) {
            scratch.push(entry.path());
        }
    }
    if scratch.is_empty() {
        return Ok(());
    }
    let expected = expected()?;
    for path in &scratch {
        let file = File::open(path)?;
        ensure!(
            file.metadata()?.len() <= expected.len() as u64,
            "unexpected receipt scratch at {}",
            path.display()
        );
        let mut bytes = Vec::new();
        file.take(expected.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            expected.starts_with(&bytes),
            "unexpected receipt scratch at {}",
            path.display()
        );
    }
    for path in scratch {
        fs::remove_file(path)?;
    }
    files::sync_dir(&paths.work)
}

pub(super) fn is_receipt_temp(name: &std::ffi::OsStr) -> bool {
    name == "retained.part"
        || name
            .to_str()
            .and_then(|s| s.strip_prefix(".tmp"))
            .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

struct PurgePlan {
    receipt: Receipt,
    files: Vec<RetainedFile>,
    dirs: Vec<PathBuf>,
    manifest: PathBuf,
    staged_manifest: Option<PathBuf>,
}

struct RetainedFile {
    path: PathBuf,
    old: Identity,
    new: Identity,
    row: MirrorRow,
}

impl PurgePlan {
    fn save_subset(&mut self, db: &Storage, kept: &Manifest, hooks: &Hooks) -> Result<()> {
        if kept.len() == self.receipt.count {
            return Ok(());
        }
        // Keep both manifests until SQLite durably selects the new one.
        let bytes = serde_json::to_vec(kept)?;
        let selected = blake3::hash(&bytes).to_hex().to_string();
        let next = next_manifest(&self.manifest, &self.receipt.manifest_digest, &selected)?;
        prepare_subset(&next, &bytes)?;
        hooks.after(Step::SubsetPrepared)?;
        self.receipt.count = kept.len();
        let previous = std::mem::replace(&mut self.receipt.manifest_digest, selected);
        db.with_connection(|conn| self.receipt.save(conn))?;
        hooks.after(Step::SubsetSelected)?;
        ensure!(
            files::identity(&self.manifest)?.is_some_and(|id| id.b3 == previous),
            "previous retained manifest changed at {}; preserving both manifests",
            self.manifest.display()
        );
        fs::rename(next, &self.manifest)?;
        files::sync_dir(self.manifest.parent().unwrap())
    }
}

impl RetainedFile {
    fn manifest_entry(&self) -> (String, (Identity, Identity, MirrorRow)) {
        (
            self.row.rel_path.clone(),
            (self.old.clone(), self.new.clone(), self.row.clone()),
        )
    }

    fn verify(&self, paths: &Paths, db: &Storage) -> Result<()> {
        let rel = &self.row.rel_path;
        ensure!(
            entry_identity(paths, &self.path)?.as_ref() == Some(&self.old),
            "retained bytes differ for {}",
            self.path.display()
        );
        ensure!(
            entry_identity(paths, &paths.original(rel))?.as_ref() == Some(&self.new),
            "public archive changed for {rel}; keeping original"
        );
        ensure!(
            db.mirror_row(rel)?.as_ref() == Some(&self.row),
            "public state row changed for {rel}; keeping original"
        );
        ensure!(
            fs::metadata(&self.path)?.nlink() == 1,
            "retained archive shares an inode"
        );
        Ok(())
    }
}

fn plan_purge(paths: &Paths, db_path: &Path, db: &Storage, id: String) -> Result<PurgePlan> {
    ensure!(
        uuid::Uuid::parse_str(&id)?.to_string() == id,
        "invalid backup run id"
    );
    let run = Pending {
        id,
        db: db_path.canonicalize()?,
    };
    let folder = paths.root.join(format!("{BACKUP_PREFIX}{}", run.id));
    let receipt = read(db, &run)?;
    ensure!(
        receipt.state != State::Active,
        "run has no closed receipt; preserving backups"
    );
    let exists = files::metadata(&folder)?;
    let manifest = retained_manifest(paths, &run.id);
    let mut plan = PurgePlan {
        receipt,
        files: vec![],
        dirs: vec![],
        manifest,
        staged_manifest: None,
    };
    if plan.receipt.state == State::Purged {
        ensure!(exists.is_none(), "backup folder reappeared after purge");
        if files::metadata(&plan.manifest)?.is_some() {
            plan.receipt.load_manifest(&plan.manifest)?;
        }
        return Ok(plan);
    }
    ensure!(
        files::directories(&paths.root, plan.manifest.parent().unwrap(), false)?,
        "missing retained manifest directory"
    );
    let mut expected = match plan.receipt.load_manifest(&plan.manifest) {
        Ok(manifest) => manifest,
        Err(error) => {
            if plan.receipt.state != State::Purging {
                return Err(error);
            }
            // SQLite can select the new digest before its final name is durable.
            let previous: Manifest = read_json(&plan.manifest)?;
            let path = next_manifest(
                &plan.manifest,
                &digest(&previous)?,
                &plan.receipt.manifest_digest,
            )?;
            let manifest = plan.receipt.load_manifest(&path).map_err(|_| error)?;
            plan.staged_manifest = Some(path);
            manifest
        }
    };
    if let Some(dir) = exists {
        ensure!(dir.is_dir(), "unexpected backup path");
        plan.dirs.push(folder.clone());
    } else {
        ensure!(
            plan.receipt.state == State::Purging,
            "closed receipt without its backup folder; check the database and mirror backups"
        );
    }
    let mut i = 0;
    while i < plan.dirs.len() {
        for item in fs::read_dir(&plan.dirs[i])? {
            let item = item?;
            let path = item.path();
            let kind = item.file_type()?;
            if kind.is_dir() {
                plan.dirs.push(path);
                continue;
            }
            ensure!(kind.is_file(), "unexpected backup entry {}", path.display());
            let rel = path
                .strip_prefix(&folder)?
                .to_str()
                .and_then(|s| s.strip_suffix(".zst"))
                .context("unexpected backup filename")?;
            ensure!(valid_rel(rel), "invalid backup path");
            let (old, new, row) = expected
                .remove(rel)
                .with_context(|| format!("unrecorded backup {}", path.display()))?;
            ensure!(
                row.rel_path == rel,
                "retained manifest row names another archive"
            );
            let file = RetainedFile {
                path,
                old,
                new,
                row,
            };
            plan.files.push(file);
        }
        i += 1;
    }
    ensure!(
        expected.is_empty() || plan.receipt.state == State::Purging,
        "recorded backups are missing; nothing removed"
    );
    Ok(plan)
}

#[derive(Default)]
struct PurgeTotals {
    verified_files: u64,
    verified_bytes: u64,
    kept_files: u64,
    kept_bytes: u64,
}

impl PurgeTotals {
    fn kept(&mut self, path: &Path, reason: &anyhow::Error) -> Result<()> {
        let size = fs::symlink_metadata(path)?.len();
        println!("Kept {} ({size} bytes): {reason:#}", path.display());
        self.kept_files += 1;
        self.kept_bytes += size;
        Ok(())
    }

    fn kept_folder(&mut self, folder: &Path, reason: &anyhow::Error) -> Result<()> {
        let mut dirs = vec![folder.to_owned()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    dirs.push(entry.path());
                } else {
                    self.kept(&entry.path(), reason)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn report_paused_folders(folders: &[(PathBuf, u64)]) -> Result<()> {
    let mut totals = PurgeTotals::default();
    let reason = anyhow::anyhow!(PENDING_MESSAGE);
    println!("{reason}");
    for (folder, _) in folders {
        totals.kept_folder(folder, &reason)?;
    }
    println!(
        "Removable files: 0 (0 bytes). Kept files: {} ({} bytes).",
        totals.kept_files, totals.kept_bytes
    );
    Ok(())
}

pub(super) fn purge(
    paths: &Paths,
    db_path: &Path,
    db: &Storage,
    folders: &[(PathBuf, u64)],
    hooks: &Hooks,
    yes: bool,
) -> Result<i32> {
    let mut ids: std::collections::BTreeSet<String> = db.with_connection(|conn| {
        let mut stmt =
            conn.prepare("SELECT key FROM meta WHERE key GLOB 'mirror_strip_receipt:*'")?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(keys
            .into_iter()
            .map(|k| k[PREFIX.len()..].to_owned())
            .collect())
    })?;
    for (folder, _) in folders {
        ids.insert(
            folder
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix(BACKUP_PREFIX))
                .context("invalid backup folder")?
                .to_owned(),
        );
    }
    let mut totals = PurgeTotals::default();
    let mut failures = Vec::new();
    for id in ids {
        let mut plan = match plan_purge(paths, db_path, db, id.clone()) {
            Ok(plan) => plan,
            Err(error) => {
                let name = format!("{BACKUP_PREFIX}{id}");
                if let Some((folder, _)) = folders
                    .iter()
                    .find(|(path, _)| path.file_name() == Some(name.as_ref()))
                {
                    totals.kept_folder(folder, &error)?;
                }
                failures.push(format!("run {id} kept: {error:#}"));
                continue;
            }
        };
        let dir = plan.manifest.parent().unwrap();
        if yes {
            if let Some(next) = &plan.staged_manifest {
                fs::rename(next, &plan.manifest)?;
                files::sync_dir(dir)?;
            }
            if plan.receipt.state == State::Purging
                && !plan.files.is_empty()
                && plan.files.len() != plan.receipt.count
            {
                // Finish the interrupted batch before proving any more removals.
                let present = plan
                    .files
                    .iter()
                    .map(RetainedFile::manifest_entry)
                    .collect();
                plan.save_subset(db, &present, hooks)?;
            }
        }
        if plan.receipt.state != State::Purged {
            let mut kept = Manifest::new();
            if yes && plan.receipt.state != State::Purging {
                plan.receipt.state = State::Purging;
                db.with_connection(|conn| plan.receipt.save(conn))?;
            }
            plan.files.sort_by(|a, b| a.path.cmp(&b.path));
            for file in &plan.files {
                #[cfg(test)]
                if let Some(change) = hooks.before_unlink {
                    change(&file.path);
                }
                if let Err(error) = file.verify(paths, db) {
                    totals.kept(&file.path, &error)?;
                    let (rel, entry) = file.manifest_entry();
                    kept.insert(rel, entry);
                    continue;
                }
                if yes {
                    fs::remove_file(&file.path)?;
                    files::sync_dir(file.path.parent().unwrap())?;
                    hooks.after(Step::PurgeUnlink)?;
                }
                totals.verified_files += 1;
                totals.verified_bytes += file.old.len;
                println!(
                    "{} {} ({} bytes)",
                    if yes { "Removed" } else { "Removable" },
                    file.path.display(),
                    file.old.len
                );
            }
            if !yes {
                continue;
            }
            if !kept.is_empty() {
                plan.save_subset(db, &kept, hooks)?;
                if plan.receipt.state != State::Closed {
                    plan.receipt.state = State::Closed;
                    db.with_connection(|conn| plan.receipt.save(conn))?;
                }
                continue;
            }
            for dir in plan.dirs.iter().rev() {
                files::sync_dir(dir)?;
                fs::remove_dir(dir)?;
            }
            files::sync_dir(&paths.root)?;
            hooks.after(Step::PurgeSynced)?;
            plan.receipt.state = State::Purged;
            db.with_connection(|conn| plan.receipt.save(conn))?;
        }
        if !yes {
            continue;
        }
        if files::metadata(&plan.manifest)?.is_some() {
            plan.receipt.load_manifest(&plan.manifest)?;
            fs::remove_file(&plan.manifest)?;
        }
        files::sync_dir(plan.manifest.parent().unwrap())?;
        db.with_connection(|conn| {
            conn.execute("DELETE FROM meta WHERE key=?1", [key(&plan.receipt.run.id)])?;
            Ok(())
        })?;
    }
    let noun = |n| if n == 1 { "file" } else { "files" };
    println!(
        "{} {} {} ({} bytes). Kept {} {} ({} bytes).",
        if yes { "Removed" } else { "Removable" },
        totals.verified_files,
        noun(totals.verified_files),
        totals.verified_bytes,
        totals.kept_files,
        noun(totals.kept_files),
        totals.kept_bytes
    );
    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(if totals.kept_files == 0 { 0 } else { 3 })
}

#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn ten_thousand_accepted_files_keep_a_bounded_database_receipt() {
        let run = Pending {
            id: "00000000-0000-4000-8000-000000000001".into(),
            db: PathBuf::from("/test/data/csr-engine.db"),
        };
        let mut manifest = Manifest::new();
        for i in 0..10_000 {
            let rel = format!("example/session-{i:05}.jsonl");
            let identity = Identity {
                len: 1200,
                b3: blake3::hash(rel.as_bytes()).to_hex().to_string(),
            };
            let row = MirrorRow {
                rel_path: rel.clone(),
                zst_bytes: 1200,
                frames: 1,
                sealed: true,
                ..super::super::super::empty_row(&rel)
            };
            manifest.insert(rel, (identity.clone(), identity, row));
        }
        let receipt = Receipt {
            run,
            journal_digest: "a".repeat(64),
            manifest_digest: digest(&manifest).unwrap(),
            count: manifest.len(),
            state: State::Closed,
        };
        let size = serde_json::to_vec(&receipt).unwrap().len();
        println!(
            "10,000 files: receipt {size} bytes; manifest {} bytes",
            serde_json::to_vec(&manifest).unwrap().len()
        );
        assert!(size < 512);
    }
}

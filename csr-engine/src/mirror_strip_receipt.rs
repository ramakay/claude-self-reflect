//! SQLite commits a compact receipt with the rows. Its digest authenticates
//! the manifest, which can grow with the number of candidates.
use super::*;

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

pub(super) fn commit(paths: &Paths, db: &Storage, journal: &Journal) -> Result<()> {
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
        ensure!(
            read(db, run)?.state == State::Closed,
            "committed receipt is still open; staging preserved"
        );
        plan_purge(paths, &run.db, db, run.id.clone())?;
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
pub(super) fn finish(paths: &Paths, tx: &rusqlite::Transaction<'_>, run: &Pending) -> Result<()> {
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
    let mut tmp = tempfile::NamedTempFile::new_in(&paths.work)?;
    serde_json::to_writer(tmp.as_file_mut(), &kept)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target)?;
    files::sync_through(dir, &paths.root)?;
    receipt.manifest_digest = digest(&kept)?;
    receipt.count = kept.len();
    receipt.state = State::Closed;
    receipt.save(tx)
}

struct PurgePlan {
    receipt: Receipt,
    files: Vec<RetainedFile>,
    dirs: Vec<PathBuf>,
    manifest: PathBuf,
}

struct RetainedFile {
    path: PathBuf,
    old: Identity,
    new: Identity,
    row: MirrorRow,
}

impl RetainedFile {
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
    let mut expected = plan.receipt.load_manifest(&plan.manifest)?;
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
            file.verify(paths, db)?;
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

pub(super) fn purge(
    paths: &Paths,
    db_path: &Path,
    db: &Storage,
    folders: &[(PathBuf, u64)],
    hooks: &Hooks,
) -> Result<()> {
    let mut ids: HashSet<String> = db.with_connection(|conn| {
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
    let plans = ids
        .into_iter()
        .map(|id| plan_purge(paths, db_path, db, id))
        .collect::<Result<Vec<_>>>()?;
    // Preflight every folder before recording intent or removing the first file.
    for mut plan in plans {
        if plan.receipt.state != State::Purged {
            plan.receipt.state = State::Purging;
            db.with_connection(|conn| plan.receipt.save(conn))?;
            for file in &plan.files {
                #[cfg(test)]
                if let Some(change) = hooks.before_unlink {
                    change(&file.path);
                }
                file.verify(paths, db)?;
                fs::remove_file(&file.path)?;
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
        if files::metadata(&plan.manifest)?.is_some() {
            fs::remove_file(&plan.manifest)?;
        }
        files::sync_dir(plan.manifest.parent().unwrap())?;
        db.with_connection(|conn| {
            conn.execute("DELETE FROM meta WHERE key=?1", [key(&plan.receipt.run.id)])?;
            Ok(())
        })?;
    }
    Ok(())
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

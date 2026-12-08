use super::*;

const OWNER: &str = "owner.json";
const PLAN: &str = "plan.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct Plan {
    run: Pending,
    originals: BTreeMap<String, (Identity, Identity, MirrorRow)>,
}

pub(super) fn start(paths: &Paths, run: &Pending, candidates: &[Candidate]) -> Result<()> {
    files::directories(&paths.root, &paths.work, true)?;
    write_json(&paths.work.join(OWNER), run)?;
    let plan = Plan {
        run: run.clone(),
        originals: candidates
            .iter()
            .map(|candidate| {
                (
                    candidate.row.rel_path.clone(),
                    (
                        candidate.old.clone(),
                        candidate.decoded.clone(),
                        candidate.row.clone(),
                    ),
                )
            })
            .collect(),
    };
    write_json(&paths.work.join(PLAN), &plan)?;
    files::sync_dir(&paths.work)?;
    files::sync_dir(&paths.root)
}

pub(super) fn verify_uncommitted(paths: &Paths, run: &Pending) -> Result<()> {
    let new = paths.work.join("new");
    if !files::directories(&paths.root, &new, false)? {
        return Ok(());
    }
    let mut plan = None;
    let mut dirs = vec![new.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let staged = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(staged);
                continue;
            }
            if plan.is_none() {
                let saved: Plan = read_json(&paths.work.join(PLAN)).with_context(|| {
                    format!(
                        "cannot prove the original identities; preserve {}",
                        paths.work.display()
                    )
                })?;
                ensure!(
                    saved.run == *run,
                    "plan belongs to another run; preserve {}",
                    paths.work.display()
                );
                plan = Some(saved);
            }
            let rel = staged
                .strip_prefix(&new)?
                .to_str()
                .and_then(|v| v.strip_suffix(".zst"));
            let planned = rel.and_then(|v| plan.as_ref()?.originals.get(v));
            let (Some(rel), Some((old, decoded, row))) = (rel, planned) else {
                anyhow::bail!(
                    "unrecorded staged file {}; preserve {}",
                    staged.display(),
                    paths.work.display()
                );
            };
            ensure!(
                kind.is_file() && valid_rel(rel) && row.rel_path == rel,
                "invalid staged path {}; preserve work",
                staged.display()
            );
            let original = paths.original(rel);
            // A normal seal before PENDING changes compressed bytes while
            // preserving every decoded byte. Both proofs are content-based.
            let actual = entry_identity(paths, &original)?;
            let intact = actual.as_ref() == Some(old)
                || (actual.is_some() && decoded_matches(&original, decoded).unwrap_or(false));
            ensure!(intact && redundant(&original,&staged).unwrap_or(false),
                "original changed at {}; preserving all staged text under {}. Inspect {} and restore the verified text by hand before retrying",
                original.display(), paths.work.display(), staged.display());
        }
    }
    Ok(())
}

/// A complete decoded prefix can be regenerated from the verified public
/// file. A damaged stream with ambiguous bytes is kept for manual review.
pub(super) fn redundant(original: &Path, staged: &Path) -> Result<bool> {
    use std::io::BufRead;
    let size = fs::metadata(staged)?.len();
    if size < 4 {
        return Ok([0x28, 0xb5, 0x2f, 0xfd].starts_with(&fs::read(staged)?));
    }
    let mut staged = scan::decoder(File::open(staged)?)?;
    let mut public = scan::decoder(File::open(original)?)?;
    let mut line = Vec::new();
    while !staged.fill_buf()?.is_empty() {
        if scan::read_line(&mut public, &mut line)? == 0 {
            return Ok(false);
        }
        let expected = strip_line(&line);
        let mut remaining = expected.as_ref();
        while !remaining.is_empty() {
            let available = staged.fill_buf()?;
            if available.is_empty() {
                return Ok(true);
            }
            let n = available.len().min(remaining.len());
            if available[..n] != remaining[..n] {
                return Ok(false);
            }
            staged.consume(n);
            remaining = &remaining[n..];
        }
    }
    Ok(true)
}

fn decoded_matches(path: &Path, expected: &Identity) -> Result<bool> {
    use std::io::Read;
    let mut reader = scan::decoder(File::open(path)?)?.take(expected.len + 1);
    let mut hash = blake3::Hasher::new();
    let len = io::copy(&mut reader, &mut hash)?;
    Ok(len == expected.len && hash.finalize().to_hex().as_str() == expected.b3)
}

/// Check every available binding before opening the writable connection.
/// OWNER is durable before the first staged file. Older journals and markers
/// can also identify their database. Ambiguous work is kept for inspection.
pub(super) fn owner(paths: &Paths, db_path: &Path) -> Result<Option<Pending>> {
    let Some(work) = files::metadata(&paths.work)? else {
        return Ok(None);
    };
    ensure!(work.is_dir(), "image strip work is not a directory");
    for entry in fs::read_dir(&paths.work)? {
        let entry = entry?;
        let name = entry.file_name();
        let kind = entry.file_type()?;
        let known = match name.to_str() {
            Some("new") => kind.is_dir(),
            Some(OWNER | PLAN | JOURNAL | PENDING | "PENDING.part" | "accepted.json") => {
                kind.is_file()
            }
            _ => false,
        };
        ensure!(
            known,
            "unrecognized image strip file {}; preserving {}",
            entry.path().display(),
            paths.work.display()
        );
    }
    let mut owner: Option<Pending> = None;
    let canonical = db_path.canonicalize()?;
    for name in [PENDING, OWNER, "PENDING.part", JOURNAL] {
        let path = paths.work.join(name);
        if files::metadata(&path)?.is_none() {
            continue;
        }
        // A partial staged journal cannot have committed: OWNER is durable
        // first. The active DB id is still required before discarding it.
        let run: Pending = if name == JOURNAL {
            match read_json::<Journal>(&path) {
                Ok(journal) => journal.run,
                Err(_) if owner.is_some() => continue,
                Err(error) => return Err(error),
            }
        } else if name == "PENDING.part" && owner.is_some() {
            match read_json(&path) {
                Ok(run) => run,
                Err(_) => continue,
            }
        } else {
            read_json(&path)?
        };
        ensure!(
            canonical == run.db,
            "pending image strip belongs to {}; requested database is {}; mirror stays paused",
            run.db.display(),
            canonical.display()
        );
        ensure!(
            uuid::Uuid::parse_str(&run.id)?.to_string() == run.id,
            "invalid strip run id"
        );
        ensure!(
            owner.as_ref().is_none_or(|known| known == &run),
            "strip run identity files disagree"
        );
        owner = Some(run);
    }
    ensure!(
        owner.is_some() || fs::read_dir(&paths.work)?.next().is_none(),
        "cannot identify staging owner; work preserved"
    );
    Ok(owner)
}

pub(super) fn discard(paths: &Paths, db: &Storage, owner: Option<&Pending>) -> Result<()> {
    ensure!(
        db.get_meta(META)?.unwrap_or_default().is_empty(),
        "image strip commit ID exists; staging preserved"
    );
    if let Some(run) = owner {
        receipt::require_absent_or_closed(paths, db, run)?;
        verify_uncommitted(paths, run)?;
    }
    let marker = paths.work.join(PENDING);
    if files::metadata(&marker)?.is_some() {
        fs::remove_file(marker)?;
        files::sync_dir(&paths.work)?;
    }
    files::remove_work(&paths.work)
}

pub(super) fn detach(paths: &Paths, db: &Storage, run: &Pending, entry: &Entry) -> Result<()> {
    let original = paths.original(&entry.rel);
    let backup = paths.backup(&run.id, &entry.rel);
    if !files::directories(&paths.root, backup.parent().unwrap(), false)? {
        return Ok(());
    }
    let Some(link) = files::metadata(&backup)? else {
        return Ok(());
    };
    ensure!(
        db.get_meta(META)?.as_deref() == Some(&run.id),
        "commit id changed; mirror stays paused"
    );
    ensure!(
        link.is_file()
            && files::same_inode(&link, &fs::symlink_metadata(&original)?)
            && entry_identity(paths, &original)?.as_ref() == Some(&entry.old),
        "cannot verify provisional link at {}; mirror stays paused",
        backup.display()
    );
    fs::remove_file(&backup)?;
    files::sync_dir(backup.parent().unwrap())
}

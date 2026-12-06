use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{is_permanent_corruption, newest_verified_backup, verify_database};

/// Earlier releases already produced a nightly live snapshot. It can be
/// the only recoverable copy on the first startup after an upgrade.
pub(super) fn newest(keep: &Path) -> Result<Option<PathBuf>> {
    let hourly = newest_verified_backup(keep)?;
    let Some(data) = keep.parent() else {
        return Ok(hourly);
    };
    let nightly = data.join("db-backups/bridge.nightly.db");
    let mut paths: Vec<_> = hourly.into_iter().chain(std::iter::once(nightly)).collect();
    // Operators also kept full dated snapshots under bridge-archive. Its
    // rolling archive.db contains retention data and is never a restore source.
    let archive = data.join("bridge-archive");
    match fs::read_dir(archive) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                let stamp = name
                    .to_str()
                    .and_then(|n| n.strip_prefix("bridge-")?.strip_suffix(".db"));
                if stamp.is_some_and(|s| {
                    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d-%H%M").is_ok()
                }) {
                    paths.push(entry.path());
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut candidates = Vec::new();
    for path in paths {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => candidates.push((metadata.modified()?, path)),
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
    }
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.0));
    // The nightly mirror of the hourly copy has no independent snapshot
    // timestamp. Use it only when both original sources are unavailable.
    let mirror = data.join("db-backups/bridge.hourly.db");
    for path in candidates
        .into_iter()
        .map(|(_, path)| path)
        .chain(std::iter::once(mirror))
    {
        if path.try_exists()? {
            match verify_database(&path) {
                Ok(()) => return Ok(Some(path)),
                Err(error) if is_permanent_corruption(&error) => continue,
                Err(error) => return Err(error),
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dated_full_archive_is_eligible_but_retention_database_is_excluded() {
        let home = tempfile::tempdir().unwrap();
        let archive = home.path().join("bridge-archive");
        let keep = home.path().join("csr-companion");
        fs::create_dir(&archive).unwrap();
        let dated = archive.join("bridge-2026-12-05-1754.db");
        rusqlite::Connection::open(&dated)
            .unwrap()
            .execute_batch("CREATE TABLE bridge_items(id INTEGER PRIMARY KEY)")
            .unwrap();
        fs::copy(&dated, archive.join("archive.db")).unwrap();
        assert_eq!(newest(&keep).unwrap(), Some(dated));
    }
}

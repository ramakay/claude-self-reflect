//! The index folder of 10.0 and older, which `status` points out while it lies
//! on disk.

use std::path::Path;

use serde::Serialize;

#[derive(Serialize)]
pub struct LegacyIndexStatus {
    pub path: String,
    pub size_bytes: u64,
    pub note: &'static str,
}

pub(super) fn legacy_index_status(db_path: &Path) -> Option<LegacyIndexStatus> {
    let path = db_path.parent()?.join("index");
    if !path.is_dir() {
        return None;
    }
    Some(LegacyIndexStatus {
        size_bytes: directory_bytes(&path),
        path: path.display().to_string(),
        note: "Legacy cache can be removed once no 10.0-or-older csr-engine runs.",
    })
}

/// What the files under `path` hold. Links are not followed.
pub(super) fn directory_bytes(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                return 0;
            };
            if meta.is_dir() {
                directory_bytes(&entry.path())
            } else if meta.is_file() {
                meta.len()
            } else {
                0
            }
        })
        .fold(0u64, u64::saturating_add)
}

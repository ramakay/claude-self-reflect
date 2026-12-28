use crate::storage::Storage;
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::{collections::HashMap, path::Path};

pub(in crate::import) fn rollout_stem(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    name.strip_suffix(".jsonl")
        .or_else(|| name.strip_suffix(".jsonl.zst"))?
        .strip_prefix("rollout-")
}

pub(super) fn file_mtime(path: &Path) -> Option<String> {
    let modified = path.metadata().ok()?.modified().ok()?;
    let datetime: DateTime<Utc> = modified.into();
    Some(datetime.to_rfc3339())
}

/// Read the stored stamps under this vendor root in one indexed range query.
pub(super) fn under(storage: &Storage, root: &Path) -> Result<HashMap<String, String>> {
    let root = root.to_string_lossy();
    let root = root.trim_end_matches('/');
    storage.with_connection(|db| {
        let mut stmt = db.prepare("SELECT file_path,file_mtime FROM import_state WHERE file_path>=?1 AND file_path<?2 AND file_mtime IS NOT NULL")?;
        let rows = stmt.query_map([format!("{root}/"), format!("{root}0")], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

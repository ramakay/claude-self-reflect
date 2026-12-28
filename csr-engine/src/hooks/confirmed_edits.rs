//! Local code-graph snapshots from completed vendor file tools.

use std::{
    fs,
    io::{ErrorKind, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path},
    time::{Duration, SystemTime},
};

use anyhow::Result;
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use super::{is_unrecordable_path, resolve_project_for_hook_with};
use crate::{
    bridge::claude::relative_to_worktree,
    codemap::identity,
    extraction::{ast_analysis, file_extract::MAX_GRAPH_FILE_BYTES, repo_root::repo_root_for_file},
    storage::codegraph::{self, Snapshot},
};

/// The combined registration. Setup enables it unless local memory is turned off.
/// The Bridge-only registration remains available for people who turn memory off.
pub(crate) const HOOK_EVENT: &str = "post-tool-use-local";

pub(crate) enum After<'a> {
    Exact(&'a str),
    UnifiedDiff(&'a str),
    Replacement {
        target: &'a str,
        replacement: &'a str,
    },
    Present,
    Missing,
}

pub(crate) struct EditCall<'a> {
    pub vendor: &'a str,
    pub session: &'a str,
    pub turn: &'a str,
    pub id: &'a str,
    pub completed_by: Option<SystemTime>,
}

/// A receipt is scoped to its vendor, session and call, with a turn where the
/// host can reuse call IDs across turns. Store only its hash and the graph
/// snapshot. Tool arguments, results and transcript lines stay transient.
pub(crate) fn record<'a>(
    keep: &Path,
    cwd: &str,
    call: EditCall<'_>,
    edits: impl IntoIterator<Item = (&'a str, After<'a>)>,
) -> Result<()> {
    if ![call.session, call.id]
        .into_iter()
        .all(|id| !id.trim().is_empty() && id.len() <= 256)
        || call.turn.len() > 256
        || !Path::new(cwd).is_absolute()
        || !keep.is_absolute()
    {
        return Ok(());
    }
    let Some(data_dir) = keep.parent() else {
        return Ok(());
    };
    let db_path = data_dir.join("csr-engine.db");
    // Setup owns database creation and migration. A hook only opens an
    // existing database for a bounded write.
    if !db_path.is_file() {
        return Ok(());
    }
    let home = identity::home_dir();
    let Ok(real_cwd) = identity::resolve_safe(Path::new(cwd), home.as_deref()) else {
        return Ok(());
    };
    let Some(root) = real_cwd.join("_").to_str().and_then(repo_root_for_file) else {
        return Ok(());
    };
    let root = Path::new(&root);
    let Some(cwd_suffix) = real_cwd.strip_prefix(root).ok() else {
        return Ok(());
    };
    let spelled_root = Path::new(cwd)
        .ancestors()
        .nth(cwd_suffix.components().count())
        .filter(|path| {
            identity::resolve_safe(path, home.as_deref())
                .ok()
                .as_deref()
                == Some(root)
        });

    let mut snapshots = Vec::new();
    for (raw_path, after) in edits {
        let path = Path::new(raw_path);
        if path.components().any(|part| part == Component::ParentDir) {
            continue;
        }
        let path = if path.is_relative() {
            real_cwd.join(path)
        } else if let Some(relative) = spelled_root.and_then(|base| path.strip_prefix(base).ok()) {
            root.join(relative)
        } else {
            path.to_owned()
        };
        // Only call the shared worktree guard after the lexical fence. Its
        // alias fallback may stat the candidate, which is unnecessary here.
        if !path.starts_with(root) {
            continue;
        }
        let (Some(path), Some(root_str)) = (path.to_str(), root.to_str()) else {
            continue;
        };
        let Some(rel) = relative_to_worktree(path, root_str) else {
            continue;
        };
        let normalized = root.join(&rel);
        if Path::new(path) != normalized.as_path()
            || rel.ends_with("/.git")
            || rel == ".git"
            || is_unrecordable_path(&format!("/{rel}"))
        {
            continue;
        }
        let path = normalized;
        let Some(content) = read_after(root, &path, after, call.completed_by) else {
            continue;
        };
        let project = resolve_project_for_hook_with(path.parent(), None, Some(cwd), None);
        if project.is_empty() {
            continue;
        }
        let seq = codegraph::now_ns();
        let file = crate::extraction::repo_path::canonical_repo_path(&path);
        let Some(file) = file.to_str() else {
            continue;
        };
        if is_unrecordable_path(file) {
            continue;
        }
        let key = serde_json::to_vec(&(
            call.vendor,
            call.session,
            call.turn,
            call.id,
            root_str,
            &rel,
        ))?;
        let receipt = format!("confirmed-edit:{}", blake3::hash(&key));
        let supported =
            ast_analysis::lang_from_path_str(path.to_str().unwrap_or_default()).is_some();
        snapshots.push((
            receipt,
            Snapshot {
                seq,
                project,
                file: file.to_owned(),
                read_path: path.to_string_lossy().into_owned(),
                kind: if supported {
                    codegraph::SNAPSHOT_EXTRACT
                } else {
                    codegraph::SNAPSHOT_UNSUPPORTED
                }
                .into(),
                content: supported.then_some(content),
                conv_id: format!("{}:{}", call.vendor, call.session),
                session_id: call.session.to_owned(),
                source_chunk_id: None,
                origin: None,
            },
        ));
    }
    if snapshots.is_empty() {
        return Ok(());
    }

    let Some(_maintenance) = crate::maintenance::try_shared(data_dir)? else {
        return Ok(());
    };
    let mut conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_millis(150))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (receipt, mut snapshot) in snapshots {
        // The queue is transient. Keep the replay key in the same transaction
        // so a duplicate stays a no-op even after the drain has consumed it.
        if tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, '')",
            params![receipt],
        )? == 0
        {
            continue;
        }
        if snapshot.content.is_some() {
            snapshot.source_chunk_id = codegraph::latest_chunk_id(&tx, &snapshot.conv_id)?;
        }
        codegraph::insert_snapshot(&tx, &snapshot)?;
    }
    tx.commit()?;
    Ok(())
}

fn read_after(
    root: &Path,
    path: &Path,
    after: After<'_>,
    completed_by: Option<SystemTime>,
) -> Option<String> {
    let missing = matches!(after, After::Missing);
    // Check every component before opening the leaf. Even an in-tree link
    // can change which git path the receipt describes.
    let mut prefix = root.to_path_buf();
    for part in path.strip_prefix(root).ok()?.components() {
        prefix.push(part);
        match fs::symlink_metadata(&prefix) {
            Ok(meta) if prefix == path && meta.is_file() && !missing => {}
            Ok(meta) if prefix != path && meta.is_dir() && !prefix.join(".git").exists() => {}
            Err(e) if missing && e.kind() == ErrorKind::NotFound => return Some(String::new()),
            _ => return None,
        }
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let before = file.metadata().ok()?;
    let modified = before.modified().ok()?;
    if !before.is_file()
        || before.len() > MAX_GRAPH_FILE_BYTES
        || completed_by.is_some_and(|end| modified > end)
    {
        return None;
    }
    let mut content = String::new();
    (&file)
        .take(MAX_GRAPH_FILE_BYTES + 1)
        .read_to_string(&mut content)
        .ok()?;
    let after_read = file.metadata().ok()?;
    let at_path = fs::symlink_metadata(path).ok()?;
    if content.len() as u64 != before.len()
        || before.len() != after_read.len()
        || modified != after_read.modified().ok()?
        || before.ino() != at_path.ino()
        || before.dev() != at_path.dev()
    {
        return None;
    }
    let matches = match after {
        After::Exact(expected) => content == expected,
        After::UnifiedDiff(diff) => matches_postimage(&content, diff),
        After::Replacement {
            target,
            replacement: "",
        } => !content.contains(target),
        After::Replacement { replacement, .. } => content.contains(replacement),
        After::Present => completed_by.is_some(),
        After::Missing => false,
    };
    matches.then_some(content)
}

/// Compare each hunk's new-side lines at its recorded line numbers.
fn matches_postimage(content: &str, diff: &str) -> bool {
    let content: Vec<_> = content.lines().collect();
    let mut hunk = None;
    let mut found = false;
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("@@ ") {
            if hunk.is_some_and(|(_, remaining)| remaining != 0) {
                return false;
            }
            let Some(range) = header
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.strip_prefix('+'))
            else {
                return false;
            };
            let (start, count) = range.split_once(',').unwrap_or((range, "1"));
            let (Ok(start), Ok(count)) = (start.parse::<usize>(), count.parse::<usize>()) else {
                return false;
            };
            let index = if count == 0 {
                start
            } else if let Some(index) = start.checked_sub(1) {
                index
            } else {
                return false;
            };
            if index > content.len() {
                return false;
            }
            hunk = Some((index, count));
            found = true;
        } else if let Some((index, remaining)) = &mut hunk {
            match line.as_bytes().first() {
                Some(b' ' | b'+') if *remaining > 0 && content.get(*index) == Some(&&line[1..]) => {
                    *index += 1;
                    *remaining -= 1;
                }
                Some(b'-' | b'\\') => {}
                _ => return false,
            }
        }
    }
    found && hunk.is_some_and(|(_, remaining)| remaining == 0)
}

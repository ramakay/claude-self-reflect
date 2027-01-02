//! Canonicalize paths so linked git worktrees map onto the main worktree.
//!
//! Hook-written code-graph nodes must share a stable path key with the main
//! checkout. When Claude Code edits a file inside a linked worktree (`.git` is
//! a file pointing at `gitdir: .../.git/worktrees/<name>`), we rewrite the path
//! onto the main repo root so the same file is not stored twice.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Cache: parent directory of the input path → worktree rewrite info.
///
/// - `None` — plain repo (or no `.git`); no worktree path rewrite needed.
/// - `Some((worktree_root, main_repo_root))` — linked worktree; rewrite relative
///   suffix from worktree root onto main repo root.
type WorktreeRewrite = Option<(PathBuf, PathBuf)>;
type RewriteCache = Mutex<HashMap<PathBuf, WorktreeRewrite>>;

static CACHE: OnceLock<RewriteCache> = OnceLock::new();

fn cache() -> &'static RewriteCache {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Map a filesystem path to its canonical main-repo equivalent.
///
/// Never panics. On any parse/IO failure, returns the original `path` unchanged.
pub fn canonical_repo_path(path: &Path) -> PathBuf {
    let Some(parent) = path.parent() else {
        return path.to_path_buf();
    };
    let parent_key = parent.to_path_buf();

    // Look up cached repo-root info for this directory (no ancestor walk).
    let cached = cache()
        .lock()
        .ok()
        .and_then(|guard| guard.get(&parent_key).cloned());

    match cached {
        Some(None) => {
            // Plain repo / no rewrite — canonicalize if possible.
            return canonicalize_stable(path);
        }
        Some(Some((worktree_root, main_repo_root))) => {
            return rewrite_worktree_path(path, &worktree_root, &main_repo_root);
        }
        None => {}
    }

    // Cache miss: walk ancestors looking for `.git`.
    let (out, entry) = lookup_uncached(path);
    if let Some(entry) = entry {
        if let Ok(mut guard) = cache().lock() {
            guard.insert(parent_key, entry);
        }
    }
    out
}

/// What `canonical_repo_path` returns for `path` in a process that has not
/// seen its directory before, which is the hook's case: every hook run is a
/// fresh process. The cache never touches it, so a long replay (the co-edit
/// backfill) spells a path the way the hook stored it, whatever it replayed
/// before. A path with no `.git` above it comes back as given on a
/// directory's first call and symlink-resolved on later ones, which would
/// give the same file two ids and break the match against the hook's rows.
pub fn canonical_repo_path_cold(path: &Path) -> PathBuf {
    lookup_uncached(path).0
}

/// `canonical_repo_path` as it answers once the directory has been seen,
/// whichever call this is. For a path in a tree with no `.git` the plain
/// function spells a directory's first lookup as given and every later one
/// symlink- and `..`-resolved, so two lookups of one file in one process can
/// differ. A caller that compares or memoizes spellings (the resolver) uses this
/// so the answer does not depend on which lookup came first.
pub fn canonical_repo_path_warm(path: &Path) -> PathBuf {
    // The first call fills the directory's cache entry; the second reads it.
    let _ = canonical_repo_path(path);
    canonical_repo_path(path)
}

/// Walk the ancestors of `path` looking for `.git`. Returns the canonical
/// path and the cache entry to keep for its parent directory, if any.
fn lookup_uncached(path: &Path) -> (PathBuf, Option<WorktreeRewrite>) {
    let Some(parent) = path.parent() else {
        return (path.to_path_buf(), None);
    };
    let mut dir = parent.to_path_buf();
    loop {
        let git_entry = dir.join(".git");
        if git_entry.exists() {
            if git_entry.is_dir() {
                // Normal (main) worktree.
                return (canonicalize_stable(path), Some(None));
            }
            if git_entry.is_file() {
                // Linked worktree: parse gitdir and recover main repo root.
                if let Some(main_repo_root) = parse_worktree_main_root(&git_entry) {
                    let worktree_root = dir.clone();
                    let out = rewrite_worktree_path(path, &worktree_root, &main_repo_root);
                    return (out, Some(Some((worktree_root, main_repo_root))));
                }
                // Malformed gitdir — leave path alone, do not poison the cache.
                return (path.to_path_buf(), None);
            }
        }

        match dir.parent() {
            Some(p) if p != dir.as_path() => dir = p.to_path_buf(),
            _ => break,
        }
    }

    // No `.git` found — cache as plain so we don't re-walk, return input as-is.
    (path.to_path_buf(), Some(None))
}

/// Canonicalize with a stable fallback for missing files (CodeRabbit PR
/// #279): `fs::canonicalize` fails once the file is deleted or moved, and a
/// raw-path fallback would make the SAME logical file yield two different
/// key strings over time (symlink-resolved while it exists, raw after) —
/// `code_nodes.file` / `code_evolution.file_path` are keyed on this string,
/// so the attribution join would silently miss. Resolving the (still
/// existing) parent directory and re-appending the file name keeps the
/// resolved spelling even after deletion.
fn canonicalize_stable(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return resolved;
    }
    // Walk up to the deepest still-existing ancestor (a deleted file may sit
    // under a deleted directory), canonicalize that, then re-append the
    // removed components in order.
    let mut removed: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path;
    while let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) {
        removed.push(name.to_os_string());
        if let Ok(resolved_parent) = std::fs::canonicalize(parent) {
            let mut out = resolved_parent;
            for component in removed.iter().rev() {
                out.push(component);
            }
            return out;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Rewrite `path` from a linked worktree onto the main repo root.
fn rewrite_worktree_path(path: &Path, worktree_root: &Path, main_repo_root: &Path) -> PathBuf {
    let Ok(rel) = path.strip_prefix(worktree_root) else {
        return path.to_path_buf();
    };
    let candidate = main_repo_root.join(rel);
    if candidate.exists() {
        std::fs::canonicalize(&candidate).unwrap_or(candidate)
    } else {
        path.to_path_buf()
    }
}

/// Read a worktree `.git` file and recover the main repository root.
///
/// Expected content: `gitdir: /abs/path/to/main/.git/worktrees/<name>\n`
fn parse_worktree_main_root(git_file: &Path) -> Option<PathBuf> {
    let contents = std::fs::read_to_string(git_file).ok()?;
    let line = contents.lines().next()?.trim();
    let gitdir = line.strip_prefix("gitdir:")?.trim();
    if gitdir.is_empty() {
        return None;
    }
    // Strip trailing `/.git/worktrees/<name>` to recover the main repo root.
    let marker = "/.git/worktrees/";
    let idx = gitdir.find(marker)?;
    let main_root = &gitdir[..idx];
    if main_root.is_empty() {
        return None;
    }
    Some(PathBuf::from(main_root))
}

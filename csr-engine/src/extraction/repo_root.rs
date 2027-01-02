//! Git-repo-root ("repo identity") resolution for code-graph rows.
//!
//! H8 finding (WP2 Stage 1, receipt R4 in
//! `.plans/2026-07-31-codegraph-shipping-plan.md`): `code_nodes.project`
//! (and `code_evolution.project_name`) is the session's cwd tag, not a
//! repository identity — the SAME git repository checked out/opened from two
//! different working directories (e.g. `claude-self-reflect` and its
//! `csr-engine` subdirectory, each its own session cwd) gets two different
//! `project` labels for one repo. This module adds a second, git-derived
//! identity (`repo_root`) that is stable across cwd/session boundaries: the
//! absolute path git itself reports as the repository's toplevel directory.
//!
//! Fail-soft everywhere, by design: no `git` binary, not inside a repo, the
//! directory no longer exists, any I/O error — all yield `None`, never a
//! guess and never an `Err` the caller has to handle. `project` is never
//! touched by anything in this module.

use crate::process::CommandDeadline;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

/// Cache: directory → resolved repo root (or `None` if not inside a repo /
/// git unavailable / no ancestor `.git` found). Keyed on the directory the
/// lookup ran against, so a bulk backfill touching many files in the same
/// directory only pays the `git` subprocess cost once per directory.
type RootCache = Mutex<HashMap<PathBuf, Option<String>>>;

static CACHE: OnceLock<RootCache> = OnceLock::new();

fn cache() -> &'static RootCache {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Resolve the git repo root for `file`'s containing directory.
///
/// Primary signal: `git -C <dir> rev-parse --show-toplevel`, cached
/// per-directory in-process. Fallback (covers backfill rows whose file is no
/// longer on disk, so `dir` itself may not exist): walk up `dir`'s ancestors
/// looking for the nearest one containing a `.git` entry (directory or
/// linked-worktree file) that still exists on disk.
///
/// `None` when neither signal resolves anything — never a guess.
pub fn repo_root_for_file(file: &str) -> Option<String> {
    if file.is_empty() {
        return None;
    }
    let path = Path::new(file);
    let dir = path.parent()?.to_path_buf();
    if dir.as_os_str().is_empty() {
        return None;
    }
    repo_root_for_dir(&dir)
}

fn repo_root_for_dir(dir: &Path) -> Option<String> {
    if let Some(hit) = cache().lock().ok().and_then(|g| g.get(dir).cloned()) {
        return hit;
    }

    let root = git_toplevel(dir).or_else(|| walk_up_for_git_dir(dir));

    if let Ok(mut guard) = cache().lock() {
        guard.insert(dir.to_path_buf(), root.clone());
    }
    root
}

/// Spawn `git -C <dir> rev-parse --show-toplevel`. `None` on any failure —
/// `git` missing, `dir` outside a work tree, `dir` doesn't exist, non-UTF8
/// output, etc. Never panics.
///
/// Ambient `GIT_*` environment is stripped: when this process itself runs
/// inside a git hook (git exports `GIT_DIR`/`GIT_INDEX_FILE`/... to hooks),
/// an inherited `GIT_DIR` would override `-C` and report the HOOK's
/// repository toplevel for any `dir` — this resolver answers for the
/// explicit path it was given, never for ambient state.
fn git_toplevel(dir: &Path) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    let output = cmd
        .arg("-C")
        .arg(dir)
        .arg("rev-parse")
        .arg("--show-toplevel")
        .output_with_deadline(crate::process::GIT_TIMEOUT)
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Where a directory sits in git right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitPlace {
    /// Canonical top level of the working tree the directory is in: the main
    /// checkout, or the linked worktree when it is inside one.
    pub toplevel: PathBuf,
    /// Canonical git COMMON directory: one value for a main checkout, every
    /// subdirectory under it and every linked worktree, and a different value
    /// for a nested repository or submodule sitting inside that checkout.
    pub common_dir: String,
}

/// Both answers from one `git` call. The top level says which working tree a
/// directory is in, the common directory says which repository; neither can be
/// derived from the other (a linked worktree lives anywhere, a submodule's
/// common directory is under its superproject's `.git`).
///
/// For comparing two directories in the same instant, never for storing: a
/// path says nothing about which repository lived there last month. No
/// fallback of any kind. `git` missing, too old for `--path-format` (before
/// 2.31), a `safe.directory` refusal, a bare repository, a directory that is
/// gone, or `git` still running at `deadline` (it is killed): all `None`, and
/// every caller treats `None` as "not the same repository".
pub fn git_place(dir: &Path, deadline: std::time::Instant) -> Option<GitPlace> {
    if !dir.is_dir() || std::time::Instant::now() >= deadline {
        return None;
    }
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    let output = cmd
        .arg("-C")
        .arg(dir)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ])
        .output_with_deadline(
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(crate::process::GIT_TIMEOUT),
        )
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    // Exactly two lines, in the order asked. A path holding a newline gives
    // more and is refused.
    let mut lines = text.lines();
    let (toplevel, common_dir) = (lines.next()?, lines.next()?);
    if lines.next().is_some() || toplevel.is_empty() || common_dir.is_empty() {
        return None;
    }
    Some(GitPlace {
        toplevel: std::fs::canonicalize(toplevel).ok()?,
        common_dir: std::fs::canonicalize(common_dir)
            .ok()?
            .to_string_lossy()
            .into_owned(),
    })
}

/// How long a found place is trusted without asking git again.
const PLACE_TTL_FOUND: std::time::Duration = std::time::Duration::from_secs(600);
/// How long a "no place" is trusted. Short: a `git init` should show soon.
const PLACE_TTL_NONE: std::time::Duration = std::time::Duration::from_secs(30);
/// Entries held before the cache makes room.
const PLACE_CACHE_CAP: usize = 4096;

/// Process-wide memory of [`git_place`] answers, so the per-prompt repo check
/// does not spawn `git` again for a directory it just judged.
#[derive(Default)]
struct PlaceCache {
    entries: HashMap<PathBuf, (std::time::Instant, Option<GitPlace>)>,
}

impl PlaceCache {
    fn get(&self, dir: &Path, now: std::time::Instant) -> Option<Option<GitPlace>> {
        let (stored_at, place) = self.entries.get(dir)?;
        let ttl = if place.is_some() {
            PLACE_TTL_FOUND
        } else {
            PLACE_TTL_NONE
        };
        (now.saturating_duration_since(*stored_at) < ttl).then(|| place.clone())
    }

    fn put(&mut self, dir: &Path, now: std::time::Instant, place: Option<GitPlace>) {
        if self.entries.len() >= PLACE_CACHE_CAP && !self.entries.contains_key(dir) {
            self.entries.retain(|_, (stored_at, place)| {
                let ttl = if place.is_some() {
                    PLACE_TTL_FOUND
                } else {
                    PLACE_TTL_NONE
                };
                now.saturating_duration_since(*stored_at) < ttl
            });
            if self.entries.len() >= PLACE_CACHE_CAP {
                self.entries.clear();
            }
        }
        self.entries.insert(dir.to_path_buf(), (now, place));
    }
}

static PLACE_CACHE: OnceLock<Mutex<PlaceCache>> = OnceLock::new();

fn place_cache() -> std::sync::MutexGuard<'static, PlaceCache> {
    PLACE_CACHE
        .get_or_init(|| Mutex::new(PlaceCache::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What [`git_place_cached`] already knows about `dir`, without running git:
/// `Some(answer)` on a live entry (the answer itself may be `None`), `None`
/// when the directory has to be asked about.
pub fn git_place_peek(dir: &Path) -> Option<Option<GitPlace>> {
    place_cache().get(dir, std::time::Instant::now())
}

/// [`git_place`] with a process-wide cache: 10 minutes for a found place, 30
/// seconds for none, 4,096 directories. A hit spawns nothing. An answer that
/// `deadline` may have cut short (git killed, or no time left) is not stored.
pub fn git_place_cached(dir: &Path, deadline: std::time::Instant) -> Option<GitPlace> {
    if let Some(known) = git_place_peek(dir) {
        return known;
    }
    let place = git_place(dir, deadline);
    let now = std::time::Instant::now();
    if now < deadline {
        // A pane uses the physical toplevel returned by git. Remember it when
        // the lookup used another spelling of the same directory (e.g. /var
        // and /private/var), so its first frame needn't launch git again.
        let same_root = place.as_ref().filter(|p| {
            dir != p.toplevel && dir.canonicalize().is_ok_and(|path| path == p.toplevel)
        });
        let mut cache = place_cache();
        if let Some(root) = same_root {
            cache.put(&root.toplevel, now, place.clone());
        }
        cache.put(dir, now, place.clone());
    }
    place
}

/// Backfill fallback: walk up from `dir` looking for the nearest ancestor
/// (including `dir` itself) that contains a `.git` entry — matches
/// `extraction::repo_path::canonical_repo_path`'s ancestor walk, but returns
/// the containing directory (the repo root) rather than rewriting `path`.
/// Deliberately does NOT resolve linked-worktree `.git` files to their main
/// repo root (unlike `repo_path`'s rewrite) — the task this fallback serves
/// is "find *a* git identity for a row whose file may be long gone", not
/// worktree canonicalization; a worktree's own toplevel is still a stable,
/// truthful repo_root for that row.
fn walk_up_for_git_dir(dir: &Path) -> Option<String> {
    let mut cur = Some(dir.to_path_buf());
    while let Some(d) = cur {
        if d.join(".git").exists() {
            // Canonicalize (CodeRabbit PR #279): `git_toplevel` returns the
            // symlink-resolved spelling and `node.file` is stored resolved
            // (`repo_path::canonical_repo_path`); an unresolved root here
            // would fail `strip_prefix` in `relpath_in_repo` and count the
            // symbol as `git_no_repo` instead of attributing it.
            let resolved = std::fs::canonicalize(&d).unwrap_or(d);
            return Some(resolved.to_string_lossy().to_string());
        }
        cur = d.parent().map(|p| p.to_path_buf());
    }
    None
}

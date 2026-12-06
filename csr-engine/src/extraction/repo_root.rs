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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn resolves_toplevel_for_a_file_inside_a_real_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        // Strip ambient GIT_* env (present when the test suite runs under a
        // git hook, e.g. pre-commit): an inherited GIT_DIR would make this
        // `git init` target the REAL repository's gitdir, not the temp repo.
        let mut init = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                init.env_remove(&k);
            }
        }
        let status = init.arg("init").arg("-q").arg(&repo).status();
        if status.map(|s| !s.success()).unwrap_or(true) {
            return; // git unavailable in this environment — fail-soft test skip
        }
        let file = repo.join("src").join("a.rs");
        fs::write(&file, "fn a() {}\n").unwrap();

        let got = repo_root_for_file(&file.to_string_lossy());
        let expected = fs::canonicalize(&repo).unwrap_or(repo);
        let got_canon = got
            .as_ref()
            .map(|g| fs::canonicalize(g).unwrap_or_else(|_| PathBuf::from(g)));
        assert_eq!(got_canon, Some(expected));
    }

    /// `git <args>` with ambient `GIT_*` stripped (see the test above).
    /// `false` when git is unavailable, so callers skip instead of failing.
    fn git(args: &[&str], dir: &Path) -> bool {
        let mut cmd = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&k);
            }
        }
        cmd.arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn soon() -> std::time::Instant {
        std::time::Instant::now() + std::time::Duration::from_secs(10)
    }

    #[test]
    fn a_deadline_already_past_answers_none_instead_of_waiting() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        if !git(&["init", "-q"], &repo) {
            return; // git unavailable in this environment
        }
        assert!(git_place(&repo, soon()).is_some());
        assert_eq!(git_place(&repo, std::time::Instant::now()), None);
    }

    #[test]
    fn a_cached_place_answers_without_running_git() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        if !git(&["init", "-q"], &repo) {
            return; // git unavailable in this environment
        }
        assert_eq!(git_place_peek(&repo), None);
        let first = git_place_cached(&repo, soon());
        assert!(first.is_some());
        assert_eq!(git_place_peek(&repo), Some(first.clone()));
        // Break the repository: a real git call would now answer None.
        fs::remove_dir_all(repo.join(".git")).unwrap();
        assert_eq!(git_place(&repo, soon()), None);
        assert_eq!(
            git_place_cached(&repo, soon()),
            first,
            "a hit spawns no git"
        );
    }

    #[test]
    #[cfg(unix)]
    fn resolving_a_toplevel_alias_warms_the_physical_pane_path() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        assert!(git(&["init", "-q"], &repo));
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&repo, &alias).unwrap();
        let place = git_place_cached(&alias, soon()).unwrap();
        assert_eq!(
            git_place_cached(&place.toplevel, std::time::Instant::now()),
            Some(place)
        );
    }

    #[test]
    fn a_cut_short_answer_is_not_stored() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        assert_eq!(git_place_cached(&repo, std::time::Instant::now()), None);
        assert_eq!(git_place_peek(&repo), None);
    }

    #[test]
    fn place_cache_expires_found_and_none_on_their_own_clocks_and_stays_bounded() {
        let t0 = std::time::Instant::now();
        let at = |secs: u64| t0 + std::time::Duration::from_secs(secs);
        let place = GitPlace {
            toplevel: PathBuf::from("/r"),
            common_dir: "/r/.git".to_string(),
        };
        let mut cache = PlaceCache::default();
        cache.put(Path::new("/found"), t0, Some(place.clone()));
        cache.put(Path::new("/none"), t0, None);
        assert_eq!(cache.get(Path::new("/found"), at(599)), Some(Some(place)));
        assert_eq!(cache.get(Path::new("/found"), at(601)), None);
        assert_eq!(cache.get(Path::new("/none"), at(29)), Some(None));
        assert_eq!(cache.get(Path::new("/none"), at(31)), None);

        let mut full = PlaceCache::default();
        for i in 0..PLACE_CACHE_CAP + 10 {
            full.put(Path::new(&format!("/d{i}")), t0, None);
        }
        assert!(full.entries.len() <= PLACE_CACHE_CAP);
        assert!(full
            .get(Path::new(&format!("/d{}", PLACE_CACHE_CAP + 9)), t0)
            .is_some());
    }

    #[test]
    fn common_dir_is_shared_by_subdirectories_and_worktrees_but_not_nested_repos() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("sub/deeper")).unwrap();
        if !git(&["init", "-q"], &repo) {
            return; // git unavailable in this environment
        }
        let main = GitPlace {
            toplevel: fs::canonicalize(&repo).unwrap(),
            common_dir: fs::canonicalize(repo.join(".git"))
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        };
        assert_eq!(git_place(&repo, soon()), Some(main.clone()));
        assert_eq!(
            git_place(&repo.join("sub/deeper"), soon()),
            Some(main.clone())
        );

        // A linked worktree is its own top level in the main repository.
        fs::write(repo.join("a.txt"), "a\n").unwrap();
        if git(&["add", "a.txt"], &repo)
            && git(&["commit", "-q", "-m", "a"], &repo)
            && git(&["worktree", "add", "-q", "../wt", "-b", "wt"], &repo)
        {
            let wt = tmp.path().join("wt");
            fs::create_dir_all(wt.join("sub")).unwrap();
            assert_eq!(
                git_place(&wt.join("sub"), soon()),
                Some(GitPlace {
                    toplevel: fs::canonicalize(&wt).unwrap(),
                    common_dir: main.common_dir.clone(),
                })
            );
        }

        // A repository nested inside the checkout is its own repository.
        let nested = repo.join("vendor/other");
        fs::create_dir_all(&nested).unwrap();
        assert!(git(&["init", "-q"], &nested));
        let nested_place = git_place(&nested, soon()).unwrap();
        assert_ne!(nested_place.common_dir, main.common_dir);
        assert_eq!(nested_place.toplevel, fs::canonicalize(&nested).unwrap());

        // No working tree, no answer: outside any repository, a directory that
        // is gone, and inside a bare repository.
        assert_eq!(git_place(tmp.path(), soon()), None);
        assert_eq!(git_place(&tmp.path().join("missing"), soon()), None);
        let bare = tmp.path().join("bare.git");
        if git(
            &["init", "-q", "--bare", bare.to_str().unwrap()],
            tmp.path(),
        ) {
            assert_eq!(git_place(&bare, soon()), None);
        }
    }

    #[test]
    fn non_git_directory_yields_none() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.rs");
        fs::write(&file, "fn a() {}\n").unwrap();
        assert_eq!(repo_root_for_file(&file.to_string_lossy()), None);
    }

    #[test]
    fn empty_path_yields_none() {
        assert_eq!(repo_root_for_file(""), None);
    }

    #[test]
    fn deleted_file_falls_back_to_git_dir_walk() {
        // The file itself need not exist on disk — only some ancestor
        // directory needs to still be present with a `.git` entry.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        let gone = repo.join("src").join("does_not_exist.rs");

        let got = repo_root_for_file(&gone.to_string_lossy());
        let expected = fs::canonicalize(&repo).unwrap_or(repo);
        let got_canon = got
            .as_ref()
            .map(|g| fs::canonicalize(g).unwrap_or_else(|_| PathBuf::from(g)));
        assert_eq!(got_canon, Some(expected));
    }
}

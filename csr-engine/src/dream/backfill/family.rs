//! Project-family resolution for the dream backfill (design ruling
//! 2026-08-26: generators run over the CROSS-PROJECT corpus — the project
//! key is attribution metadata, not a partition boundary).
//!
//! # Why this exists (measured defect, run-3 corpus)
//!
//! One logical repo fragments across several `project` keys depending on
//! where a session's cwd happened to sit: the maintainer's corpus carries
//! `claude-self-reflect` (episodes + 16k ledger rows) alongside
//! `claude-self-reflect-csr-engine` (8.1k ledger rows, 244 funerals, ZERO
//! episodes — sessions started inside the `csr-engine/` subdir), plus
//! worktree-cwd keys (`csr-theme-wt`, `anukriti-command-center-worktrees`)
//! and even case variants (`Anukriti-Campaigns` vs an `anukriti` ledger key
//! holding files under `Anukriti-Campaigns/`). Stage 2's generators joined
//! episodes to witness verdicts on the EXACT key, so every funeral recorded
//! under a sibling key was invisible.
//!
//! # A-c (2026-08-27): repo identity replaces the hyphen-prefix heuristic
//!
//! The first version of this module grouped keys by NAME: two keys merged
//! when, case-insensitively, they were equal or one was a hyphen-boundary
//! prefix of the other (`anukriti` + `anukriti-command-center`). That
//! heuristic is now known to be a **false-positive generator**: on the live
//! corpus `anukriti` and `anukriti-website` are two genuinely unrelated git
//! repositories (different toplevels, different origin remotes) that
//! happen to share a hyphen-delimited name root — the old rule silently
//! merged them, attributing one repo's funerals and relapses to the other.
//!
//! The grouping key is now **git repo identity**, resolved from files the
//! project key actually recorded (never from the key's own text):
//!
//! - primary edge: the same `git rev-parse --show-toplevel` ([`RepoIdentity::toplevel`]);
//! - secondary edge: the same normalized `origin` remote URL
//!   ([`RepoIdentity::origin`]) — this is what keeps a linked git worktree
//!   (whose own toplevel differs from the main checkout's) in the same
//!   family as its main checkout, since both share one `origin`;
//! - fallback: when a key resolves to NEITHER (the corpus was imported from
//!   a machine/checkout no longer present), it only merges with another
//!   equally-unresolved key by exact, case-insensitive name equality —
//!   never by name PREFIX. There is no hyphen-prefix edge anywhere in this
//!   module any more.
//!
//! This correctly reunites `claude-self-reflect` with
//! `claude-self-reflect-csr-engine` (a session's cwd sitting one directory
//! deeper inside the SAME repo resolves to the SAME `git
//! rev-parse --show-toplevel`), while correctly keeping `anukriti` and
//! `anukriti-website` apart (two different toplevels, two different
//! origins, sharing nothing but a name root).
//!
//! See [`group_keys`] for the exact union-find rule and
//! [`resolve_repo_identity`] for how one key's identity is resolved.
//!
//! # File canonicalization
//!
//! A small tail of ledger rows (11 distinct files on the live corpus)
//! record worktree checkouts (`<repo>/.claude/worktrees/<wt>/rest`).
//! [`canon_file`] collapses that segment so the same symbol stamped from a
//! worktree and from the main checkout joins as one identity.

use crate::process::CommandDeadline;
use std::collections::{BTreeMap, HashMap};
use std::process::Command;

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::extraction::repo_root::repo_root_for_file;

/// One project family: a display/attribution `name` plus every raw
/// `project` key that resolves into it. `members` is sorted and never
/// empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    pub name: String,
    pub members: Vec<String>,
}

impl Family {
    /// A single-key family — the exact pre-family behavior (name = the key
    /// verbatim, member set = just it). Test fixtures and the
    /// `gate_project` compatibility wrapper use this.
    pub fn single(project: &str) -> Family {
        Family {
            name: project.to_string(),
            members: vec![project.to_string()],
        }
    }
}

/// Collapse a `/.claude/worktrees/<name>/` path segment so worktree and
/// main-checkout paths of the same file share one canonical identity.
/// Paths without the segment come back unchanged (the overwhelmingly common
/// case). Only the FIRST occurrence is collapsed — nested worktrees don't
/// exist in this layout.
pub fn canon_file(file: &str) -> String {
    const MARKER: &str = "/.claude/worktrees/";
    let Some(start) = file.find(MARKER) else {
        return file.to_string();
    };
    let after_marker = start + MARKER.len();
    match file[after_marker..].find('/') {
        Some(slash) => format!("{}{}", &file[..start], &file[after_marker + slash..]),
        // `<repo>/.claude/worktrees/<wt>` with no trailing path — nothing
        // meaningful to collapse onto; leave as-is.
        None => file.to_string(),
    }
}

/// One project key's resolved git-repo identity (A-c). Fields are resolved
/// from REAL files the key recorded — never from the key's own name/text,
/// which is exactly the property the hyphen-prefix heuristic lacked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RepoIdentity {
    /// Canonicalized `git rev-parse --show-toplevel` selected by modal
    /// frequency across the recorded files that resolve to repos on this
    /// machine. `None` when nothing recorded for this key resolves anywhere
    /// (checkout no longer present) — the [`group_keys`] equality-only
    /// fallback then applies.
    pub(super) toplevel: Option<String>,
    /// Secondary edge: that toplevel's normalized `origin` remote URL, so a
    /// linked worktree (own toplevel, same origin) still merges with its
    /// main checkout.
    pub(super) origin: Option<String>,
    /// Third edge (F4 fix, Codex review pass 1, finding #5): that
    /// toplevel's canonicalized `git rev-parse --git-common-dir` — every
    /// linked worktree of one repository shares exactly one common git
    /// dir with its main checkout, even when the repo carries no `origin`
    /// remote at all (a purely local repo, or one whose remote was never
    /// configured). `origin` alone under-merges that case; `common_dir`
    /// closes it without depending on a remote existing.
    pub(super) common_dir: Option<String>,
}

/// `git -C <repo_root> <args>` with ambient `GIT_*` env stripped — same
/// small-git-helper convention this codebase's other dream-backfill
/// modules already use (`pairs::git_at`, `verify::git_at`), duplicated
/// locally rather than shared, per that established convention.
fn git_at(repo_root: &str) -> Command {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    cmd.arg("-C").arg(repo_root);
    cmd
}

/// `git config --get remote.origin.url`, normalized so `git@host:a/b.git`,
/// `ssh://git@host/a/b.git`, and `https://host/a/b` all compare equal.
/// `None` on any failure (no remote, no git, not a repo) — never a guess.
fn git_origin_url(repo_root: &str) -> Option<String> {
    let output = git_at(repo_root)
        .arg("config")
        .arg("--get")
        .arg("remote.origin.url")
        .output_with_deadline(crate::process::GIT_TIMEOUT)
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8(output.stdout).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(normalize_origin(trimmed))
    }
}

/// `git rev-parse --git-common-dir`, resolved to an absolute, canonicalized
/// path: for a linked worktree this is the MAIN checkout's `.git` directory
/// (shared across every worktree of that repository), while for the main
/// checkout itself (or a non-worktree repo) it is just its own `.git`.
/// `None` on any failure — no git, not a repo, `repo_root` gone from disk.
fn git_common_dir(repo_root: &str) -> Option<String> {
    let output = git_at(repo_root)
        .arg("rev-parse")
        .arg("--git-common-dir")
        .output_with_deadline(crate::process::GIT_TIMEOUT)
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8(output.stdout).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::Path::new(trimmed);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(repo_root).join(path)
    };
    Some(
        std::fs::canonicalize(&abs)
            .unwrap_or(abs)
            .to_string_lossy()
            .to_string(),
    )
}

fn normalize_origin(url: &str) -> String {
    let mut u = url.trim().to_ascii_lowercase();
    if let Some(stripped) = u.strip_suffix(".git") {
        u = stripped.to_string();
    }
    let u = u.trim_end_matches('/');
    if let Some(rest) = u.strip_prefix("git@") {
        return rest.replacen(':', "/", 1);
    }
    for scheme in ["ssh://git@", "https://", "http://", "git://"] {
        if let Some(rest) = u.strip_prefix(scheme) {
            return rest.to_string();
        }
    }
    u.to_string()
}

/// Resolve one project key's repo identity from its OWN recorded files
/// (never its name): tally every candidate that resolves to a real git
/// toplevel, select the most frequent canonicalized toplevel (breaking ties
/// by lexicographically smallest path), and derive all secondary edges from
/// that same repo. [`RepoIdentity::default`] (all `None`) when nothing
/// resolves.
///
/// F4 fix (Codex review pass 1, finding #5): a RELATIVE candidate path is
/// skipped outright, never handed to [`repo_root_for_file`]. That resolver
/// runs `git -C <dir> rev-parse --show-toplevel`, and for a relative `dir`
/// git resolves it against THIS PROCESS'S OWN current working directory —
/// not against whatever machine/session originally recorded the path. A
/// project whose anchors happen to record a relative path like `src/...`
/// can then spuriously resolve to whatever repo the backfill binary itself
/// happens to be running from (measured on this very checkout: `src/...`
/// resolves to `claude-self-reflect`'s own toplevel even for an unrelated,
/// episode-only project, purely because THIS process's cwd sits inside
/// that repo) — an unrelated project silently over-merges into whichever
/// repo the engine happens to be invoked from. Absolute paths are the only
/// candidates trustworthy enough to resolve identity from; a relative-only
/// project key falls through to [`group_keys`]'s name-equality fallback
/// instead, same as an unresolvable one.
pub(super) fn resolve_repo_identity(candidate_files: &[String]) -> RepoIdentity {
    let mut repo_counts: BTreeMap<String, usize> = BTreeMap::new();
    for file in candidate_files {
        if file.is_empty() || !std::path::Path::new(file).is_absolute() {
            continue;
        }
        if let Some(toplevel) = repo_root_for_file(file) {
            let toplevel = std::fs::canonicalize(&toplevel)
                .unwrap_or_else(|_| std::path::PathBuf::from(&toplevel))
                .to_string_lossy()
                .to_string();
            *repo_counts.entry(toplevel).or_default() += 1;
        }
    }
    let Some((toplevel, _)) =
        repo_counts
            .into_iter()
            .max_by(|(path_a, count_a), (path_b, count_b)| {
                count_a.cmp(count_b).then_with(|| path_b.cmp(path_a))
            })
    else {
        return RepoIdentity::default();
    };
    let origin = git_origin_url(&toplevel);
    let common_dir = git_common_dir(&toplevel);
    RepoIdentity {
        toplevel: Some(toplevel),
        origin,
        common_dir,
    }
}

/// Up to `limit` file paths recorded for `project`: `witness_ledger` first
/// (cheap, indexed, real absolute paths per its own doc convention),
/// THEN — F4 fix (Codex review pass 1, finding #5) — ALWAYS ALSO
/// `episode_index.anchors_json` candidates appended after them, up to
/// `limit` more.
///
/// The previous version only ever looked at anchors when the ledger
/// returned literally zero rows for this key. That under-samples in
/// exactly the case that matters most: a project whose `limit`-many sampled
/// ledger paths all happen to point at a checkout no longer present on this
/// machine (stale paths, `limit` too small to reach a resolvable one) never
/// even tried the anchor-derived candidates that might have resolved fine —
/// [`resolve_repo_identity`] never got the chance. Appending unconditionally
/// costs one extra (already-indexed) query per key and adds coverage for the
/// case that was silently dropped before. Both sources contribute to the
/// modal repo tally in [`resolve_repo_identity`].
///
/// `pub(super)` (A-e, pass 2): [`super::intent_channel`] reuses this to
/// resolve a family's own repo-identity toplevel when attributing a raw
/// filesystem path (history.jsonl's `project` field) to a family — the
/// same repo-identity resolution [`resolve_repo_identity`] already does for
/// family grouping, just invoked a second time against one family's own
/// member keys instead of during `compute_families`'s all-keys pass.
pub(super) fn candidate_files_for_project(
    conn: &Connection,
    project: &str,
    limit: usize,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT file FROM witness_ledger
             WHERE project = ?1 AND file IS NOT NULL AND file != ''
             LIMIT ?2",
        )?;
        for f in stmt.query_map(params![project, limit as i64], |r| r.get::<_, String>(0))? {
            out.push(f?);
        }
    }
    {
        let mut stmt =
            conn.prepare("SELECT anchors_json FROM episode_index WHERE project = ?1 LIMIT ?2")?;
        let mut appended = 0usize;
        for aj in stmt.query_map(params![project, limit as i64], |r| r.get::<_, String>(0))? {
            let aj = aj?;
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&aj) else {
                continue;
            };
            let Some(arr) = value.as_array() else {
                continue;
            };
            for item in arr {
                if let Some(f) = item.get("file").and_then(|v| v.as_str()) {
                    if !f.is_empty() {
                        out.push(f.to_string());
                        appended += 1;
                    }
                }
            }
            if appended >= limit {
                break;
            }
        }
    }
    Ok(out)
}

/// F4 fix (Codex review pass 1, finding #5): the previous default of 8
/// sampled ledger paths meant a project whose first 8 (unordered) rows all
/// pointed at a stale/moved checkout never even tried a later, still-
/// resolvable path. Widened to a still-cheap, indexed-query sample size.
pub(super) const CANDIDATE_FILE_SAMPLE_LIMIT: usize = 64;

/// Group every distinct `project` key present in `episode_index` OR
/// `witness_ledger` into families by GIT REPO IDENTITY (A-c) — see the
/// module doc and [`group_keys`] for the exact rule. Sorted by family name
/// for deterministic iteration order — the CLI's per-family stage lines and
/// the dry-run report depend on that stability.
pub fn compute_families(conn: &Connection) -> Result<Vec<Family>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT project FROM episode_index
         UNION
         SELECT DISTINCT project FROM witness_ledger
         ORDER BY project",
    )?;
    let keys: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys {
        let files = candidate_files_for_project(conn, &key, CANDIDATE_FILE_SAMPLE_LIMIT)?;
        let identity = resolve_repo_identity(&files);
        entries.push((key, identity));
    }
    Ok(group_keys(entries))
}

/// Pure grouping core of [`compute_families`], separated for direct unit
/// testing without a database or real git repos.
///
/// Two entries union when ANY of: (1) their [`RepoIdentity::toplevel`]s are
/// equal, (2) their [`RepoIdentity::origin`]s are equal, or (3) their
/// [`RepoIdentity::common_dir`]s are equal (F4 fix: every linked worktree
/// of one repository shares this even with no `origin` remote configured
/// at all). An entry whose identity resolves NONE of those three ways only
/// ever merges with another equally unresolved entry by exact,
/// case-insensitive name equality — never by name prefix, which is exactly
/// the heuristic A-c removes.
///
/// Documented, intended consequence: a monorepo subdirectory that resolves
/// to the SAME toplevel as its parent (a session run from `repo/app-a` and
/// another from `repo/app-b`, both inside one git checkout) merges into one
/// family even when the two subdirectories are logically independent
/// applications. Repo identity is git's own notion of "one repository",
/// not "one deployable unit" — splitting those apart would need an
/// explicit subdirectory boundary this module has no evidence for, so the
/// coarser, git-truthful merge is the deliberate choice here.
pub(super) fn group_keys(entries: Vec<(String, RepoIdentity)>) -> Vec<Family> {
    let n = entries.len();
    let mut parent: Vec<usize> = (0..n).collect();

    fn find(parent: &mut [usize], i: usize) -> usize {
        if parent[i] != i {
            let root = find(parent, parent[i]);
            parent[i] = root;
        }
        parent[i]
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let (ra, rb) = (find(parent, a), find(parent, b));
        if ra != rb {
            parent[rb] = ra;
        }
    }

    let mut by_toplevel: HashMap<&str, usize> = HashMap::new();
    let mut by_origin: HashMap<&str, usize> = HashMap::new();
    let mut by_common_dir: HashMap<&str, usize> = HashMap::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, (name, id)) in entries.iter().enumerate() {
        if let Some(t) = id.toplevel.as_deref() {
            match by_toplevel.get(t) {
                Some(&j) => union(&mut parent, i, j),
                None => {
                    by_toplevel.insert(t, i);
                }
            }
        }
        if let Some(o) = id.origin.as_deref() {
            match by_origin.get(o) {
                Some(&j) => union(&mut parent, i, j),
                None => {
                    by_origin.insert(o, i);
                }
            }
        }
        if let Some(c) = id.common_dir.as_deref() {
            match by_common_dir.get(c) {
                Some(&j) => union(&mut parent, i, j),
                None => {
                    by_common_dir.insert(c, i);
                }
            }
        }
        if id.toplevel.is_none() && id.origin.is_none() && id.common_dir.is_none() {
            let lname = name.to_lowercase();
            match by_name.get(&lname) {
                Some(&j) => union(&mut parent, i, j),
                None => {
                    by_name.insert(lname, i);
                }
            }
        }
    }

    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(i);
    }

    let mut families: Vec<Family> = groups
        .into_values()
        .map(|idxs| {
            let mut members: Vec<String> = idxs.iter().map(|&i| entries[i].0.clone()).collect();
            members.sort();
            // F6 fix (Codex review pass 1 / main-thread finding): name the
            // family after the repo's own toplevel directory basename —
            // git truth — when any member resolved one, rather than the
            // shortest raw project key. The shortest-key rule named a real
            // `claude-self-reflect` family "csr-pr272" purely because a
            // stray PR-review worktree/branch checkout key happened to be
            // the shortest string in the group — an artifact of which
            // branch a session's cwd carried that day, never a repo
            // identity, and (worse) not even guaranteed to be a hyphen-
            // prefix of the family's other members the way the basename
            // usually is (real checkouts are conventionally named after
            // their repo). Deterministic: the lexicographically smallest
            // resolved toplevel path wins when more than one member
            // resolved one (e.g. a worktree's own toplevel differs from
            // its main checkout's even though both share this family via
            // `origin`/`common_dir`).
            let toplevel_name = idxs
                .iter()
                .filter_map(|&i| entries[i].1.toplevel.as_deref())
                .min()
                .and_then(|t| std::path::Path::new(t).file_name())
                .map(|n| n.to_string_lossy().to_lowercase());
            let name = toplevel_name.unwrap_or_else(|| {
                members
                    .iter()
                    .map(|m| m.to_lowercase())
                    .min_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
                    .expect("group is never empty")
            });
            Family { name, members }
        })
        .collect();
    families.sort_by(|a, b| a.name.cmp(&b.name));
    families
}

/// The family whose member set contains `project`, case-insensitively — the
/// CLI's `--project <p>` resolution. A family-name match is only a fallback
/// when no member match exists, so a display-name collision cannot shadow
/// the family that actually owns the raw project key.
pub fn family_containing<'a>(families: &'a [Family], project: &str) -> Option<&'a Family> {
    let lp = project.to_lowercase();
    families
        .iter()
        .find(|f| f.members.iter().any(|m| m.to_lowercase() == lp))
        .or_else(|| families.iter().find(|f| f.name.to_lowercase() == lp))
}

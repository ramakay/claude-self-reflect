//! Which recalled conversations belong to the asking session's repository even
//! though their stored project label differs.
//!
//! `chunks.project_name` comes from the dash-encoded folder Claude Code files a
//! transcript under (`-Users-u-projects-repo-sub` becomes `repo-sub`), while
//! the hook resolves its own cwd to the repository (`repo`). A session started
//! in a subdirectory therefore recalled none of its own history.
//!
//! The rule gives a subdirectory session exactly the treatment a session
//! started at the repository root already gets, and nothing more:
//!
//! 1. `import_state` records the transcript files of a conversation. The
//!    folder is the immediate child of the configured projects directory that
//!    the file sits under; a path that is not under it names no folder.
//! 2. That folder name is lossy (every non-alphanumeric character is `-`), so
//!    it is decoded against the filesystem as it is now: the set of existing
//!    directories whose encoding equals the folder. Exactly one is an answer.
//!    None (the directory is gone), two (`repo/sub` and a sibling `repo-sub`
//!    both exist), or any filesystem error on the way is no answer.
//! 3. The decoded directory must sit inside the working tree the asker is in
//!    (or inside the main checkout, when the asker's worktree is kept inside
//!    it and so shares its label), and git must report the same common
//!    directory for it as for the asker's cwd, so a nested repository or
//!    submodule is not folded into its parent.
//! 4. A conversation widens only when every transcript file recorded for its
//!    id passes, and there are few of them. File stems are not unique
//!    (`journal.jsonl`, copied agent transcripts).
//! 5. `import_state` is written after the chunks, so it cannot prove which
//!    file a chunk came from. The chunk's own label can: it is written with
//!    the chunk. A widened conversation admits only chunks labelled after one
//!    of its passing folders, so a chunk overwritten by a same-stem file from
//!    elsewhere keeps that file's label and stays out.
//!
//! Nothing is stored and transcript content is not read. Every uncertain case
//! falls back to the exact label match that was the only rule before, so the
//! worst outcome of a wrong "no" is the old behaviour. All of it runs under one
//! budget of directory listings, `git` calls and wall-clock time.
//!
//! Known limit, accepted: the decode sees the filesystem as it is now. A
//! directory that used to be a different repository and now resolves inside
//! the asker's checkout is taken for the asker's: a deleted sibling `repo-sub`
//! when `repo/sub` exists, or a nested repository whose `.git` was removed
//! while its directory stayed.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::extraction::repo_root::GitPlace;
use crate::search::cross_project::encode_project_folder;

/// Conversation id to the labels its chunks may carry and still be recalled.
pub(crate) type RepoConversations = HashMap<String, HashSet<String>>;

/// The longest one evaluation may take.
pub(crate) const PROMPT_CHECK_TIMEOUT: Duration = Duration::from_millis(250);

/// A conversation with more transcript files than this never widens. A real
/// session has one; a stem shared across dozens of folders is not a session.
pub(crate) const MAX_PATHS_PER_CONVERSATION: usize = 8;

/// The answer of one evaluation, and which conversations it did not get to.
/// A conversation is `unchecked` when the time ran out before every folder of
/// it was judged, so its absence from `widened` is not a verdict and a later
/// call may still ask.
#[derive(Default)]
pub(crate) struct RepoCheck {
    pub(crate) widened: RepoConversations,
    pub(crate) unchecked: HashSet<String>,
}

/// What one evaluation of the rule may spend, across all folders together.
pub(crate) struct Budget {
    dir_reads: usize,
    git_calls: usize,
    deadline: Instant,
    /// A listing or `git` call was refused: what was being judged is unknown.
    starved: bool,
}

impl Budget {
    /// One prompt's budget (a real decode lists one directory per path
    /// component), shortened to `limit` when less time is left.
    pub(crate) fn within(limit: Duration) -> Self {
        Self {
            dir_reads: 64,
            git_calls: 3,
            deadline: Instant::now() + limit.min(PROMPT_CHECK_TIMEOUT),
            starved: false,
        }
    }

    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn take_dir_read(&mut self) -> bool {
        if self.dir_reads == 0 || self.expired() {
            self.starved = true;
            return false;
        }
        self.dir_reads -= 1;
        true
    }

    fn take_git_call(&mut self) -> bool {
        if self.git_calls == 0 || self.expired() {
            self.starved = true;
            return false;
        }
        self.git_calls -= 1;
        true
    }
}

/// The rule for one prompt: decode from `/`, identities from `git`, and a hard
/// stop at the budget's deadline even if a filesystem call or `git` hangs. The
/// map is handed to the worker, so nothing is copied outside the deadline.
pub(crate) fn conversations_in_asker_repo(
    paths_by_conversation: HashMap<String, Vec<String>>,
    projects_dir: &Path,
    asker_cwd: &Path,
    within: Duration,
) -> RepoCheck {
    let budget = Budget::within(within);
    within_deadline(paths_by_conversation, projects_dir, asker_cwd, budget)
}

/// Run the rule on its own thread and stop waiting at the deadline. The budget
/// is checked between steps, but a single `read_dir` on a dead network mount
/// cannot be interrupted; the caller must not hang with it. A late answer is
/// dropped, which widens nothing.
fn within_deadline(
    paths_by_conversation: HashMap<String, Vec<String>>,
    projects_dir: &Path,
    asker_cwd: &Path,
    budget: Budget,
) -> RepoCheck {
    let deadline = budget.deadline;
    let nothing_checked = |paths: &HashMap<String, Vec<String>>| RepoCheck {
        widened: RepoConversations::new(),
        unchecked: paths.keys().cloned().collect(),
    };
    if budget.expired() {
        return nothing_checked(&paths_by_conversation);
    }
    let (projects_dir, asker_cwd) = (projects_dir.to_path_buf(), asker_cwd.to_path_buf());
    let all_ids = nothing_checked(&paths_by_conversation);
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new().spawn(move || {
        let checkpoint = |partial: RepoCheck| {
            let _ = tx.send(partial);
        };
        let _ = tx.send(check_conversations_peeking(
            &paths_by_conversation,
            &projects_roots(&projects_dir),
            &asker_cwd,
            Path::new("/"),
            &crate::extraction::repo_root::git_place_cached,
            &crate::extraction::repo_root::git_place_peek,
            &checkpoint,
            budget,
        ));
    });
    if worker.is_err() {
        return all_ids;
    }
    // The worker may send a checkpoint before its final answer. Keep the
    // latest one, so a late folder cannot discard verdicts already reached.
    let mut latest = None;
    while let Ok(check) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        latest = Some(check);
    }
    latest.unwrap_or(all_ids)
}

/// Every spelling a stored transcript path may use for the configured projects
/// directory: as given, made absolute without resolving symlinks (a relative
/// `--projects-dir` is stored absolute by the watcher), and as the filesystem
/// resolves it.
fn projects_roots(projects_dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![projects_dir.to_path_buf()];
    let spellings = [
        std::path::absolute(projects_dir).ok(),
        std::fs::canonicalize(projects_dir).ok(),
    ];
    for spelling in spellings.into_iter().flatten() {
        if !roots.contains(&spelling) {
            roots.push(spelling);
        }
    }
    roots
}

/// [`check_conversations`] with a `known_place` probe: it answers
/// `Some(answer)` for a directory whose place is already remembered. Such a
/// directory costs no `git` call, so it does not take from the budget and
/// repeat prompts get further down the folder list. `checkpoint` gets the
/// verdicts reached when the `git` calls run out, before the cache-only scan
/// goes on, so a caller that stops waiting still has them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_conversations_peeking(
    paths_by_conversation: &HashMap<String, Vec<String>>,
    projects_roots: &[PathBuf],
    asker_cwd: &Path,
    fs_root: &Path,
    place_of: &dyn Fn(&Path, Instant) -> Option<GitPlace>,
    known_place: &dyn Fn(&Path) -> Option<Option<GitPlace>>,
    checkpoint: &dyn Fn(RepoCheck),
    mut budget: Budget,
) -> RepoCheck {
    // Only conversations every one of whose files names a folder can pass, so
    // only their folders are worth judging. Sorted, so which folders get the
    // budget does not depend on hash order.
    let mut candidates: Vec<(&String, Vec<&str>)> = Vec::new();
    let mut folders: BTreeSet<&str> = BTreeSet::new();
    for (conversation_id, paths) in paths_by_conversation {
        if paths.is_empty() || paths.len() > MAX_PATHS_PER_CONVERSATION {
            continue;
        }
        let named: Option<Vec<&str>> = paths
            .iter()
            .map(|path| transcript_folder(projects_roots, path))
            .collect();
        if let Some(named) = named {
            folders.extend(named.iter().copied());
            candidates.push((conversation_id, named));
        }
    }

    let mut asker: Option<Option<(String, Vec<PathBuf>)>> = None;
    let mut in_repo: HashSet<&str> = HashSet::new();
    let mut failed: HashSet<&str> = HashSet::new();
    let mut checkpointed = false;
    for folder in folders {
        // Once the budget is gone nothing further can pass: stop, do not decode.
        // The folders not reached are neither in nor out of the repository.
        // With no `git` calls left a folder can still pass from the cache, so
        // the loop goes on until a folder actually needs one (`starved`).
        if budget.expired() || budget.starved {
            break;
        }
        if budget.git_calls == 0 && !checkpointed {
            checkpointed = true;
            checkpoint(verdicts(&candidates, &in_repo, &failed));
        }
        let deadline = budget.deadline;
        let passed = (|| {
            let decoded =
                std::fs::canonicalize(decode_folder(fs_root, folder, &mut budget)?).ok()?;
            let (asker_identity, territory) = asker
                .get_or_insert_with(|| asker_repository(asker_cwd, place_of, deadline))
                .as_ref()?;
            if !territory.iter().any(|root| decoded.starts_with(root)) {
                return None;
            }
            let place = match known_place(&decoded) {
                Some(known) => known,
                None => {
                    if !budget.take_git_call() {
                        return None;
                    }
                    place_of(&decoded, deadline)
                }
            };
            (place?.common_dir == *asker_identity).then_some(())
        })()
        .is_some();
        if passed {
            in_repo.insert(folder);
        } else if !budget.expired() && !budget.starved {
            // A "no" no budget limit cut short is a verdict.
            failed.insert(folder);
        }
    }

    verdicts(&candidates, &in_repo, &failed)
}

/// Each candidate conversation from the folder verdicts so far: widened when
/// every folder passed, unchecked when a folder is still unjudged and none
/// failed.
fn verdicts(
    candidates: &[(&String, Vec<&str>)],
    in_repo: &HashSet<&str>,
    failed: &HashSet<&str>,
) -> RepoCheck {
    let mut check = RepoCheck::default();
    for (conversation_id, named) in candidates {
        if named.iter().all(|folder| in_repo.contains(folder)) {
            let labels = named
                .iter()
                .copied()
                .map(crate::import::normalize_project_name)
                .collect();
            check.widened.insert(String::clone(conversation_id), labels);
        } else if named
            .iter()
            .any(|folder| !in_repo.contains(folder) && !failed.contains(folder))
            && !named.iter().any(|folder| failed.contains(folder))
        {
            check.unchecked.insert(String::clone(conversation_id));
        }
    }
    // A conversation that never named a folder cannot pass and is judged.
    check
}

/// The asker's repository identity and the directories its project label
/// covers: the working tree it is in, and also the main checkout when that
/// working tree is a linked worktree kept inside it (`repo/.worktrees/x`
/// resolves to the same label as `repo`). A linked worktree elsewhere on disk
/// has its own label and covers only itself. `None` when the cwd is in no
/// working tree.
fn asker_repository(
    asker_cwd: &Path,
    place_of: &dyn Fn(&Path, Instant) -> Option<GitPlace>,
    deadline: Instant,
) -> Option<(String, Vec<PathBuf>)> {
    let place = place_of(asker_cwd, deadline)?;
    let mut territory = vec![place.toplevel.clone()];
    let common_dir = Path::new(&place.common_dir);
    if common_dir.file_name().is_some_and(|name| name == ".git") {
        if let Some(main_checkout) = common_dir.parent() {
            if place.toplevel != main_checkout && place.toplevel.starts_with(main_checkout) {
                territory.push(main_checkout.to_path_buf());
            }
        }
    }
    Some((place.common_dir, territory))
}

/// The Claude Code folder a transcript file lives in: the immediate child of
/// the projects directory, for a main transcript and for a sidechain under
/// `<folder>/<session>/subagents/` alike. `None` for a path that is not under
/// any spelling of the projects directory (plan and rollout rows, a transcript
/// handed to the hook importer from somewhere else), for a file directly under
/// it, and for a child that is not a dash-encoded absolute path.
fn transcript_folder<'a>(projects_roots: &[PathBuf], file_path: &'a str) -> Option<&'a str> {
    let path = Path::new(file_path);
    let relative = projects_roots
        .iter()
        .find_map(|root| path.strip_prefix(root).ok())?;
    let mut components = relative.components();
    let folder = components.next()?.as_os_str().to_str()?;
    components.next()?;
    folder.starts_with('-').then_some(folder)
}

/// The one existing directory whose Claude Code encoding is `folder`, or
/// `None` when there is none, more than one, the search hit an error, or the
/// budget ran out before it finished.
fn decode_folder(fs_root: &Path, folder: &str, budget: &mut Budget) -> Option<PathBuf> {
    // The leading dash is the root slash of the absolute cwd.
    let rest = folder.strip_prefix('-')?;
    if rest.is_empty() {
        return None;
    }
    let mut found = Vec::new();
    if !decode_walk(fs_root, rest, &mut found, budget) {
        return None;
    }
    match found.len() {
        1 => found.pop(),
        _ => None,
    }
}

/// Depth-first over directories whose encoded name is the next piece of
/// `rest`. `false` means inconclusive: the budget ran out, or a listing, an
/// entry or a metadata read failed, so a branch that might hold a second
/// candidate went unseen. Stops early once two candidates exist.
fn decode_walk(dir: &Path, rest: &str, found: &mut Vec<PathBuf>, budget: &mut Budget) -> bool {
    if !budget.take_dir_read() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        let encoded = encode_project_folder(&name.to_string_lossy());
        let Some(tail) = rest.strip_prefix(encoded.as_str()) else {
            continue;
        };
        if !(tail.is_empty() || tail.starts_with('-')) {
            continue;
        }
        // A name that is not valid UTF-8 was seen by Claude Code as some other
        // string; whether it matches cannot be known from here.
        if name.to_str().is_none() {
            return false;
        }
        let path = entry.path();
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => continue,
            Err(_) => return false,
        }
        if tail.is_empty() {
            found.push(path);
        } else if !decode_walk(&path, &tail[1..], found, budget) {
            return false;
        }
        if found.len() >= 2 {
            return true;
        }
    }
    true
}

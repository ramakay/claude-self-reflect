use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::*;
use crate::bridge::scope::resolve_room_in;
use crate::extraction::repo_root::git_place_peek;

struct Rig {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    home: PathBuf,
    work: PathBuf,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let keep = base.join("home/.claude-self-reflect/csr-companion");
    let home = base.join("home");
    let work = base.join("work");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    Rig {
        _tmp: tmp,
        keep,
        home,
        work,
    }
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn mkdir(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn init_git_repo(dir: &Path) {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    assert!(cmd
        .arg("init")
        .arg("-q")
        .arg(dir)
        .status()
        .unwrap()
        .success());
}

fn resolve(rig: &Rig, cwd: &Path) -> Option<(String, String)> {
    resolve_room_in(&rig.keep, cwd, soon())
}

#[test]
fn folder_outside_git_has_no_room_before_any_add() {
    let rig = rig();
    let folder = mkdir(&rig.work, "reycital");
    assert_eq!(resolve(&rig, &folder), None);
    assert!(!rig.keep.join(FILE).exists());
}

#[test]
fn added_folder_and_its_subfolder_share_one_room_that_is_not_a_git_room() {
    let rig = rig();
    let folder = mkdir(&rig.work, "reycital");
    let sub = mkdir(&folder, "deep/er");
    let repo = mkdir(&rig.work, "repo");
    init_git_repo(&repo);

    let outcome = add(&rig.keep, &rig.home, &folder, soon()).unwrap();
    assert_eq!(outcome, AddOutcome::Added(folder.clone()));

    let (room, wt) = resolve(&rig, &folder).expect("named folder has a room");
    assert_eq!(wt, folder.to_string_lossy());
    assert_eq!(resolve(&rig, &sub), Some((room.clone(), wt)));
    let (git_room, _) = resolve(&rig, &repo).unwrap();
    assert_ne!(room, git_room);
    assert!(room.starts_with("r_") && room.len() == 14, "{room}");
    // A sibling that was not named stays out.
    let other = mkdir(&rig.work, "other");
    assert_eq!(resolve(&rig, &other), None);
    // A folder whose name only shares a prefix is not inside it.
    let lookalike = mkdir(&rig.work, "reycital-2");
    assert_eq!(resolve(&rig, &lookalike), None);
}

#[test]
fn list_file_is_private_and_holds_one_canonical_path_per_line() {
    use std::os::unix::fs::PermissionsExt;
    let rig = rig();
    let a = mkdir(&rig.work, "a");
    let b = mkdir(&rig.work, "b");
    add(&rig.keep, &rig.home, &a, soon()).unwrap();
    add(&rig.keep, &rig.home, &b, soon()).unwrap();
    // Adding the same folder through a dotted path writes nothing new.
    let dotted = a.join("..").join("a");
    assert_eq!(
        add(&rig.keep, &rig.home, &dotted, soon()).unwrap(),
        AddOutcome::AlreadyListed(a.clone())
    );
    let path = rig.keep.join(FILE);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        format!("{}\n{}\n", a.to_string_lossy(), b.to_string_lossy())
    );
    assert_eq!(list(&rig.keep), vec![a, b]);
}

#[test]
fn deepest_named_folder_wins() {
    let rig = rig();
    let outer = mkdir(&rig.work, "outer");
    let inner = mkdir(&outer, "inner");
    add(&rig.keep, &rig.home, &outer, soon()).unwrap();
    add(&rig.keep, &rig.home, &inner, soon()).unwrap();
    let (outer_room, _) = resolve(&rig, &outer).unwrap();
    let (inner_room, wt) = resolve(&rig, &mkdir(&inner, "x")).unwrap();
    assert_ne!(outer_room, inner_room);
    assert_eq!(wt, inner.to_string_lossy());
}

#[test]
fn git_repo_inside_a_named_folder_keeps_its_git_room() {
    let rig = rig();
    let folder = mkdir(&rig.work, "reycital");
    let repo = mkdir(&folder, "tool");
    init_git_repo(&repo);
    let before = resolve(&rig, &repo).unwrap();
    add(&rig.keep, &rig.home, &folder, soon()).unwrap();
    assert_eq!(resolve(&rig, &repo), Some(before.clone()));
    assert_eq!(resolve(&rig, &mkdir(&repo, "src")).unwrap().0, before.0);
    // The folder itself, outside the repo, still resolves to the folder room.
    let (folder_room, _) = resolve(&rig, &folder).unwrap();
    assert_ne!(folder_room, before.0);
}

#[test]
fn a_failed_git_lookup_never_turns_a_nested_repo_into_the_folder_room() {
    let rig = rig();
    let folder = mkdir(&rig.work, "reycital");
    let repo = mkdir(&folder, "tool");
    init_git_repo(&repo);
    let src = mkdir(&repo, "src");
    add(&rig.keep, &rig.home, &folder, soon()).unwrap();
    // A deadline already passed makes git_place answer None, as a timeout would.
    let expired = Instant::now() - Duration::from_millis(1);
    assert_eq!(resolve_room_in(&rig.keep, &repo, expired), None);
    assert_eq!(resolve_room_in(&rig.keep, &src, expired), None);
    // The plain folder keeps its room even when git has no time.
    assert!(resolve_room_in(&rig.keep, &folder, expired).is_some());
    assert!(resolve_room_in(&rig.keep, &mkdir(&folder, "notes"), expired).is_some());
}

#[test]
fn remove_returns_the_folder_to_no_room() {
    let rig = rig();
    let folder = mkdir(&rig.work, "reycital");
    add(&rig.keep, &rig.home, &folder, soon()).unwrap();
    assert!(resolve(&rig, &folder).is_some());
    assert_eq!(remove(&rig.keep, &folder).unwrap(), Some(folder.clone()));
    assert_eq!(resolve(&rig, &folder), None);
    assert!(!rig.keep.join(FILE).exists(), "empty list removes the file");
    assert_eq!(remove(&rig.keep, &folder).unwrap(), None);
}

#[test]
fn remove_works_after_the_folder_was_deleted() {
    let rig = rig();
    let folder = mkdir(&rig.work, "gone");
    add(&rig.keep, &rig.home, &folder, soon()).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(remove(&rig.keep, &folder).unwrap(), Some(folder));
    assert!(list(&rig.keep).is_empty());
}

#[test]
fn add_refuses_root_home_ancestors_files_and_missing_paths() {
    let rig = rig();
    let err = |p: &Path| {
        add(&rig.keep, &rig.home, p, soon())
            .unwrap_err()
            .to_string()
    };
    assert!(err(Path::new("/")).contains("refusing"), "root");
    assert!(err(&rig.home).contains("home folder"), "home");
    // A folder that contains home would capture it.
    let parent = rig.home.parent().unwrap().to_path_buf();
    assert!(err(&parent).contains("home folder"), "ancestor of home");
    let file = rig.work.join("note.txt");
    std::fs::write(&file, "x").unwrap();
    assert!(err(&file).contains("not a directory"));
    assert!(err(&rig.work.join("missing")).contains("does not exist"));
    assert!(!rig.keep.join(FILE).exists(), "refusals write nothing");
}

#[test]
fn add_inside_a_git_repo_says_the_repo_room_covers_it_and_writes_nothing() {
    let rig = rig();
    let repo = mkdir(&rig.work, "repo");
    init_git_repo(&repo);
    let sub = mkdir(&repo, "docs");
    for dir in [&repo, &sub] {
        match add(&rig.keep, &rig.home, dir, soon()).unwrap() {
            AddOutcome::CoveredByGit(top) => assert_eq!(top, repo),
            other => panic!("{other:?}"),
        }
    }
    assert!(!rig.keep.join(FILE).exists());
}

#[test]
fn miss_path_asks_git_once_and_touches_no_file_or_store() {
    let rig = rig();
    let folder = mkdir(&rig.work, "plain");
    let before: Vec<_> = std::fs::read_dir(&rig.keep).unwrap().collect();
    assert!(before.is_empty());
    assert_eq!(git_place_peek(&folder), None, "cache starts cold");
    assert_eq!(resolve(&rig, &folder), None);
    // git ran once and its "none" answer is cached: a second call spawns nothing.
    assert_eq!(git_place_peek(&folder), Some(None));
    assert_eq!(resolve(&rig, &folder), None);
    let after: Vec<_> = std::fs::read_dir(&rig.keep).unwrap().collect();
    assert!(after.is_empty(), "no list, no bridge.db created");
}

#[test]
fn list_cache_follows_edits_to_the_file() {
    let rig = rig();
    let a = mkdir(&rig.work, "a");
    let b = mkdir(&rig.work, "b");
    add(&rig.keep, &rig.home, &a, soon()).unwrap();
    assert_eq!(list(&rig.keep), vec![a.clone()]);
    add(&rig.keep, &rig.home, &b, soon()).unwrap();
    assert_eq!(list(&rig.keep), vec![a.clone(), b.clone()]);
    remove(&rig.keep, &a).unwrap();
    assert_eq!(list(&rig.keep), vec![b]);
}

#[test]
fn parse_skips_comments_blank_and_relative_lines() {
    assert_eq!(
        parse("# note\n\n/a/b\nrelative/dir\n  /c  \n"),
        vec![PathBuf::from("/a/b"), PathBuf::from("/c")]
    );
}

//! Workspace evidence for automatic memory. Project labels can share a basename,
//! so a session counts only when it ran in this folder or in this git repository:
//! its subfolders and linked worktrees. A nested repository or a submodule is
//! another one, and a folder outside git matches only itself.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::Value;

use crate::import::codex_rollout::project_repair::locate;
use crate::parts::mirrored::mirror_file;
use crate::storage::{queries, Storage};

/// A resumed session can start with half a megabyte of attachments before the
/// first row that names its folder.
const HEADER_BYTES: u64 = 2 * 1024 * 1024;
const HEADER_LINES: usize = 256;
const MAX_SOURCE_PATHS: usize = 4;
const BUDGET: Duration = Duration::from_millis(100);
/// How many recent sessions the opening recap checks before it gives up.
pub(super) const START_WINDOW: usize = 50;

enum Evidence {
    Workspace(PathBuf),
    Transcripts(Vec<String>),
}

pub(super) fn verified(storage: &Storage, cwd: &Path, sessions: &[String]) -> HashSet<String> {
    first_verified(storage, cwd, sessions, usize::MAX)
}

/// The first `want` of `sessions`, in their order, that ran here.
pub(super) fn first_verified(
    storage: &Storage,
    cwd: &Path,
    sessions: &[String],
    want: usize,
) -> HashSet<String> {
    let (evidence, data_dir) = storage
        .with_connection(|conn| Ok((attribution(conn, sessions)?, data_dir(conn))))
        .unwrap_or_default();
    verify(evidence, data_dir.as_deref(), cwd, sessions, want)
}

/// The folder of the store, which also holds the engine's copies of the transcripts.
fn data_dir(conn: &Connection) -> Option<PathBuf> {
    Some(Path::new(conn.path()?).parent()?.to_path_buf())
}

pub(super) fn verified_sqlite(
    conn: &Connection,
    cwd: &Path,
    sessions: &[String],
) -> HashSet<String> {
    let evidence = attribution(conn, sessions).unwrap_or_default();
    let data_dir = data_dir(conn);
    verify(evidence, data_dir.as_deref(), cwd, sessions, usize::MAX)
}

fn attribution(
    conn: &Connection,
    sessions: &[String],
) -> anyhow::Result<HashMap<String, Evidence>> {
    let mut evidence: HashMap<_, _> =
        queries::import_paths_for_conversations(conn, sessions, MAX_SOURCE_PATHS)?
            .into_iter()
            .map(|(sid, paths)| (sid, Evidence::Transcripts(paths)))
            .collect();
    for sid in sessions {
        if sid.starts_with("agy:") {
            evidence.remove(sid);
            if let Some(path) = queries::get_meta(conn, &format!("agent_workspace:{sid}"))? {
                evidence.insert(sid.clone(), Evidence::Workspace(PathBuf::from(path)));
            }
        }
    }
    Ok(evidence)
}

fn verify(
    mut evidence: HashMap<String, Evidence>,
    data_dir: Option<&Path>,
    cwd: &Path,
    sessions: &[String],
    want: usize,
) -> HashSet<String> {
    let deadline = Instant::now() + BUDGET;
    let Ok(cwd) = cwd.canonicalize() else {
        return HashSet::new();
    };
    let here = OnceCell::new();
    let is_local = |path: &Path| {
        path.is_absolute()
            && real_place(path).is_some_and(|workspace| {
                workspace == cwd
                    || here
                        .get_or_init(|| repository(&cwd))
                        .as_ref()
                        .is_some_and(|here| repository(&workspace).as_ref() == Some(here))
            })
    };
    // Read once, and only for a session with no transcript left.
    let history_text = OnceCell::new();
    let history = OnceCell::new();
    // Codex compresses its old transcripts or moves them to its archive. Claude Code deletes
    // them after some weeks, and one that starts with large screenshots names no folder within
    // `HEADER_BYTES`: then the engine's own copy, which leaves images out, tells where the
    // session ran, or for a session from before there were copies, Claude Code's list of
    // prompts. A folder name under `projects/` does not: `shop/api` and `shop-api` are filed
    // under the same one.
    let workspace = |path: &Path, sid: &str| -> Option<PathBuf> {
        let place = locate(path).and_then(|file| transcript_workspace(&file, sid));
        if place.is_some() || sid.contains(':') {
            return place;
        }
        let copy = data_dir.and_then(|dir| mirror_file(dir, sid, Some(path)));
        if let Some(place) = copy.and_then(|copy| transcript_workspace(&copy, sid)) {
            return Some(place);
        }
        let (file, id) = history_entry(path, sid)?;
        let text: &String =
            history_text.get_or_init(|| fs::read_to_string(file).unwrap_or_default());
        let row = *history.get_or_init(|| history_rows(text)).get(id)?;
        let row: Value = serde_json::from_str(row).ok()?;
        (row["sessionId"] == id)
            .then(|| row["project"].as_str().map(PathBuf::from))
            .flatten()
    };
    sessions
        .iter()
        .take_while(|_| Instant::now() < deadline)
        .filter_map(|sid| {
            let local = match evidence.remove(sid)? {
                Evidence::Workspace(path) => is_local(&path),
                Evidence::Transcripts(paths) => paths.iter().all(|path| {
                    Instant::now() < deadline
                        && workspace(Path::new(path), sid).is_some_and(|path| is_local(&path))
                }),
            };
            local.then(|| sid.clone())
        })
        .take(want)
        .collect()
}

/// The git common directory of the repository that holds `dir`: one value for a
/// checkout, its subfolders and its linked worktrees. Read from git's own files on
/// every check: no process that can hang, and no answer that can be out of date.
///
/// `None`, so only the same folder counts, wherever the files leave a doubt.
fn repository(dir: &Path) -> Option<PathBuf> {
    let is_git_dir = |dir: &Path| dir.join("HEAD").is_file() && dir.join("objects").is_dir();
    // A bare repository has no `.git`: it is not part of the checkout around it.
    let top = dir
        .ancestors()
        .find(|up| up.join(".git").exists() || is_git_dir(up))?;
    let dot = top.join(".git");
    if !dot.is_file() && !is_git_dir(&dot) {
        return None;
    }
    // A submodule that is not checked out has no `.git` either. Its parent lists it.
    let modules = fs::read_to_string(top.join(".gitmodules")).unwrap_or_default();
    let in_submodule = modules
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| key.trim().eq_ignore_ascii_case("path"))
        .filter_map(|(_, path)| path.split(['#', ';']).next())
        .any(|path| dir.starts_with(top.join(path.trim().trim_matches('"'))));
    if in_submodule {
        return None;
    }
    // A home folder kept in git makes every folder below it one repository. It is not
    // one project.
    let home = dirs::home_dir().and_then(|home| home.canonicalize().ok());
    if home.is_some_and(|home| home.starts_with(top)) {
        return None;
    }
    // A linked worktree and a submodule keep a file that names their git directory.
    let git_dir = if dot.is_file() {
        let named = fs::read_to_string(&dot).ok()?;
        top.join(named.strip_prefix("gitdir:")?.trim())
    } else {
        dot
    };
    // Only a linked worktree has `commondir`: the way to the checkout it belongs to.
    match fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => git_dir.join(common.trim()).canonicalize().ok(),
        Err(_) => git_dir.canonicalize().ok(),
    }
}

/// Recipient scope for a receipt. A project label alone is not a workspace
/// identity; use the verified git common directory or the actual folder.
pub(crate) fn receipt_scope(cwd: &Path) -> Option<PathBuf> {
    let cwd = cwd.canonicalize().ok()?;
    Some(repository(&cwd).unwrap_or(cwd))
}

/// `path` without its links, also when the folder itself is gone: a removed worktree or
/// subfolder still lies in the repository that holds the place.
fn real_place(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find_map(|up| Some(up.canonicalize().ok()?.join(path.strip_prefix(up).ok()?)))
}

/// Claude Code's `history.jsonl`, and the session in it that `path` belongs to: a subagent's
/// transcript is kept below the session that started it.
fn history_entry<'a>(path: &'a Path, session: &str) -> Option<(PathBuf, &'a str)> {
    let projects = path
        .ancestors()
        .find(|up| up.file_name().is_some_and(|name| name == "projects"))?;
    let mut below = path.strip_prefix(projects).ok()?.components().skip(1);
    let first = below.next()?.as_os_str().to_str()?;
    let id = match below.next() {
        None => first.strip_suffix(".jsonl").filter(|id| *id == session)?,
        Some(_) if session.starts_with("agent-") => first,
        Some(_) => return None,
    };
    Some((projects.with_file_name("history.jsonl"), id))
}

/// The first row of each session in the text of a `history.jsonl`. The id is the last field
/// of a row, behind the prompt.
fn history_rows(history: &str) -> HashMap<&str, &str> {
    let mut rows = HashMap::new();
    for line in history.lines() {
        if let Some((_, id)) = line.rsplit_once("\"sessionId\":\"") {
            rows.entry(id.split('"').next().unwrap_or(id))
                .or_insert(line);
        }
    }
    rows
}

fn transcript_workspace(path: &Path, session: &str) -> Option<PathBuf> {
    if !path.is_absolute() || !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let source = File::open(path).ok()?.take(HEADER_BYTES);
    let reader: Box<dyn Read> = match path.extension().and_then(|ext| ext.to_str()) {
        Some("jsonl") => Box::new(source),
        Some("zst") => Box::new(zstd::stream::read::Decoder::new(source).ok()?),
        _ => return None,
    };
    let lines = BufReader::new(reader.take(HEADER_BYTES)).lines();
    for line in lines.take(HEADER_LINES) {
        let line = line.ok()?;
        // The rows before the one that counts can be very long: do not parse them.
        if !line.contains("\"cwd\"") {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(id) = session.strip_prefix("codex:") {
            if row["type"] == "session_meta" && row["payload"]["id"] == id {
                return row["payload"]["cwd"].as_str().map(PathBuf::from);
            }
        } else if matches!(row["type"].as_str(), Some("user" | "assistant"))
            && match session.strip_prefix("agent-") {
                // A subagent's rows carry the session that started it as `sessionId`.
                Some(agent) => row["agentId"] == agent,
                None => row["sessionId"] == session,
            }
        {
            return row["cwd"].as_str().map(PathBuf::from);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let mut git = std::process::Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                git.env_remove(name);
            }
        }
        assert!(git
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always"
            ])
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    fn repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
    }

    #[test]
    fn one_repository_is_its_folders_and_linked_worktrees() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (main, tree, other) = (root.join("main"), root.join("tree"), root.join("other"));
        repo(&main);
        repo(&other);
        let inside = main.join("a/b");
        fs::create_dir_all(&inside).unwrap();
        git(&main, &["worktree", "add", "-q", tree.to_str().unwrap()]);
        let common = Some(main.join(".git"));
        assert_eq!(repository(&main), common);
        assert_eq!(repository(&inside), common);
        assert_eq!(repository(&tree), common);
        assert_eq!(repository(&other), Some(other.join(".git")));
        assert_eq!(repository(&root), None);
        // Neither a bare repository nor a broken one belongs to the checkout around it.
        let (bare, broken) = (main.join("mirror"), main.join("broken"));
        git(&main, &["init", "-q", "--bare", "mirror"]);
        fs::create_dir_all(broken.join(".git")).unwrap();
        assert_eq!(repository(&bare), None);
        assert_eq!(repository(&bare.join("refs")), None);
        assert_eq!(repository(&broken), None);

        // The same folders become other repositories: seen on the next check.
        fs::remove_file(tree.join(".git")).unwrap();
        git(&tree, &["init", "-q"]);
        assert_eq!(repository(&tree), Some(tree.join(".git")));
        git(&inside, &["init", "-q"]);
        assert_eq!(repository(&inside), Some(inside.join(".git")));
        assert_eq!(repository(&main), common);
    }

    #[test]
    fn a_submodule_is_another_repository() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (main, library) = (root.join("main"), root.join("library"));
        repo(&main);
        repo(&library);
        git(
            &main,
            &["submodule", "add", "-q", library.to_str().unwrap(), "sub"],
        );
        assert_eq!(
            repository(&main.join("sub")),
            Some(main.join(".git/modules/sub"))
        );
        // Not checked out, the folder is empty. It does not become a part of its parent.
        git(&main, &["submodule", "deinit", "-q", "-f", "sub"]);
        assert_eq!(repository(&main.join("sub")), None);
        assert_eq!(repository(&main), Some(main.join(".git")));
        git(&main, &["submodule", "update", "-q", "--init"]);
        assert_eq!(
            repository(&main.join("sub")),
            Some(main.join(".git/modules/sub"))
        );
    }

    #[test]
    fn a_session_of_the_repository_counts_and_a_stranger_does_not() {
        let root = tempfile::tempdir().unwrap();
        let (main, other) = (root.path().join("main"), root.path().join("other"));
        repo(&main);
        repo(&other);
        let inside = main.join("inside");
        fs::create_dir(&inside).unwrap();
        let sessions = ["agy:other", "agy:inside", "agy:main"].map(str::to_owned);
        let evidence = || {
            HashMap::from([
                (sessions[0].clone(), Evidence::Workspace(other.clone())),
                (sessions[1].clone(), Evidence::Workspace(inside.clone())),
                (sessions[2].clone(), Evidence::Workspace(main.clone())),
            ])
        };
        let all = verify(evidence(), None, &main, &sessions, usize::MAX);
        assert_eq!(all, sessions[1..].iter().cloned().collect::<HashSet<_>>());
        let first = verify(evidence(), None, &main, &sessions, 1);
        assert_eq!(first, HashSet::from([sessions[1].clone()]));
    }

    /// What is left of a session after some months: every way its transcript can move or go.
    #[test]
    fn a_session_is_placed_wherever_its_transcript_went() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (main, data) = (root.join("shop-api"), root.join("data"));
        repo(&main);
        // Claude Code files both under one name. This one is not there any more.
        let twin = root.join("shop/api");
        let worktree = main.join(".worktrees/gone");
        let beside = root.join("gone-too");
        let codex = root.join(".codex");
        let claude = root.join(".claude/projects/-root-shop-api");

        let write = |path: PathBuf, row: Value| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = format!("{row}\n").into_bytes();
            let packed = path.extension().is_some_and(|ext| ext == "zst");
            let bytes = if packed {
                zstd::encode_all(&text[..], 3).unwrap()
            } else {
                text
            };
            fs::write(path, bytes).unwrap();
        };
        let rollout = |id: &str, cwd: &Path| serde_json::json!({"type":"session_meta","payload":{"id":id,"cwd":cwd}});
        let main_row =
            |id: &str, cwd: &Path| serde_json::json!({"type":"user","sessionId":id,"cwd":cwd});
        let agent_row = |id: &str, cwd: &Path| serde_json::json!({"type":"user","sessionId":"parent","agentId":id,"cwd":cwd});
        let copies = crate::mirror::transcripts_dir(&data).join("-root-shop-api");
        let mut history = String::new();
        let mut evidence = Vec::new();
        for (kind, cwd) in [
            ("here", &main),
            ("worktree", &worktree),
            ("twin", &twin),
            ("beside", &beside),
        ] {
            let (packed, archived) = (format!("packed-{kind}"), format!("archived-{kind}"));
            let day = codex.join("sessions/2026/12/01");
            let plain = |id: &str| day.join(format!("rollout-{id}.jsonl"));
            write(
                day.join(format!("rollout-{packed}.jsonl.zst")),
                rollout(&packed, cwd),
            );
            write(
                codex.join(format!("archived_sessions/rollout-{archived}.jsonl")),
                rollout(&archived, cwd),
            );
            // The store keeps both names of a transcript that Codex compressed.
            let both = vec![
                plain(&packed),
                day.join(format!("rollout-{packed}.jsonl.zst")),
            ];
            evidence.push((format!("codex:{packed}"), both));
            evidence.push((format!("codex:{archived}"), vec![plain(&archived)]));

            let (live, copied, listed) = (
                format!("live-{kind}"),
                format!("copied-{kind}"),
                format!("listed-{kind}"),
            );
            write(claude.join(format!("{live}.jsonl")), main_row(&live, cwd));
            write(
                copies.join(format!("{copied}.jsonl.zst")),
                main_row(&copied, cwd),
            );
            let prompt = "a prompt that quotes \"sessionId\":\"live-here\"";
            let row = serde_json::json!({"display":prompt,"project":cwd,"sessionId":listed});
            history.push_str(&format!("{row}\n"));
            for id in [live, copied, listed.clone()] {
                evidence.push((id.clone(), vec![claude.join(format!("{id}.jsonl"))]));
            }

            // Its first row is longer than what is read of a transcript.
            let pictures = format!("pictures-{kind}");
            let mut row = main_row(&pictures, cwd);
            row["message"] = "x".repeat(HEADER_BYTES as usize + 1).into();
            write(claude.join(format!("{pictures}.jsonl")), row);
            write(
                copies.join(format!("{pictures}.jsonl.zst")),
                main_row(&pictures, cwd),
            );
            let path = claude.join(format!("{pictures}.jsonl"));
            evidence.push((pictures, vec![path]));

            let (live, copied) = (format!("live-sub-{kind}"), format!("copied-sub-{kind}"));
            let below = Path::new("parent/subagents");
            write(
                claude.join(below).join(format!("agent-{live}.jsonl")),
                agent_row(&live, cwd),
            );
            write(
                copies.join(below).join(format!("agent-{copied}.jsonl.zst")),
                agent_row(&copied, cwd),
            );
            for id in [live, copied] {
                let path = claude.join(below).join(format!("agent-{id}.jsonl"));
                evidence.push((format!("agent-{id}"), vec![path]));
            }
            let path = claude.join(format!(
                "{listed}/subagents/workflows/wf_1/agent-{kind}.jsonl"
            ));
            evidence.push((format!("agent-{kind}"), vec![path]));
        }
        // Gone without a trace: nothing tells where it ran, also not its folder's name.
        evidence.push(("lost-here".into(), vec![claude.join("lost-here.jsonl")]));
        evidence.push((
            "codex:lost-here".into(),
            vec![codex.join("sessions/2026/12/01/rollout-lost-here.jsonl")],
        ));
        fs::write(root.join(".claude/history.jsonl"), history).unwrap();

        let sessions: Vec<String> = evidence.iter().map(|(id, _)| id.clone()).collect();
        let evidence = evidence
            .into_iter()
            .map(|(id, paths)| {
                let paths = paths.iter().map(|path| path.to_str().unwrap().to_owned());
                (id, Evidence::Transcripts(paths.collect()))
            })
            .collect();
        let found = verify(evidence, Some(&data), &main, &sessions, usize::MAX);
        let expected: HashSet<String> = sessions
            .iter()
            .filter(|id| !id.contains("lost-"))
            .filter(|id| id.ends_with("here") || id.ends_with("worktree"))
            .cloned()
            .collect();
        assert_eq!(expected.len(), 18);
        assert_eq!(found, expected);
    }
}

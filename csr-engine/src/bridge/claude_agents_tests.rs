use super::*;
use crate::bridge::claude::on_post_tool_use_at;
use std::process::Command;
use std::time::Duration;

const NOW: f64 = 1_800_000_000.0;
const LEAD: &str = "9f6a7e2a-8e85-4596-9174-b52bbfc07a79";
const CHILD: &str = "a3daa76adf8355710";

struct Rig {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    projects: PathBuf,
    room: String,
    store: BridgeStore,
}

fn git_init(dir: &Path) {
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

/// A git repo in a bridge-enabled keep, with one Neon peer so items have a reader.
fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    git_init(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "peer-agy".into(),
            worktree,
        },
        None,
        NOW,
    )
    .unwrap();
    let projects = tmp.path().join("projects");
    Rig {
        keep,
        repo,
        projects,
        room,
        store,
        _tmp: tmp,
    }
}

fn enroll_lead(rig: &Rig) {
    let worktree = scope::resolve_room(&rig.repo, Instant::now() + Duration::from_secs(5))
        .unwrap()
        .1;
    store::explicit_join(
        &rig.store,
        &rig.room,
        &Origin {
            provider: Provider::Claude,
            session: LEAD.into(),
            worktree,
        },
        None,
        NOW,
    )
    .unwrap();
}

/// The parent's transcript path, with the child's meta file written beside it as Claude
/// Code 2.1.332 writes it.
fn write_meta(rig: &Rig, parent: &str, id: &str, meta: Value) -> String {
    let proj = rig.projects.join("-private-tmp-throwaway-p1");
    let dir = proj.join(parent).join("subagents");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("agent-{id}.meta.json")), meta.to_string()).unwrap();
    proj.join(format!("{parent}.jsonl"))
        .to_string_lossy()
        .into_owned()
}

fn opus_meta() -> Value {
    json!({
        "agentType": "general-purpose", "isBuiltIn": true,
        "description": "Opus builds SUBAGENTS1 I1", "toolUseId": "toolu_01V6vMMJbvVCXAu8q3esHgMd",
        "spawnDepth": 1, "requestShape": "background", "requestNonInteractive": true,
        "model": "opus", "pickedEffortModel": "claude-opus-5-5"
    })
}

/// The PostToolUse payload a subagent's Edit sends (probe P1 shape, Claude Code 2.1.332):
/// the parent's session id, transcript and prompt id, plus `agent_id` and `agent_type`.
fn child_edit(rig: &Rig, parent: &str, transcript: &str, file: &Path) -> HookInput {
    serde_json::from_value(json!({
        "session_id": parent,
        "transcript_path": transcript,
        "cwd": rig.repo.to_string_lossy(),
        "prompt_id": "a8eeaa71-7fd4-4ead-b355-770926e55064",
        "permission_mode": "bypassPermissions",
        "agent_id": CHILD,
        "agent_type": "general-purpose",
        "effort": {"level": "medium"},
        "hook_event_name": "PostToolUse",
        "tool_name": "Edit",
        "tool_input": {"file_path": file.to_string_lossy(), "old_string": "a", "new_string": "b"},
        "tool_response": {"filePath": file.to_string_lossy()},
        "tool_use_id": "toolu_01WRoAT8SurtGqRaU4A9WNhu",
        "duration_ms": 733
    }))
    .unwrap()
}

fn meta_path(rig: &Rig, parent: &str, id: &str) -> PathBuf {
    rig.projects
        .join("-private-tmp-throwaway-p1")
        .join(parent)
        .join("subagents")
        .join(format!("agent-{id}.meta.json"))
}

fn set_mtime(path: &Path, at: f64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs_f64(at))
        .unwrap();
}

fn finished_meta() -> Value {
    let mut meta = opus_meta();
    meta["finished"] = json!(true);
    meta
}

#[test]
fn a_hook_event_beats_a_stale_finished_meta_file() {
    let rig = rig();
    enroll_lead(&rig);
    let transcript = write_meta(&rig, LEAD, CHILD, finished_meta());
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW);
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 1.0), 1);
    // The child edits a file at +100 while its meta file still says `finished` (P3 unknown).
    let file = rig.repo.join("src/lib.rs");
    fs::write(&file, "b").unwrap();
    let input = child_edit(&rig, LEAD, &transcript, &file);
    let touched = [file.to_string_lossy().into_owned()];
    assert_eq!(
        on_post_tool_use_at(&rig.keep, &input, &touched, NOW + 100.0),
        1
    );
    assert_eq!(
        rig.store.room_agents(Some(&rig.room), NOW + 100.0).unwrap()[0].finished_at,
        None
    );
    // The next scan reads the stale finish and leaves the reopened row alone.
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 101.0), 0);
    let rec = rig.store.room_agents(Some(&rig.room), NOW + 101.0).unwrap()[0].clone();
    assert_eq!(rec.finished_at, None);
    assert_eq!(
        agents::state(&rec, NOW + 101.0).0,
        agents::AgentState::Working
    );
}

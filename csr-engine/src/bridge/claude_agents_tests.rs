use super::*;
use crate::bridge::claude::{
    deliver_mid_turn_at, on_post_tool_use_at, read_turn_key, write_turn_key,
};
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

fn count(store: &BridgeStore, sql: &str) -> i64 {
    store
        .with_conn(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .unwrap()
}

#[test]
fn child_post_tool_use_publishes_under_the_parent_with_data_agent() {
    let rig = rig();
    enroll_lead(&rig);
    let transcript = write_meta(&rig, LEAD, CHILD, opus_meta());
    let file = rig.repo.join("src/lib.rs");
    fs::write(&file, "b").unwrap();
    let input = child_edit(&rig, LEAD, &transcript, &file);
    assert_eq!(child_key(&input).unwrap().agent_id, CHILD);
    let sessions = count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions");

    // T3: one file_changed, origin = the parent, data.agent names the child.
    let touched = [file.to_string_lossy().into_owned()];
    assert_eq!(
        on_post_tool_use_at(&rig.keep, &input, &touched, NOW + 1.0),
        1
    );
    let items = rig
        .store
        .pull_list("peer-agy", &rig.room, None, None, 20, NOW + 2.0)
        .unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0].item;
    assert_eq!(item.kind, ItemKind::FileChanged);
    assert_eq!(item.origin.session, LEAD);
    assert_eq!(item.origin.provider, Provider::Claude);
    assert_eq!(item.data["path"], "src/lib.rs");
    assert_eq!(
        item.data["agent"],
        json!({"id": CHILD, "type": "general-purpose", "desc": "Opus builds SUBAGENTS1 I1", "depth": 1})
    );
    // No session row for the child; one child row with the meta file's fields.
    assert_eq!(
        count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions"),
        sessions
    );
    let rows = rig.store.room_agents(Some(&rig.room), NOW + 2.0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key.agent_id, CHILD);
    assert_eq!(rows[0].model.as_deref(), Some("opus"));
    assert_eq!(rows[0].last_seen, NOW + 1.0);
    assert_eq!(rows[0].finished_at, None);
    // The path enters the parent's touched-file list.
    let touched_rows = count(
        &rig.store,
        &format!(
            "SELECT COUNT(*) FROM bridge_session_files WHERE session = '{LEAD}' AND path = 'src/lib.rs'"
        ),
    );
    assert_eq!(touched_rows, 1);

    // A parent edit of the same file at the same time is a different item.
    let mut parent = input.clone();
    parent.agent_id = None;
    parent.agent_type = None;
    assert_eq!(
        on_post_tool_use_at(&rig.keep, &parent, &touched, NOW + 1.0),
        1
    );
    assert_eq!(
        rig.store
            .pull_list("peer-agy", &rig.room, None, None, 20, NOW + 3.0)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_child_event_leaves_the_parents_inbox_turn_key_and_guards_alone() {
    let rig = rig();
    enroll_lead(&rig);
    let transcript = write_meta(&rig, LEAD, CHILD, opus_meta());
    // The parent has an addressed item waiting and a turn key.
    let worktree = scope::resolve_room(&rig.repo, Instant::now() + Duration::from_secs(5))
        .unwrap()
        .1;
    let asked = rig
        .store
        .publish(
            PublishRequest {
                room: rig.room.clone(),
                origin: Origin {
                    provider: Provider::Agy,
                    session: "peer-agy".into(),
                    worktree,
                },
                kind: ItemKind::Task,
                summary: "Review the store".into(),
                data: json!({}),
                to: Some(LEAD.into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: "ask:1".into(),
                caused_by: None,
                observed_at: NOW,
                ttl_secs: None,
            },
            Some(&rig.keep),
        )
        .unwrap()
        .item
        .id;
    write_turn_key(&rig.keep, LEAD, "t-parent");
    assert!(store::has_addressed_signal(&rig.keep, LEAD));

    let file = rig.repo.join("src/lib.rs");
    fs::write(&file, "b").unwrap();
    let input = child_edit(&rig, LEAD, &transcript, &file);
    let touched = [file.to_string_lossy().into_owned()];
    assert_eq!(
        on_post_tool_use_at(&rig.keep, &input, &touched, NOW + 1.0),
        1
    );
    let mut out = Vec::new();
    // T4: the child's mid-turn hook never delivers the parent's item.
    assert!(!deliver_mid_turn_at(&rig.keep, &input, &mut out, NOW + 1.0));
    assert!(out.is_empty());
    let state: String = rig
        .store
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT state FROM bridge_inbox WHERE recipient = ?1 AND item_id = ?2",
                [LEAD, asked.as_str()],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(state, "pending");
    assert!(store::has_addressed_signal(&rig.keep, LEAD));
    assert_eq!(
        read_turn_key(&rig.keep, LEAD, &HookInput::default(), NOW + 1.0),
        "t-parent"
    );
    assert_eq!(
        count(&rig.store, "SELECT COUNT(*) FROM bridge_turn_guards"),
        0
    );
    // The parent itself still gets it.
    let mut parent = input.clone();
    parent.agent_id = None;
    parent.agent_type = None;
    let mut out = Vec::new();
    assert!(deliver_mid_turn_at(&rig.keep, &parent, &mut out, NOW + 2.0));
    assert!(String::from_utf8(out).unwrap().contains("Review the store"));
}

#[test]
fn a_child_without_a_live_parent_row_writes_nothing() {
    let rig = rig();
    let transcript = write_meta(&rig, LEAD, CHILD, opus_meta());
    let file = rig.repo.join("src/lib.rs");
    fs::write(&file, "b").unwrap();
    let input = child_edit(&rig, LEAD, &transcript, &file);
    let touched = [file.to_string_lossy().into_owned()];
    let sessions = count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions");
    // T2, hook half: no parent row, so no enrollment, no child row and no item.
    assert_eq!(
        on_post_tool_use_at(&rig.keep, &input, &touched, NOW + 1.0),
        0
    );
    // A parent that left adopts nothing either.
    enroll_lead(&rig);
    rig.store.mark_session_left(LEAD, NOW + 0.5).unwrap();
    assert_eq!(
        on_post_tool_use_at(&rig.keep, &input, &touched, NOW + 1.0),
        0
    );
    assert_eq!(
        count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions"),
        sessions + 1
    );
    assert_eq!(count(&rig.store, "SELECT COUNT(*) FROM bridge_agents"), 0);
    assert_eq!(count(&rig.store, "SELECT COUNT(*) FROM bridge_items"), 0);
}

#[test]
fn child_key_reads_the_hook_id_then_the_sidechain_path() {
    let by_id: HookInput = serde_json::from_value(json!({
        "session_id": LEAD, "agent_id": "agent-a1b2", "agent_type": "Explore"
    }))
    .unwrap();
    assert_eq!(child_key(&by_id).unwrap().agent_id, "a1b2");
    let by_path: HookInput = serde_json::from_value(json!({
        "session_id": LEAD,
        "transcript_path": format!("/p/proj/{LEAD}/subagents/agent-c3d4.jsonl")
    }))
    .unwrap();
    assert_eq!(child_key(&by_path).unwrap().agent_id, "c3d4");
    let lead: HookInput = serde_json::from_value(json!({"session_id": LEAD})).unwrap();
    assert_eq!(child_key(&lead), None);
    assert_eq!(
        subagents_dir_from_transcript("/p/proj/s1.jsonl"),
        Some(PathBuf::from("/p/proj/s1/subagents"))
    );
    assert_eq!(
        subagents_dir_from_transcript("/p/proj/s1/subagents/agent-c3d4.jsonl"),
        Some(PathBuf::from("/p/proj/s1/subagents"))
    );
}

#[test]
fn record_from_files_reads_the_meta_file() {
    let rig = rig();
    let mut meta = opus_meta();
    meta["spawnDepth"] = json!(2);
    meta["parentAgentId"] = json!("a0000000000000001");
    meta["finished"] = json!(true);
    let transcript = write_meta(&rig, LEAD, CHILD, meta);
    let dir = subagents_dir_from_transcript(&transcript).unwrap();
    let key = AgentKey {
        parent_session: LEAD.into(),
        agent_id: CHILD.into(),
    };
    let rec = record_from_files(&key, &rig.room, &dir).unwrap();
    assert_eq!(rec.depth, 2);
    assert_eq!(rec.parent_agent.as_deref(), Some("a0000000000000001"));
    assert_eq!(rec.shape.as_deref(), Some("background"));
    assert_eq!(rec.agent_type.as_deref(), Some("general-purpose"));
    assert!(rec.finished_at.is_some());
    assert_eq!(rec.finished_at, Some(rec.last_seen));
    // A transcript written well after the finished meta file: resumed, not done.
    let jsonl = dir.join(format!("agent-{CHILD}.jsonl"));
    fs::write(&jsonl, "{}\n").unwrap();
    let later = SystemTime::now() + Duration::from_secs(120);
    fs::File::options()
        .write(true)
        .open(&jsonl)
        .unwrap()
        .set_modified(later)
        .unwrap();
    let rec = record_from_files(&key, &rig.room, &dir).unwrap();
    assert_eq!(rec.finished_at, None);
    // No meta file: no record.
    let other = AgentKey {
        parent_session: LEAD.into(),
        agent_id: "a9".into(),
    };
    assert!(record_from_files(&other, &rig.room, &dir).is_none());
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
fn scan_finds_a_child_under_an_enrolled_parent() {
    let rig = rig();
    enroll_lead(&rig);
    write_meta(&rig, LEAD, CHILD, opus_meta());
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW);
    // A child with no write for two windows is only stat'ed.
    write_meta(&rig, LEAD, "a01d000000000000", opus_meta());
    set_mtime(
        &meta_path(&rig, LEAD, "a01d000000000000"),
        NOW - 2.0 * agents::SCAN_WINDOW_SECS,
    );
    let sessions = count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions");
    assert_eq!(
        scan(&rig.projects, &rig.store, Some("r_other"), NOW + 1.0),
        0
    );
    // T1: one child row with the meta file's description and model; no session row.
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 1.0), 1);
    let rows = rig.store.room_agents(Some(&rig.room), NOW + 1.0).unwrap();
    assert_eq!(rows.len(), 1);
    let rec = &rows[0];
    assert_eq!(rec.key.agent_id, CHILD);
    assert_eq!(
        rec.description.as_deref(),
        Some("Opus builds SUBAGENTS1 I1")
    );
    assert_eq!(rec.model.as_deref(), Some("opus"));
    assert_eq!(rec.shape.as_deref(), Some("background"));
    assert_eq!(rec.last_seen, NOW);
    assert_eq!(rec.finished_at, None);
    assert_eq!(agents::state(rec, NOW + 1.0).0, agents::AgentState::Working);
    assert_eq!(
        agents::label(rec),
        "Claude Code (Opus) · subagent · Opus builds SUBAGENTS1 I1"
    );
    assert_eq!(
        count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions"),
        sessions
    );
    // The next scan finds no change and writes nothing.
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 3.0), 0);
    // Bridge off for Claude: the scan returns before it reads any folder.
    let off = rig.keep.parent().unwrap().join("off-keep");
    assert_eq!(agents::scan_claude(&off, &rig.store, None, NOW + 4.0), 0);
}

#[test]
fn scan_without_a_parent_row_writes_nothing() {
    let rig = rig();
    write_meta(&rig, LEAD, CHILD, opus_meta());
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW);
    let sessions = count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions");
    // T2, scan half.
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 1.0), 0);
    assert_eq!(count(&rig.store, "SELECT COUNT(*) FROM bridge_agents"), 0);
    assert_eq!(
        count(&rig.store, "SELECT COUNT(*) FROM bridge_sessions"),
        sessions
    );
}

#[test]
fn scan_reads_finished_as_done_and_a_rewritten_meta_reopens() {
    let rig = rig();
    enroll_lead(&rig);
    write_meta(&rig, LEAD, CHILD, finished_meta());
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW);
    // T5: `finished: true` reads as done at the meta file's time.
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 1.0), 1);
    let rec = rig.store.room_agents(Some(&rig.room), NOW + 1.0).unwrap()[0].clone();
    assert_eq!(rec.finished_at, Some(NOW));
    assert_eq!(
        agents::state(&rec, NOW + 1.0),
        (agents::AgentState::Done, NOW)
    );
    // A resumed child: the meta file is written again, with no `finished`.
    write_meta(&rig, LEAD, CHILD, opus_meta());
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW + 60.0);
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 61.0), 1);
    let rec = rig.store.room_agents(Some(&rig.room), NOW + 61.0).unwrap()[0].clone();
    assert_eq!(rec.finished_at, None);
    assert_eq!(rec.last_seen, NOW + 60.0);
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

#[test]
fn a_parent_that_left_ends_its_children_and_depth_two_keeps_its_parent_agent() {
    let rig = rig();
    enroll_lead(&rig);
    let grandchild = "a0000000000000002";
    write_meta(&rig, LEAD, CHILD, opus_meta());
    let mut deep = opus_meta();
    deep["spawnDepth"] = json!(2);
    deep["parentAgentId"] = json!(CHILD);
    deep["description"] = json!("Explore the store");
    write_meta(&rig, LEAD, grandchild, deep);
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW);
    set_mtime(&meta_path(&rig, LEAD, grandchild), NOW);
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 1.0), 2);
    let rows = rig.store.room_agents(Some(&rig.room), NOW + 1.0).unwrap();
    let deep = rows.iter().find(|r| r.key.agent_id == grandchild).unwrap();
    // T6: a depth-2 meta keeps `parentAgentId`; both rows are under the session.
    assert_eq!(deep.parent_agent.as_deref(), Some(CHILD));
    assert_eq!(deep.depth, 2);
    assert_eq!(deep.key.parent_session, LEAD);
    assert_eq!(agents::item_tag(deep)["depth"], json!(2));
    // T6: the parent leaves, so both children read as done.
    rig.store.mark_session_left(LEAD, NOW + 50.0).unwrap();
    let rows = rig.store.room_agents(Some(&rig.room), NOW + 60.0).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.finished_at == Some(NOW + 50.0)));
    // A scan finds no live parent and writes nothing.
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 61.0), 0);
}

#[test]
fn a_sessions_first_child_shows_on_the_next_scan() {
    let rig = rig();
    enroll_lead(&rig);
    // The lead's transcript exists; its `subagents` folder does not yet.
    let project = rig.projects.join("-private-tmp-throwaway-p1");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join(format!("{LEAD}.jsonl")), "{}\n").unwrap();
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW), 0);
    // The first spawn writes the folder and the meta file; the next 2 s tick finds it.
    write_meta(&rig, LEAD, CHILD, opus_meta());
    set_mtime(&meta_path(&rig, LEAD, CHILD), NOW + 1.0);
    assert_eq!(scan(&rig.projects, &rig.store, None, NOW + 2.0), 1);
}

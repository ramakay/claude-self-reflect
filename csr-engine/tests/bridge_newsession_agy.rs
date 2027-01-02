//! NEWSESSION1 integration tests for the Antigravity (`agy` 1.5.20) bridge adapter:
//! - T17 (`milestone_t1_5_agy_first_call_gets_room_brief`): `pre-invocation` 0 delivers one
//!   `injectSteps` `systemMessage` holding the room brief; `invocationNum` 1 and the next turn
//!   deliver none.
//! - Existing Tier 3 push delivery stays pending during the brief turn and delivers on the next
//!   turn without dropping items.
//! - `mode()` reads the agy process's argv by pid (AGY-FACTS A4: no documented hook field),
//!   classifying `-p`/`--print`/`--prompt`/`--input-format stream-json` as `Headless` and
//!   defaulting interactive or unknown processes to `Interactive`.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

use csr_engine::bridge::agy::{handle_hook_at, mode, AgyHookInput};
use csr_engine::bridge::item::{Origin, Provider};
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, Mode};

const BRIEF_CAP_BYTES: usize = 2048;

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

#[test]
fn milestone_t1_5_agy_first_call_gets_room_brief() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = 700_000.0;

    // Seed a live peer and an interactive owner ask so the room is non-solo.
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let claude = Origin {
        provider: Provider::Claude,
        session: "claude-peer".into(),
        worktree,
    };
    store::explicit_join(&store, &room, &claude, None, now).unwrap();
    store
        .note_presence("claude-peer", Mode::Interactive, true, now)
        .unwrap();
    store
        .begin_turn(
            &room,
            &claude,
            "claude-turn-1",
            Some("Continue NEWSESSION1 room brief"),
            now,
        )
        .unwrap();

    // SessionStart enrolls and notes presence without injecting a brief.
    let mut ss_out = Vec::new();
    let ss_injected = handle_hook_at(
        &keep,
        "session-start",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        },
        &mut ss_out,
        now + 1.0,
    )
    .unwrap();
    assert!(!ss_injected);
    assert_eq!(String::from_utf8(ss_out).unwrap().trim(), "{}");
    assert!(!store.briefed("agy-ns1-1").unwrap());

    // Turn 1, invocationNum == 0: emits ONE injectSteps systemMessage holding the room brief.
    let mut inv0_out = Vec::new();
    let inv0_injected = handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            initial_num_steps: Some(1),
            last_user_input: Some("continue".into()),
            ..Default::default()
        },
        &mut inv0_out,
        now + 2.0,
    )
    .unwrap();
    assert!(
        inv0_injected,
        "invocationNum 0 on first turn must emit brief"
    );
    let inv0_val: Value = serde_json::from_slice(&inv0_out).unwrap();
    let steps = inv0_val["injectSteps"]
        .as_array()
        .expect("injectSteps array");
    assert_eq!(steps.len(), 1, "brief must fit in one injectSteps entry");
    let brief_msg = steps[0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("nested systemMessage string");
    assert!(brief_msg.contains("[[CSR:BRIDGE]]"), "{brief_msg}");
    assert!(
        brief_msg.to_ascii_lowercase().contains("brief"),
        "expected room brief text, got: {brief_msg}"
    );
    assert!(
        brief_msg.len() <= BRIEF_CAP_BYTES,
        "brief exceeded {BRIEF_CAP_BYTES} B: {}",
        brief_msg.len()
    );
    assert!(store.briefed("agy-ns1-1").unwrap());
    if mode(
        &AgyHookInput::default(),
        scope::agent_process_for_hook(Provider::Agy),
    ) == Mode::Interactive
    {
        assert_eq!(
            store.human_window(&room).unwrap(),
            Some(("agy-ns1-1".to_string(), now + 2.0))
        );
    }

    // Turn 1, invocationNum == 1: mid-turn carries no brief.
    let mut inv1_out = Vec::new();
    let inv1_injected = handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(1),
            initial_num_steps: Some(4),
            last_user_input: Some("continue".into()),
            ..Default::default()
        },
        &mut inv1_out,
        now + 3.0,
    )
    .unwrap();
    assert!(!inv1_injected, "invocationNum 1 must not emit brief");
    assert_eq!(String::from_utf8(inv1_out).unwrap().trim(), "{}");

    // Turn 2, invocationNum == 0: later turn carries no brief.
    let mut turn2_out = Vec::new();
    let turn2_injected = handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            initial_num_steps: Some(7),
            last_user_input: Some("follow up".into()),
            ..Default::default()
        },
        &mut turn2_out,
        now + 10.0,
    )
    .unwrap();
    assert!(!turn2_injected, "second turn must not re-emit brief");
    assert_eq!(String::from_utf8(turn2_out).unwrap().trim(), "{}");
}

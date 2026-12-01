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
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use csr_engine::bridge::agy::{handle_hook_at, mode, AgyHookInput};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, Mode, PublishRequest};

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

struct ChildGuard(Child);

impl ChildGuard {
    /// Spawn the fixture and wait until its shell runs. On Linux, `spawn` returns once the kernel
    /// has swapped in the new program, which is before it writes the new argv: a probe right
    /// after `spawn` can read an empty `/proc/<pid>/cmdline` and see "unknown". The shell prints
    /// a line only after exec has finished, so the probe reads the real argv.
    fn spawn_with_argv(extra: &[&str]) -> Self {
        use std::io::BufRead;
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo ready; read _dummy", "agy"])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().expect("spawn sh fixture for argv probe");
        let stdout = child.stdout.take().expect("fixture stdout");
        let mut line = String::new();
        std::io::BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read the fixture's ready line");
        assert_eq!(line.trim(), "ready", "fixture shell did not start");
        Self(child)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.stdin.take();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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

#[test]
fn agy_tier3_push_stays_pending_on_brief_turn_and_delivers_on_next_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = 710_000.0;

    // Enroll agy via SessionStart first so the peer's broadcast fans into its inbox.
    let mut ss_out = Vec::new();
    assert!(!handle_hook_at(
        &keep,
        "session-start",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-tier3".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        },
        &mut ss_out,
        now,
    )
    .unwrap());
    assert_eq!(String::from_utf8(ss_out).unwrap().trim(), "{}");

    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let claude = Origin {
        provider: Provider::Claude,
        session: "claude-peer".into(),
        worktree,
    };
    store::explicit_join(&store, &room, &claude, None, now).unwrap();
    store
        .publish(
            PublishRequest {
                room,
                origin: claude,
                kind: ItemKind::Blocker,
                summary: "Pending tier3 broadcast survives brief turn".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "ns1-tier3-bcast".into(),
                caused_by: None,
                observed_at: now + 1.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();

    // Turn 1: room brief wins via deliver_once; pending Tier 3 broadcast stays queued.
    let mut turn1_out = Vec::new();
    assert!(handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-tier3".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            initial_num_steps: Some(1),
            last_user_input: Some("start".into()),
            ..Default::default()
        },
        &mut turn1_out,
        now + 2.0,
    )
    .unwrap());
    let turn1_val: Value = serde_json::from_slice(&turn1_out).unwrap();
    let turn1_steps = turn1_val["injectSteps"].as_array().unwrap();
    assert_eq!(turn1_steps.len(), 1);
    let turn1_msg = turn1_steps[0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(turn1_msg.to_ascii_lowercase().contains("brief"));
    assert!(!turn1_msg.contains("Pending tier3 broadcast survives brief turn"));

    // Turn 2: already briefed -> existing Tier 3 push delivers the pending broadcast.
    let mut turn2_out = Vec::new();
    assert!(handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-ns1-tier3".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            initial_num_steps: Some(4),
            last_user_input: Some("next".into()),
            ..Default::default()
        },
        &mut turn2_out,
        now + 5.0,
    )
    .unwrap());
    let turn2_val: Value = serde_json::from_slice(&turn2_out).unwrap();
    let turn2_steps = turn2_val["injectSteps"].as_array().unwrap();
    assert_eq!(turn2_steps.len(), 1);
    let turn2_msg = turn2_steps[0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(turn2_msg.contains("Pending tier3 broadcast survives brief turn"));
    assert!(turn2_msg.contains("[[CSR:BRIDGE]]"));
}

#[test]
fn agy_mode_detects_headless_from_process_argv_and_defaults_unknown_to_interactive() {
    let input = AgyHookInput::default();

    // Unknown / missing / invalid PIDs default to Interactive.
    assert_eq!(mode(&input, None), Mode::Interactive);
    assert_eq!(mode(&input, Some((u32::MAX, 1))), Mode::Interactive);

    let headless_cases: &[&[&str]] = &[
        &["-p", "Reply OK"],
        &["--print", "Reply OK"],
        &["--print=Reply OK"],
        &["--prompt", "Reply OK"],
        &["--input-format", "stream-json"],
        &["--input-format=stream-json"],
    ];
    for args in headless_cases {
        let child = ChildGuard::spawn_with_argv(args);
        let info = scope::proc_info(child.pid()).expect("proc_info for live test child");
        assert_eq!(
            mode(&input, Some((info.pid, info.started_at_us))),
            Mode::Headless,
            "expected Headless for argv {args:?}"
        );
        // Mismatched start time (PID reuse guard) falls back to Interactive.
        assert_eq!(
            mode(&input, Some((info.pid, info.started_at_us + 1))),
            Mode::Interactive,
            "mismatched start time must fall back to Interactive"
        );
    }

    let interactive_cases: &[&[&str]] = &[
        &[],
        &["--model", "neon"],
        &["--conversation", "conv-123"],
        &["--prompt-interactive", "check -p flag"],
    ];
    for args in interactive_cases {
        let child = ChildGuard::spawn_with_argv(args);
        let info = scope::proc_info(child.pid()).expect("proc_info for live test child");
        assert_eq!(
            mode(&input, Some((info.pid, info.started_at_us))),
            Mode::Interactive,
            "expected Interactive for argv {args:?}"
        );
    }
}

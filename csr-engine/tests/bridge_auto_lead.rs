use csr_engine::bridge::{
    item::{Origin, Provider},
    scope, store,
};
use serde_json::json;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn observer_cannot_launch_or_install_but_can_read_bridge_ps() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    let keep = home.path().join(".claude-self-reflect/csr-companion");
    scope::set_enabled(&keep, true, "fixture", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let db = store::BridgeStore::open(&store::default_path(&keep)).unwrap();
    let old = Origin {
        provider: Provider::Claude,
        session: uuid::Uuid::new_v4().to_string(),
        worktree: worktree.clone(),
    };
    let new = Origin {
        provider: Provider::Codex,
        session: uuid::Uuid::new_v4().to_string(),
        worktree,
    };
    let me = scope::proc_info(std::process::id()).unwrap();
    let now = store::now_secs();
    store::explicit_join(&db, &room, &old, Some((me.pid, me.started_at_us)), now).unwrap();
    store::explicit_join(&db, &room, &new, None, now).unwrap();
    let records = keep.join("bridge-leads");
    fs::create_dir(&records).unwrap();
    fs::write(records.join(blake3::hash(room.as_bytes()).to_hex().as_str()), json!({
        "lead": new,
        "info": {"origin": new, "harness":"Codex", "model":"gpt-6-sol", "role":"lead", "label":"Codex (gpt-6-sol)"},
        "observers": {(old.session.clone()): {"origin": old, "harness":"Claude Code", "model":"Opus", "role":"observer", "label":"Claude Code (Opus)"}},
        "since": now, "ended": false, "handoff": "Fixture handoff", "pending": false,
        "closing_note": "", "launchers": {}
    }).to_string()).unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .env("HOME", home.path())
            .env("CODEX_HOME", home.path().join(".codex"))
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CSR_NO_BRIDGE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .current_dir(&repo)
            .args(["companion", "bridge"])
            .args(args)
            .output()
            .unwrap()
    };
    for command in [
        &["run", "fixture", "--brief", "unused", "--worktree", "."][..],
        &["recipe", "install-csr-engine", "--dry-run"][..],
    ] {
        let refused = invoke(command);
        assert!(!refused.status.success());
        let stderr = String::from_utf8(refused.stderr).unwrap();
        assert_eq!(
            stderr.trim(),
            "companion: Codex (gpt-6-sol) is the room lead."
        );
    }
    let ps = invoke(&["ps", "--json"]);
    assert!(
        ps.status.success(),
        "{}",
        String::from_utf8_lossy(&ps.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&ps.stdout).unwrap(),
        json!([])
    );
}

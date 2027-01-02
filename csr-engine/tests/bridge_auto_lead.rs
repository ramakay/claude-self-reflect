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
fn term_fence_refuses_stale_csr_lead_term_and_status_prints_lead_and_seat() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    let keep = home.path().join(".claude-self-reflect/csr-companion");
    scope::set_enabled(&keep, true, "fixture", &[Provider::Claude, Provider::Agy]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let db = store::BridgeStore::open(&store::default_path(&keep)).unwrap();
    let me = scope::proc_info(std::process::id()).unwrap();
    let now = store::now_secs();
    let lead = Origin {
        provider: Provider::Agy,
        session: "seat-conv-8".into(),
        worktree,
    };
    store::explicit_join(&db, &room, &lead, Some((me.pid, me.started_at_us)), now).unwrap();
    let records = keep.join("bridge-leads");
    fs::create_dir_all(&records).unwrap();
    fs::write(
        records.join(blake3::hash(room.as_bytes()).to_hex().as_str()),
        json!({
            "lead": lead,
            "info": {"origin": lead, "harness":"AGY", "model":"gemini-pro-orchestrator-neon", "role":"lead", "label":"AGY (Orchestrator)"},
            "since": now, "ended": false, "handoff": "Term 8 handoff", "pending": false,
            "closing_note": "", "launchers": {}, "term": 8, "mode": "headless",
            "election": {"at": now, "reason": "weekly quota 94.7% to 52.0%"}
        })
        .to_string(),
    )
    .unwrap();
    let seats = keep.join("bridge-seats");
    fs::create_dir_all(&seats).unwrap();
    fs::write(
        seats.join(format!("{}.json", blake3::hash(room.as_bytes()).to_hex())),
        json!({
            "run": "run-seat-8",
            "lane": "neon-lead",
            "conversation": "seat-conv-8",
            "term": 8,
            "last_wake": now - 30.0,
            "wakes": [now - 30.0],
            "failures": 0,
            "paused": false
        })
        .to_string(),
    )
    .unwrap();

    // Stale CSR_LEAD_TERM=7 is refused at term 8.
    let refused = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env("HOME", home.path())
        .env("CSR_BRIDGE_SEAT", "run-seat-8")
        .env("CSR_LEAD_TERM", "7")
        .env_remove("CSR_BRIDGE_RUN")
        .env_remove("CSR_NO_BRIDGE")
        .current_dir(&repo)
        .args([
            "companion",
            "bridge",
            "run",
            "fixture",
            "--brief",
            "unused",
            "--worktree",
            ".",
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(stderr.contains("This turn belongs to lead term 7. The room is at term 8."));

    // `bridge status` prints lead term, election reason, and seat summary.
    let status = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env("HOME", home.path())
        .env_remove("CSR_BRIDGE_RUN")
        .env_remove("CSR_NO_BRIDGE")
        .current_dir(&repo)
        .args(["companion", "bridge", "status"])
        .output()
        .unwrap();
    assert!(status.status.success());
    let stdout = String::from_utf8(status.stdout).unwrap();
    assert!(stdout.contains("term 8"));
    assert!(stdout.contains("weekly quota 94.7% to 52.0%"));
    assert!(stdout.contains("lead seat: neon-lead"));
    assert!(stdout.contains("1 wake(s) in last hour"));

    let status_json = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env("HOME", home.path())
        .env_remove("CSR_BRIDGE_RUN")
        .env_remove("CSR_NO_BRIDGE")
        .current_dir(&repo)
        .args(["companion", "bridge", "status", "--json"])
        .output()
        .unwrap();
    assert!(status_json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&status_json.stdout).unwrap();
    assert_eq!(parsed["lead"]["term"], 8);
    assert_eq!(parsed["seat"]["lane"], "neon-lead");
    assert_eq!(parsed["seat"]["wakes_last_hour"], 1);
}

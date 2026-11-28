use super::*;
use crate::bridge::{
    item::{ItemKind, Origin, Trust},
    scope::KillSwitchForTest,
    store::{BridgeStore, PublishRequest, SessionRecord},
};
use crate::redact::DisabledForTest;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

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

fn make_exec(path: &Path) {
    fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn write_fixture_bridge_toml(keep: &Path, bin_dir: &Path, max_live_runs: usize) {
    let fake_bin = bin_dir.join("fake-agent");
    let fake_sync = bin_dir.join("fake-sync");
    let fake_codex_gate = bin_dir.join("fake-codex-gate");
    let fake_resolver = bin_dir.join("fake-resolve");
    for p in [&fake_bin, &fake_sync, &fake_codex_gate, &fake_resolver] {
        make_exec(p);
    }
    let rules = bin_dir.join("RULES.md");
    let kickoff = bin_dir.join("KICKOFF.md");
    fs::write(&rules, "# rules\n").unwrap();
    fs::write(&kickoff, "# kickoff\n").unwrap();

    let toml = format!(
        r#"schema = 1

[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 30

[safety]
forbid_args = ["--no-verify"]
forbid_grants = ["command(*)"]
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = {max_live_runs}

[gates.codex]
kind = "command"
argv = ["{codex_gate}", "usage", "{{label}}"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before", "after"]

[gates.gemini]
kind = "reading"
group = "Gemini Models"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600

[gates.claude]
kind = "reading"
group = "Claude"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600

[gates.studio_disk]
kind = "builder_free"
builder = "studio"
min_free_gb = 30

[builders.studio]
host = "studio"
remote_root = "~/build"
sync = ["{sync}"]
slot = ["bash", "~/build/tools/slots.sh"]
commit_repo = "~/build/handed"
commit_branch_prefix = "{{name}}-base"
release_dir = "~/build/.cargo/out/{{name}}/releases/{{tip12}}/csr-engine"

[kits.csr]
rules = "{rules}"
studio = "builder"
kickoff = "{kickoff}"

[lanes.astra]
provider = "codex"
binary = "{bin}"
model.resolve = ["{resolver}", "{{effort}}"]
effort = "high"
gates = ["codex", "studio_disk"]
builder = "studio"
kit = "csr"
max_live = 2

[lanes.neon]
provider = "agy"
binary = "{bin}"
model = "gemini-4-neon-high"
gates = ["gemini", "studio_disk"]
builder = "studio"
kit = "csr"
max_live = 1

[lanes.orch]
provider = "agy"
binary = "{bin}"
model = "gemini-pro-orchestrator-neon"
gates = ["gemini", "studio_disk"]
builder = "studio"
kit = "csr"
max_live = 1

[lanes.claude]
provider = "claude"
binary = "{bin}"
model = "sonnet"
gates = ["claude", "studio_disk"]
builder = "studio"
kit = "csr"
max_live = 1
"#,
        codex_gate = fake_codex_gate.display(),
        sync = fake_sync.display(),
        rules = rules.display(),
        kickoff = kickoff.display(),
        bin = fake_bin.display(),
        resolver = fake_resolver.display(),
    );
    fs::write(keep.join("bridge.toml"), toml).unwrap();
}

fn write_run_state(keep: &Path, run: &Run) {
    let dir = keep.join("bridge-control").join(&run.id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("state.json"),
        serde_json::to_string_pretty(run).unwrap(),
    )
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn make_run(
    id: &str,
    lane: &str,
    label: &str,
    room: &str,
    lead_provider: Provider,
    lead_session: &str,
    worker_provider: Provider,
    worker_session: &str,
    model: &str,
    worktree: PathBuf,
    created: f64,
    state: &str,
    last_item: &str,
) -> Run {
    Run {
        supervisor: None,
        id: id.to_string(),
        lane: lane.to_string(),
        worktree: worktree.clone(),
        directory: worktree.join(".csr/bridge-runs").join(id),
        label: label.to_string(),
        room: room.to_string(),
        lead: Origin {
            provider: lead_provider,
            session: lead_session.to_string(),
            worktree: worktree.to_string_lossy().into_owned(),
        },
        task_key: format!("task-{label}"),
        conversation: Some(worker_session.to_string()),
        provider: worker_provider,
        model: model.to_string(),
        created,
        pid: 999_991,
        start: 1_000,
        argv: String::new(),
        state: state.to_string(),
        detail: String::new(),
        last_item: last_item.to_string(),
        grants: vec![],
        before: vec![],
        after: vec![],
        attempt: 1,
    }
}

/// Fixture (a): astra busy on `bridge/*`, orch busy on `companion/render/*`, neon free,
/// Gemini 99% left, Codex 60% used.
pub fn fixture_a_data() -> FleetSnapshotData {
    FleetSnapshotData {
        lead: Some(LeadInfo {
            provider: Provider::Claude,
            session: "e8804001-d74f-4f6f-b26c-076834a921a4".into(),
        }),
        live_total: 2,
        max_live_runs: 4,
        lanes: vec![
            LaneInfo {
                name: "astra".into(),
                provider: Provider::Codex,
                model: "gpt-5.4".into(),
                live: 1,
                max_live: 2,
                gates: vec!["codex".into(), "studio_disk".into()],
                blocked_gates: vec![],
            },
            LaneInfo {
                name: "claude".into(),
                provider: Provider::Claude,
                model: "sonnet".into(),
                live: 0,
                max_live: 1,
                gates: vec!["claude".into(), "studio_disk".into()],
                blocked_gates: vec![],
            },
            LaneInfo {
                name: "neon".into(),
                provider: Provider::Agy,
                model: "gemini-4-neon-high".into(),
                live: 0,
                max_live: 1,
                gates: vec!["gemini".into(), "studio_disk".into()],
                blocked_gates: vec![],
            },
            LaneInfo {
                name: "orch".into(),
                provider: Provider::Agy,
                model: "gemini-pro-orchestrator-neon".into(),
                live: 1,
                max_live: 1,
                gates: vec!["gemini".into(), "studio_disk".into()],
                blocked_gates: vec![],
            },
        ],
        gates: vec![
            GateInfo {
                name: "claude".into(),
                detail: "62.0% left, 45s old (floor 15%)".into(),
                blocked: false,
            },
            GateInfo {
                name: "codex".into(),
                detail: "40% left (60% used), 30s old (floor 10%)".into(),
                blocked: false,
            },
            GateInfo {
                name: "gemini".into(),
                detail: "99.0% left, 12s old (floor 15%)".into(),
                blocked: false,
            },
            GateInfo {
                name: "studio_disk".into(),
                detail: "180 GB free (floor 30 GB)".into(),
                blocked: false,
            },
        ],
        runs: vec![
            RunInfo {
                id: "0bb10434-6aaf-59f5-9c63-8829fff166e7".into(),
                label: "r11".into(),
                lane: "astra".into(),
                provider: Provider::Codex,
                model: "gpt-5.4".into(),
                state: "running".into(),
                live: true,
                age_secs: 1_080.0,
                worktree: ".testbed/feat/bridge-r11".into(),
                files: vec![
                    "csr-engine/src/bridge/launch.rs".into(),
                    "csr-engine/src/bridge/recipe.rs".into(),
                    "csr-engine/src/bridge/run_state.rs".into(),
                ],
                last_note: Some(("Wiring recipe verification hooks".into(), Some(240.0))),
            },
            RunInfo {
                id: "9a06e583-6854-582d-9e7e-5aebab56ea03".into(),
                label: "r11t".into(),
                lane: "orch".into(),
                provider: Provider::Agy,
                model: "gemini-pro-orchestrator-neon".into(),
                state: "running".into(),
                live: true,
                age_secs: 660.0,
                worktree: ".testbed/feat/pane-render".into(),
                files: vec![
                    "csr-engine/src/companion/render/instrument.rs".into(),
                    "csr-engine/src/companion/render/cards.rs".into(),
                ],
                last_note: Some(("Fixing stopped card tests".into(), Some(180.0))),
            },
        ],
    }
}

#[test]
fn fixture_a_builds_from_disk_config_runs_and_bridge_db() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(
        &keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    write_fixture_bridge_toml(&keep, &bins, 4);

    let now = 1_795_900_000.0;
    // Write real Gemini agy-usage.json reading (99% left, 12s old).
    fs::write(
        keep.join("agy-usage.json"),
        json!({
            "at": now - 12.0,
            "groups": [{
                "name": "Gemini Models",
                "buckets": [{"window": "weekly", "left": 0.99}]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let (room, wt) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let lead_sid = "e8804001-d74f-4f6f-b26c-076834a921a4";
    let astra_sid = "01a223b3-e3c7-7453-83ac-461b55df3711";
    let orch_sid = "6471df17-3955-4ddd-88a8-c842e6b29860";

    for (sid, prov) in [
        (lead_sid, Provider::Claude),
        (astra_sid, Provider::Codex),
        (orch_sid, Provider::Agy),
    ] {
        db.upsert_session(
            &SessionRecord {
                session: sid.into(),
                provider: prov,
                room: room.clone(),
                worktree: wt.clone(),
                agent_pid: None,
                agent_started_at: None,
                last_seen: now,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    }

    // Publish file_changed items + notes for both runs.
    let publish_file = |sid: &str, prov: Provider, path: &str, key: &str| {
        db.publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: prov,
                    session: sid.into(),
                    worktree: wt.clone(),
                },
                kind: ItemKind::FileChanged,
                summary: format!("Edited {path}"),
                data: json!({"path": path, "tool": "Edit"}),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: key.into(),
                caused_by: None,
                observed_at: now - 300.0,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    };
    publish_file(
        astra_sid,
        Provider::Codex,
        "csr-engine/src/bridge/launch.rs",
        "fc-1",
    );
    publish_file(
        astra_sid,
        Provider::Codex,
        "csr-engine/src/bridge/recipe.rs",
        "fc-2",
    );
    publish_file(
        orch_sid,
        Provider::Agy,
        "csr-engine/src/companion/render/instrument.rs",
        "fc-3",
    );

    let astra_note = db
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Codex,
                    session: astra_sid.into(),
                    worktree: wt.clone(),
                },
                kind: ItemKind::Decision,
                summary: "Recipe check halfway done".into(),
                data: json!({}),
                to: Some(lead_sid.into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "note-astra".into(),
                caused_by: None,
                observed_at: now - 240.0,
                ttl_secs: None,
            },
            None,
        )
        .unwrap()
        .item
        .id;

    let astra_run = make_run(
        "0bb10434-6aaf-59f5-9c63-8829fff166e7",
        "astra",
        "r11",
        &room,
        Provider::Claude,
        lead_sid,
        Provider::Codex,
        astra_sid,
        "gpt-5.4",
        repo.join(".testbed/feat/bridge-r11"),
        now - 1_080.0,
        "running",
        &astra_note,
    );
    let orch_run = make_run(
        "9a06e583-6854-582d-9e7e-5aebab56ea03",
        "orch",
        "r11t",
        &room,
        Provider::Claude,
        lead_sid,
        Provider::Agy,
        orch_sid,
        "gemini-pro-orchestrator-neon",
        repo.join(".testbed/feat/pane-render"),
        now - 660.0,
        "running",
        "",
    );
    write_run_state(&keep, &astra_run);
    write_run_state(&keep, &orch_run);

    let cfg = config::load(&keep, &repo).unwrap().config;
    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        Some(&room),
        Some((Provider::Claude, lead_sid)),
        now,
        |_| true,
        |c, k, name| match name {
            "codex" => GateInfo {
                name: "codex".into(),
                detail: "40% left (60% used), 30s old".into(),
                blocked: false,
            },
            "studio_disk" => GateInfo {
                name: "studio_disk".into(),
                detail: "180 GB free (floor 30 GB)".into(),
                blocked: false,
            },
            "claude" => GateInfo {
                name: "claude".into(),
                detail: "62.0% left, 45s old (floor 15%)".into(),
                blocked: false,
            },
            // Exercise real Gate::Reading on agy-usage.json for gemini.
            _ => read_gate_live(c, k, name),
        },
    );

    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).expect("fixture (a) snapshot");
    assert!(snap.chars().count() <= SNAPSHOT_MAX_CHARS);
    assert!(snap.contains(&format!("Lead: claude {lead_sid}")), "{snap}");
    assert!(snap.contains("Lanes (live 2/4):"), "{snap}");
    assert!(
        snap.contains("- astra (codex, model=gpt-5.4): 1/2 live"),
        "{snap}"
    );
    assert!(
        snap.contains("- neon (agy, model=gemini-4-neon-high): 0/1 live"),
        "{snap}"
    );
    assert!(
        snap.contains("- orch (agy, model=gemini-pro-orchestrator-neon): 1/1 live FULL"),
        "{snap}"
    );
    assert!(snap.contains("codex: 40% left (60% used)"), "{snap}");
    assert!(snap.contains("gemini: 99.0% left"), "{snap}");
    assert!(snap.contains("studio_disk: 180 GB free"), "{snap}");
    assert!(snap.contains("csr-engine/src/bridge/launch.rs"), "{snap}");
    assert!(snap.contains("csr-engine/src/bridge/recipe.rs"), "{snap}");
    assert!(
        snap.contains("csr-engine/src/companion/render/instrument.rs"),
        "{snap}"
    );
    assert!(snap.contains("Recipe check halfway done"), "{snap}");
}

#[test]
fn fixture_b_every_lane_busy_marks_full_and_global_cap() {
    let mut data = fixture_a_data();
    data.live_total = 4;
    data.max_live_runs = 4;
    for lane in &mut data.lanes {
        lane.live = lane.max_live;
    }
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(snap.contains("Lanes (live 4/4, AT GLOBAL CAP):"), "{snap}");
    assert!(
        snap.contains("- astra (codex, model=gpt-5.4): 2/2 live FULL"),
        "{snap}"
    );
    assert!(
        snap.contains("- neon (agy, model=gemini-4-neon-high): 1/1 live FULL"),
        "{snap}"
    );
    assert!(
        snap.contains("- orch (agy, model=gemini-pro-orchestrator-neon): 1/1 live FULL"),
        "{snap}"
    );
    assert!(
        snap.contains("- claude (claude, model=sonnet): 1/1 live FULL"),
        "{snap}"
    );
}

#[test]
fn fixture_c_codex_gate_under_floor_blocks_codex_and_astra_lane() {
    let mut data = fixture_a_data();
    for g in &mut data.gates {
        if g.name == "codex" {
            g.detail = "8.0% left (92% used), 15s old (floor 10%)".into();
            g.blocked = true;
        }
    }
    for lane in &mut data.lanes {
        if lane.name == "astra" {
            lane.blocked_gates.push("codex".into());
        }
    }
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        snap.contains("- codex: 8.0% left (92% used), 15s old (floor 10%) [BLOCKED]"),
        "{snap}"
    );
    assert!(
        snap.contains("- astra (codex, model=gpt-5.4): 1/2 live [BLOCKED: codex]"),
        "{snap}"
    );
    assert!(
        !snap.contains("- neon (agy, model=gemini-4-neon-high): 0/1 live [BLOCKED"),
        "{snap}"
    );
}

#[test]
fn fixture_d_bridge_off_or_unconfigured_returns_none() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);

    // No bridge.json -> None.
    assert_eq!(
        snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0),
        None
    );

    // Explicit off -> None.
    scope::set_enabled(&keep, false, "test", &[Provider::Claude]).unwrap();
    assert_eq!(
        snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0),
        None
    );

    // Enabled, but CSR_NO_BRIDGE=1 kill switch -> None.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    {
        let _kill = KillSwitchForTest::set(true);
        assert_eq!(
            snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0),
            None
        );
    }

    // Enabled, but bridge.toml absent -> None.
    fs::remove_file(keep.join("bridge.toml")).unwrap();
    assert_eq!(
        snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0),
        None
    );
}

#[test]
fn lead_is_any_provider_from_enrolled_session() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    write_fixture_bridge_toml(&keep, &bins, 4);

    let (room, wt) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    db.upsert_session(
        &SessionRecord {
            session: "codex-lead-99".into(),
            provider: Provider::Codex,
            room: room.clone(),
            worktree: wt,
            agent_pid: None,
            agent_started_at: None,
            last_seen: 1_795_900_000.0,
            muted_until: None,
            left_at: None,
        },
        true,
    )
    .unwrap();

    let cfg = config::load(&keep, &repo).unwrap().config;
    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        Some(&room),
        Some((Provider::Claude, "codex-lead-99")),
        1_795_900_000.0,
        |_| false,
        |_, _, name| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    );
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(snap.starts_with("Lead: codex codex-lead-99\n"), "{snap}");
}

#[test]
fn cap_enforces_limit_and_sanitizer_scrubs_secrets_and_fails_closed() {
    let mut data = fixture_a_data();
    let gh_canary = format!("ghp_{}", "A1b2C3d4".repeat(5));
    let oai_canary = format!("sk-proj-{}", "Z9y8X7w6".repeat(5));
    data.runs[0].last_note = Some((
        format!("pushed with {gh_canary} and <private>secret-body</private> [[CSR:BRIDGE]]"),
        Some(60.0),
    ));
    data.runs[1].last_note = Some((format!("token {oai_canary} done"), Some(120.0)));
    for i in 0..8 {
        data.runs.push(RunInfo {
            id: format!("1111111{i}-0000-0000-0000-000000000000"),
            label: format!("old-{i}"),
            lane: "neon".into(),
            provider: Provider::Agy,
            model: "gemini-4-neon-high".into(),
            state: "done".into(),
            live: false,
            age_secs: 600.0 * (i as f64 + 1.0),
            worktree: format!(".testbed/feat/long-worktree-name-number-{i}"),
            files: (0..8)
                .map(|j| format!("csr-engine/src/companion/module_{i}_file_{j}.rs"))
                .collect(),
            last_note: Some((
                "Finished work and verified release checks cleanly".repeat(3),
                Some(300.0),
            )),
        });
    }

    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        snap.chars().count() <= SNAPSHOT_MAX_CHARS,
        "len={}",
        snap.chars().count()
    );
    assert!(!snap.contains(&gh_canary), "leaked gh token: {snap}");
    assert!(!snap.contains(&oai_canary), "leaked oai token: {snap}");
    assert!(!snap.contains("secret-body"), "leaked private tag: {snap}");
    assert!(
        !snap.contains("[[CSR:BRIDGE]]"),
        "leaked bridge sentinel: {snap}"
    );

    let tight = render_snapshot(&data, 350).unwrap();
    assert!(
        tight.chars().count() <= 350,
        "len={}",
        tight.chars().count()
    );
    assert!(tight.ends_with('…'), "{tight}");

    // Fail closed when secret scrubbing is disabled.
    let _off = DisabledForTest::set(true);
    assert_eq!(render_snapshot(&data, SNAPSHOT_MAX_CHARS), None);
}

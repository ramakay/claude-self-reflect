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
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: last_item.to_string(),
        grants: vec![],
        before: vec![],
        after: vec![],
        window: None,
        attempt: 1,
        seat: false,
        lead_term: 0,
        unguarded: false,
        guard_incident: None,
        budget: None,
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
        routing_lines: vec![],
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

    let now = store::now_secs();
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
        &room,
        Some((Provider::Claude, lead_sid)),
        now,
        |_| true,
        |c, k, name, runs| match name {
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
            _ => read_gate_readonly(c, k, name, runs),
        },
    )
    .expect("fixture (a) data");

    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).expect("fixture (a) snapshot");
    assert!(snap.chars().count() <= SNAPSHOT_MAX_CHARS);
    assert!(
        snap.contains(&format!("Lead: claude {lead_sid}")),
        "missing Claude lead"
    );
    assert!(
        snap.contains("Lanes (live 2/4):"),
        "incorrect live lane count"
    );
    assert!(
        snap.contains("- astra (codex, model=gpt-5.4): 1/2 live"),
        "incorrect astra lane state"
    );
    assert!(
        snap.contains("- neon (agy, model=gemini-4-neon-high): 0/1 live"),
        "incorrect neon lane state"
    );
    assert!(
        snap.contains("- orch (agy, model=gemini-pro-orchestrator-neon): 1/1 live FULL"),
        "orch lane should be full"
    );
    assert!(
        snap.contains("codex: 40% left (60% used)"),
        "missing Codex usage"
    );
    assert!(snap.contains("gemini: 99.0% left"), "missing Gemini usage");
    assert!(
        snap.contains("studio_disk: 180 GB free"),
        "missing Studio disk reading"
    );
    assert!(
        snap.contains("csr-engine/src/bridge/launch.rs"),
        "missing launch path"
    );
    assert!(
        snap.contains("csr-engine/src/bridge/recipe.rs"),
        "missing recipe path"
    );
    assert!(
        snap.contains("csr-engine/src/companion/render/instrument.rs"),
        "missing instrument path"
    );
    assert!(
        snap.contains("Recipe check halfway done"),
        "missing recipe progress"
    );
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
    assert!(
        snap.contains("Lanes (live 4/4, AT GLOBAL CAP):"),
        "missing global cap"
    );
    assert!(
        snap.contains("- astra (codex, model=gpt-5.4): 2/2 live FULL"),
        "astra lane should be full"
    );
    assert!(
        snap.contains("- neon (agy, model=gemini-4-neon-high): 1/1 live FULL"),
        "neon lane should be full"
    );
    assert!(
        snap.contains("- orch (agy, model=gemini-pro-orchestrator-neon): 1/1 live FULL"),
        "orch lane should be full"
    );
    assert!(
        snap.contains("- claude (claude, model=sonnet): 1/1 live FULL"),
        "Claude lane should be full"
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
        "Codex gate should be blocked"
    );
    assert!(
        snap.contains("- astra (codex, model=gpt-5.4): 1/2 live [BLOCKED: codex]"),
        "astra lane should be blocked by the Codex gate"
    );
    assert!(
        !snap.contains("- neon (agy, model=gemini-4-neon-high): 0/1 live [BLOCKED"),
        "neon lane should remain available"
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
    assert!(
        snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0).is_none(),
        "unavailable bridge must withhold the snapshot"
    );

    // Explicit off -> None.
    scope::set_enabled(&keep, false, "test", &[Provider::Claude]).unwrap();
    assert!(
        snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0).is_none(),
        "disabled bridge must withhold the snapshot"
    );

    // Enabled, but CSR_NO_BRIDGE=1 kill switch -> None.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    {
        let _kill = KillSwitchForTest::set(true);
        assert!(
            snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0)
                .is_none(),
            "bridge kill switch must withhold the snapshot"
        );
    }

    // Enabled, but bridge.toml absent -> None.
    fs::remove_file(keep.join("bridge.toml")).unwrap();
    assert!(
        snapshot_for_session(&keep, &repo, "sess-1", Provider::Claude, 1_795_900_000.0).is_none(),
        "missing bridge config must withhold the snapshot"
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
        &room,
        Some((Provider::Claude, "codex-lead-99")),
        1_795_900_000.0,
        |_| false,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .expect("lead data");
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        snap.starts_with("Lead: codex codex-lead-99\n"),
        "missing Codex lead"
    );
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
    assert!(
        !snap.contains(&gh_canary),
        "snapshot exposed a GitHub token"
    );
    assert!(
        !snap.contains(&oai_canary),
        "snapshot exposed an OpenAI token"
    );
    assert!(
        !snap.contains("secret-body"),
        "snapshot exposed private content"
    );
    assert!(
        !snap.contains("[[CSR:BRIDGE]]"),
        "snapshot exposed a bridge sentinel"
    );

    let tight = render_snapshot(&data, 350).unwrap();
    assert!(
        tight.chars().count() <= 350,
        "len={}",
        tight.chars().count()
    );
    assert!(tight.ends_with('…'), "missing snapshot truncation marker");

    // Fail closed when secret scrubbing is disabled.
    let _off = DisabledForTest::set(true);
    assert!(
        render_snapshot(&data, SNAPSHOT_MAX_CHARS).is_none(),
        "snapshot must be withheld when scrubbing is disabled"
    );
}

#[test]
fn scrub_runs_before_note_and_gate_truncation() {
    let mut data = fixture_a_data();
    let long_private_note = format!("<private>payroll-pin-4821{}</private>", "x".repeat(80));
    let long_private_gate = format!("<private>gate-secret-9911{}</private>", "y".repeat(120));
    data.runs[0].last_note = Some((long_private_note, Some(60.0)));
    data.gates[0].detail = long_private_gate;

    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).expect("rendered snapshot");
    assert!(
        !snap.contains("payroll-pin-4821"),
        "truncation exposed private note content"
    );
    assert!(
        !snap.contains("gate-secret-9911"),
        "truncation exposed private gate content"
    );
}

#[test]
fn load_data_with_scrubs_and_fails_closed_before_returning() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let now = 1_795_900_000.0;
    let mut run = make_run(
        "11111111-1111-4111-8111-111111111111",
        "astra",
        "r-priv",
        &room,
        Provider::Claude,
        "lead-1",
        Provider::Codex,
        "worker-1",
        "gpt-5.4",
        repo.clone(),
        now - 120.0,
        "running",
        "",
    );
    run.detail = "<private>payroll-pin-4821</private>".into();
    write_run_state(&keep, &run);

    let cfg = config::load(&keep, &repo).unwrap().config;
    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-1")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok <private>gate-hidden-77</private>".into(),
            blocked: false,
        },
    )
    .expect("scrubbed data");
    assert_eq!(data.runs.len(), 1);
    let note_text = data.runs[0]
        .last_note
        .as_ref()
        .map(|(t, _)| t.as_str())
        .unwrap_or("");
    assert!(
        !note_text.contains("payroll-pin-4821"),
        "public load_data_with exposed a private note"
    );
    for g in &data.gates {
        assert!(
            !g.detail.contains("gate-hidden-77"),
            "public load_data_with exposed private gate text"
        );
    }

    let _off = DisabledForTest::set(true);
    let blocked = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-1")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    );
    assert!(
        blocked.is_none(),
        "load_data_with must fail closed when scrubbing is disabled"
    );
}

#[test]
fn last_note_enforces_recipient_visibility_on_primary_and_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, wt) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let now = 1_795_900_000.0;
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    for (sid, prov) in [
        ("lead-A", Provider::Claude),
        ("lead-B", Provider::Claude),
        ("worker-W", Provider::Codex),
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

    // Fallback item addressed only to lead-A.
    db.publish(
        PublishRequest {
            room: room.clone(),
            origin: Origin {
                provider: Provider::Codex,
                session: "worker-W".into(),
                worktree: wt.clone(),
            },
            kind: ItemKind::Decision,
            summary: "Private fallback decision for A".into(),
            data: json!({}),
            to: Some("lead-A".into()),
            body: None,
            enforce_body_cap: false,
            trust: Trust::AgentReported,
            event_key: "fallback-a".into(),
            caused_by: None,
            observed_at: now - 120.0,
            ttl_secs: None,
        },
        None,
    )
    .unwrap();

    // Primary last_item addressed only to lead-A.
    let answer_id = db
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Codex,
                    session: "worker-W".into(),
                    worktree: wt.clone(),
                },
                kind: ItemKind::Answer,
                summary: "Private answer for lead A".into(),
                data: json!({}),
                to: Some("lead-A".into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "answer-a".into(),
                caused_by: None,
                observed_at: now - 60.0,
                ttl_secs: None,
            },
            None,
        )
        .unwrap()
        .item
        .id;

    let run = make_run(
        "22222222-2222-4222-8222-222222222222",
        "astra",
        "r-vis",
        &room,
        Provider::Claude,
        "lead-A",
        Provider::Codex,
        "worker-W",
        "gpt-5.4",
        repo.clone(),
        now - 300.0,
        "running",
        &answer_id,
    );
    write_run_state(&keep, &run);
    let cfg = config::load(&keep, &repo).unwrap().config;

    let load_for = |viewer: &str| {
        load_data_with(
            &keep,
            &repo,
            &cfg,
            &room,
            Some((Provider::Claude, viewer)),
            now,
            |_| true,
            |_, _, name, _| GateInfo {
                name: name.into(),
                detail: "ok".into(),
                blocked: false,
            },
        )
        .unwrap()
    };

    // Lead A (recipient) and worker W (author) see the addressed answer.
    let for_a = load_for("lead-A");
    assert!(
        for_a.runs[0].last_note.as_ref().map(|(s, _)| s.as_str())
            == Some("Private answer for lead A"),
        "addressed note missing for its recipient"
    );
    let for_w = load_for("worker-W");
    assert!(
        for_w.runs[0].last_note.as_ref().map(|(s, _)| s.as_str())
            == Some("Private answer for lead A"),
        "addressed note missing for its author"
    );

    // Session B must see NEITHER the addressed last_item NOR the addressed fallback item.
    let for_b = load_for("lead-B");
    assert!(
        for_b.runs[0].last_note.is_none(),
        "unaddressed viewer saw a private note"
    );

    // Room-wide item (`to: None`) is visible to session B via fallback while lead A's
    // addressed `last_item` remains visible only to A.
    db.publish(
        PublishRequest {
            room: room.clone(),
            origin: Origin {
                provider: Provider::Codex,
                session: "worker-W".into(),
                worktree: wt,
            },
            kind: ItemKind::Decision,
            summary: "Room-wide milestone reached".into(),
            data: json!({}),
            to: None,
            body: None,
            enforce_body_cap: false,
            trust: Trust::AgentReported,
            event_key: "room-wide-1".into(),
            caused_by: None,
            observed_at: now - 30.0,
            ttl_secs: None,
        },
        None,
    )
    .unwrap();
    let for_b_after = load_for("lead-B");
    assert!(
        for_b_after.runs[0]
            .last_note
            .as_ref()
            .map(|(s, _)| s.as_str())
            == Some("Room-wide milestone reached"),
        "room-wide fallback note missing"
    );
}

#[test]
fn failed_room_lookup_returns_none_never_unfiltered() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    for d in [&repo_a, &repo_b, &keep, &bins] {
        fs::create_dir_all(d).unwrap();
    }
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    write_fixture_bridge_toml(&keep, &bins, 4);

    let (room_b, _) =
        scope::resolve_room(&repo_b, Instant::now() + Duration::from_secs(2)).unwrap();
    let now = 1_795_900_000.0;
    let mut run_b = make_run(
        "33333333-3333-4333-8333-333333333333",
        "astra",
        "r-b",
        &room_b,
        Provider::Claude,
        "lead-b",
        Provider::Codex,
        "worker-b",
        "gpt-5.4",
        repo_b.clone(),
        now - 60.0,
        "running",
        "",
    );
    run_b.detail = "Repo B confidential milestone".into();
    write_run_state(&keep, &run_b);

    // Simulated 250ms timeout on resolve_room -> must return None, never repo B's runs.
    let timed_out =
        snapshot_for_session_with_room(&keep, &repo_a, "lead-a", Provider::Claude, now, |_| None);
    assert!(timed_out.is_none(), "failed room lookup exposed a snapshot");

    // Public load_data_with also refuses an empty room string.
    let cfg = config::load(&keep, &repo_a).unwrap().config;
    assert!(load_data_with(
        &keep,
        &repo_a,
        &cfg,
        "",
        Some((Provider::Claude, "lead-a")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .is_none());
}

#[test]
fn snapshot_never_runs_command_gate_reads_stored_or_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);

    let marker = tmp.path().join("command-gate-ran");
    let script = bins.join("fake-codex-gate");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ntouch \"{}\"\necho \"ran\"\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    // Update [gates.codex] when = ["after"] to mirror the exact review scenario.
    let toml_path = keep.join("bridge.toml");
    let updated = fs::read_to_string(&toml_path)
        .unwrap()
        .replace("when = [\"before\", \"after\"]", "when = [\"after\"]");
    fs::write(&toml_path, updated).unwrap();

    let cfg = config::load(&keep, &repo).unwrap().config;
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    // No stored reading -> returns unknown and NEVER executes the script.
    let info_none = read_gate_readonly(&cfg, &keep, "codex", &[]);
    assert!(!marker.exists(), "snapshot executed owner command gate!");
    assert!(
        info_none.detail == "unknown",
        "gate reading should be unknown"
    );
    assert!(!info_none.blocked);

    // With a stored reading on a room run -> returns stored reading without executing script.
    let mut run = make_run(
        "44444444-4444-4444-8444-444444444444",
        "astra",
        "r-cmd",
        &room,
        Provider::Claude,
        "lead-1",
        Provider::Codex,
        "worker-1",
        "gpt-5.4",
        repo.clone(),
        1_795_899_000.0,
        "done",
        "",
    );
    run.after.push(gates::Reading {
        name: "codex".into(),
        at: "2026-11-28 15:00:00 PST".into(),
        message: "38% left (62% used)".into(),
        blocked: false,
        observed: None,
    });
    let info_stored = read_gate_readonly(&cfg, &keep, "codex", &[&run]);
    assert!(!marker.exists(), "snapshot executed owner command gate!");
    assert!(info_stored.detail.contains("38% left (62% used)"));
    assert!(info_stored.detail.contains("15:00:00 PST"));
    assert!(!info_stored.blocked);
}

#[test]
fn readonly_open_uses_normal_locking_and_sees_committed_writes_after_open() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, wt) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let now = store::now_secs();
    {
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        db.publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Codex,
                    session: "w-clean".into(),
                    worktree: wt.clone(),
                },
                kind: ItemKind::Decision,
                summary: "Initial clean WAL row".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "note-initial".into(),
                caused_by: None,
                observed_at: now - 60.0,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    }

    // Start with both sidecars absent (cleanly closed DB), open read-only,
    // then commit a multi-page update and checkpoint from a separate writer.
    let wal = keep.join(format!("{}-wal", store::DB_FILE));
    let shm = keep.join(format!("{}-shm", store::DB_FILE));
    assert!(
        !wal.exists() && !shm.exists(),
        "precondition: clean WAL close"
    );

    let reader = open_bridge_db_readonly(&keep).expect("readonly connection");
    let writer_store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    for i in 0..40 {
        writer_store
            .publish(
                PublishRequest {
                    room: room.clone(),
                    origin: Origin {
                        provider: Provider::Codex,
                        session: "w-clean".into(),
                        worktree: wt.clone(),
                    },
                    kind: ItemKind::Decision,
                    summary: format!("Post-open update {i}"),
                    data: json!({"pad": "x".repeat(512)}),
                    to: None,
                    body: None,
                    enforce_body_cap: false,
                    trust: Trust::AgentReported,
                    event_key: format!("post-open-{i}"),
                    caused_by: None,
                    observed_at: now - 10.0 + (i as f64) * 0.01,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
    }
    let writer_conn = Connection::open(store::default_path(&keep)).unwrap();
    let _ = writer_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

    let count: i64 = reader
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .expect("consistent read during/after writer checkpoint");
    assert_eq!(
        count, 41,
        "reader must use normal SQLite locking and see post-open committed rows (not immutable=1)"
    );
}

#[test]
fn exclusive_db_lock_with_200_runs_stays_within_total_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    // Keep BridgeStore open so WAL sidecars exist, then hold a true reader-blocking
    // exclusive lock (`locking_mode = EXCLUSIVE` + active write txn).
    let _store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    drop(_store);
    let locker = Connection::open(store::default_path(&keep)).unwrap();
    locker
        .execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             BEGIN EXCLUSIVE;
             DELETE FROM bridge_sessions WHERE 1 = 0;",
        )
        .unwrap();
    // Keep sidecars present so `open_bridge_db_readonly` uses normal read-only open
    // (not immutable) and actually contends on the lock.
    let probe =
        Connection::open_with_flags(store::default_path(&keep), OpenFlags::SQLITE_OPEN_READ_ONLY);
    if let Ok(p) = probe {
        let _ = p.busy_timeout(Duration::from_millis(1));
        assert!(
            p.query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r
                .get::<_, i64>(0))
                .is_err(),
            "precondition: exclusive lock must block readers"
        );
    }

    let now = 1_795_900_000.0;
    for i in 0..200u32 {
        let mut run = make_run(
            &format!("66666666-6666-4666-8666-{i:012}"),
            "astra",
            &format!("r-{i}"),
            &room,
            Provider::Claude,
            "lead-1",
            Provider::Codex,
            &format!("worker-{i}"),
            "gpt-5.4",
            repo.clone(),
            now - 60.0 - (i as f64),
            "done",
            &format!("item-{i}"),
        );
        run.detail = format!("detail-{i}");
        write_run_state(&keep, &run);
    }

    let cfg = config::load(&keep, &repo).unwrap().config;
    let started = Instant::now();
    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-1")),
        now,
        |_| false,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .expect("bounded snapshot under exclusive lock");
    let elapsed = started.elapsed();
    let _ = locker.execute_batch("ROLLBACK;");

    assert!(
        elapsed < Duration::from_secs(2),
        "exclusive lock with 200 runs exceeded total budget: {elapsed:?}"
    );
    assert_eq!(data.runs.len(), MAX_RECENT_RUNS);
    assert!(
        data.runs[0].last_note.as_ref().map(|(s, _)| s.as_str()) == Some("detail-0"),
        "missing latest run note under the database lock"
    );
}

#[test]
fn capacity_counts_live_runs_across_all_rooms_like_launcher() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    for d in [&repo_a, &repo_b, &keep, &bins] {
        fs::create_dir_all(d).unwrap();
    }
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    write_fixture_bridge_toml(&keep, &bins, 1);

    let (room_a, _) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(2)).unwrap();
    let (room_b, _) =
        scope::resolve_room(&repo_b, Instant::now() + Duration::from_secs(2)).unwrap();
    assert_ne!(room_a, room_b);

    let now = 1_795_900_000.0;
    let mut run_b = make_run(
        "77777777-7777-4777-8777-777777777777",
        "neon",
        "r-room-b",
        &room_b,
        Provider::Claude,
        "lead-b",
        Provider::Agy,
        "worker-b",
        "gemini-4-neon-high",
        repo_b.clone(),
        now - 120.0,
        "running",
        "",
    );
    run_b.detail = "Room B private work".into();
    write_run_state(&keep, &run_b);

    let cfg = config::load(&keep, &repo_a).unwrap().config;
    let data = load_data_with(
        &keep,
        &repo_a,
        &cfg,
        &room_a,
        Some((Provider::Claude, "lead-a")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .expect("room A snapshot");

    assert_eq!(data.live_total, 1);
    let neon = data.lanes.iter().find(|l| l.name == "neon").unwrap();
    assert_eq!(neon.live, 1);
    assert!(data.runs.is_empty(), "room B run must not appear in room A");

    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        snap.contains("Lanes (live 1/1, AT GLOBAL CAP):"),
        "missing global cap"
    );
    assert!(
        snap.contains("- neon (agy, model=gemini-4-neon-high): 1/1 live FULL"),
        "neon lane should be full"
    );
    assert!(
        !snap.contains("r-room-b"),
        "snapshot exposed another room label"
    );
    assert!(
        !snap.contains("Room B private work"),
        "snapshot exposed another room detail"
    );
}

#[test]
fn erroring_builder_free_gate_reads_as_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);

    // Force gates::host to fail immediately with an error without hanging on SSH.
    let toml_path = keep.join("bridge.toml");
    let updated = fs::read_to_string(&toml_path)
        .unwrap()
        .replace("host = \"studio\"", "host = \"-refused\"");
    fs::write(&toml_path, updated).unwrap();

    let cfg = config::load(&keep, &repo).unwrap().config;
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let info = read_gate_readonly(&cfg, &keep, "studio_disk", &[]);
    assert!(info.detail == "unknown", "gate reading should be unknown");
    assert!(
        info.blocked,
        "erroring builder_free gate must read as blocked, not OK"
    );

    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-1")),
        1_795_900_000.0,
        |_| false,
        read_gate_readonly,
    )
    .expect("snapshot with blocked builder_free");
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        snap.contains("- studio_disk: unknown [BLOCKED]"),
        "missing blocked disk reading"
    );
    assert!(snap.contains("[BLOCKED: "), "missing blocked lane");
}

#[test]
fn worktree_is_scrubbed_before_shortening() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let now = store::now_secs();
    let run = make_run(
        "88888888-8888-4888-8888-888888888888",
        "astra",
        "r-wt",
        &room,
        Provider::Claude,
        "lead-1",
        Provider::Codex,
        "worker-1",
        "gpt-5.4",
        PathBuf::from("/else/<private>/payroll-pin-4821</private>"),
        now - 60.0,
        "running",
        "",
    );
    write_run_state(&keep, &run);

    let cfg = config::load(&keep, &repo).unwrap().config;
    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-1")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .expect("snapshot data");
    assert!(
        !data.runs[0].worktree.contains("payroll-pin-4821"),
        "shortening exposed a private worktree segment"
    );
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        !snap.contains("payroll-pin-4821"),
        "snapshot exposed a private worktree segment"
    );
}

#[test]
fn invalid_run_id_with_private_tag_is_not_exposed() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let now = store::now_secs();
    let mut run = make_run(
        "99999999-9999-4999-8999-999999999999",
        "astra",
        "r-bad-id",
        &room,
        Provider::Claude,
        "lead-1",
        Provider::Codex,
        "worker-1",
        "gpt-5.4",
        repo.clone(),
        now - 60.0,
        "running",
        "",
    );
    // Registry dir name is a valid UUID, but inner state.json `id` holds private text.
    let dir = keep
        .join("bridge-control")
        .join("99999999-9999-4999-8999-999999999999");
    fs::create_dir_all(&dir).unwrap();
    run.id = "<private>4821</private>".into();
    fs::write(
        dir.join("state.json"),
        serde_json::to_string_pretty(&run).unwrap(),
    )
    .unwrap();

    let cfg = config::load(&keep, &repo).unwrap().config;
    let data = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-1")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .expect("snapshot data");
    assert!(
        !data.runs[0].id.contains("4821") && !data.runs[0].id.contains("<private>"),
        "load_data_with exposed a raw run ID"
    );
    let snap = render_snapshot(&data, SNAPSHOT_MAX_CHARS).unwrap();
    assert!(
        !snap.contains("4821") && !snap.contains("private4"),
        "snapshot exposed a raw run ID"
    );
}

#[test]
fn empty_string_to_session_is_not_treated_as_broadcast() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, wt) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();

    let now = store::now_secs();
    let _store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let conn = Connection::open(store::default_path(&keep)).unwrap();
    // Directly insert an empty-string `to_session = ''` row (not NULL), matching store.rs:1033.
    conn.execute(
        "INSERT INTO bridge_items (
            id, room, origin_session, origin_provider, kind, summary, data,
            to_session, trust, chain, caused_by, body_kind, body_bytes,
            observed_at, expires_at, origin_worktree
        ) VALUES (
            'b1_empty_to_item', ?1, 'worker-W', 'codex', 'decision', 'Empty-to row', '{}',
            '', 'agent_reported', '[]', NULL, NULL, NULL, ?2, ?3, ?4
        )",
        params![&room, now - 30.0, now + 3600.0, &wt],
    )
    .unwrap();

    let run = make_run(
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "astra",
        "r-empty-to",
        &room,
        Provider::Claude,
        "lead-A",
        Provider::Codex,
        "worker-W",
        "gpt-5.4",
        repo.clone(),
        now - 120.0,
        "running",
        "b1_empty_to_item",
    );
    write_run_state(&keep, &run);
    let cfg = config::load(&keep, &repo).unwrap().config;

    let for_b = load_data_with(
        &keep,
        &repo,
        &cfg,
        &room,
        Some((Provider::Claude, "lead-B")),
        now,
        |_| true,
        |_, _, name, _| GateInfo {
            name: name.into(),
            detail: "ok".into(),
            blocked: false,
        },
    )
    .unwrap();
    assert!(
        for_b.runs[0].last_note.is_none(),
        "empty recipient exposed an addressed note"
    );
}

#[test]
fn progress_handler_interrupts_slow_unlocked_query_within_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    fs::create_dir_all(&keep).unwrap();
    let _store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let mut conn = open_bridge_db_readonly(&keep).expect("readonly conn");

    let mut budget = DbBudget::new(&mut conn, Duration::from_millis(20));
    assert!(budget.prepare());
    let started = Instant::now();
    // Unlocked recursive query that takes hundreds of ms without a progress handler.
    let res: rusqlite::Result<i64> = budget.conn.query_row(
        "WITH RECURSIVE cnt(x) AS (
             SELECT 1
             UNION ALL
             SELECT x + 1 FROM cnt WHERE x < 5000000
         )
         SELECT COUNT(*) FROM cnt",
        [],
        |r| r.get(0),
    );
    let elapsed = started.elapsed();
    if let Err(ref e) = res {
        budget.note_error(e);
    }
    assert!(
        res.is_err(),
        "progress handler must interrupt the slow unlocked scan"
    );
    assert!(
        elapsed < Duration::from_millis(150),
        "interrupted query took too long: {elapsed:?}"
    );
    assert!(budget.tripped, "budget must trip on OperationInterrupted");
}

#[test]
fn stored_gate_reading_picks_newest_reading_time_not_run_created() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let keep = tmp.path().join("keep");
    let bins = tmp.path().join("bins");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&bins).unwrap();
    init_git_repo(&repo);
    write_fixture_bridge_toml(&keep, &bins, 4);
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let cfg = config::load(&keep, &repo).unwrap().config;

    // Run A created at 10:00 with a later `after` blocked reading at 10:30.
    let mut run_a = make_run(
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
        "astra",
        "r-a",
        &room,
        Provider::Claude,
        "lead-1",
        Provider::Codex,
        "worker-a",
        "gpt-5.4",
        repo.clone(),
        1_795_888_800.0, // 10:00
        "done",
        "",
    );
    run_a.after.push(gates::Reading {
        name: "codex".into(),
        at: "2026-11-28 10:30:00 PST".into(),
        message: "gate blocked: 5% left".into(),
        blocked: true,
        observed: None,
    });

    // Run B created later at 10:10 with an earlier `before` OK reading at 10:10.
    let mut run_b = make_run(
        "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
        "astra",
        "r-b",
        &room,
        Provider::Claude,
        "lead-1",
        Provider::Codex,
        "worker-b",
        "gpt-5.4",
        repo.clone(),
        1_795_889_400.0, // 10:10
        "running",
        "",
    );
    run_b.before.push(gates::Reading {
        name: "codex".into(),
        at: "2026-11-28 10:10:00 PST".into(),
        message: "40% left".into(),
        blocked: false,
        observed: None,
    });

    // Pass newest-created first (`run_b`, then `run_a`), matching load_data_with.
    let info = read_gate_readonly(&cfg, &keep, "codex", &[&run_b, &run_a]);
    assert!(info.blocked, "missing newer blocked reading from run A");
    assert!(
        info.detail.contains("10:30:00 PST"),
        "incorrect usage reading timestamp"
    );
}

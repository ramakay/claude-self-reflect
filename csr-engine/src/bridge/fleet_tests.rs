use super::*;
use crate::bridge::{
    item::{ItemKind, Origin, Trust},
    store::{BridgeStore, PublishRequest, SessionRecord},
};
use serde_json::json;
use std::fs;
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
    crate::exec_script::write_executable(path, "#!/bin/sh\nexit 0\n");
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

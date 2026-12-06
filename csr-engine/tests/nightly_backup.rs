//! Executable backup and restore against a throwaway home and a cached model.
#![cfg(unix)]

#[path = "support/spawn_retry.rs"]
mod spawn_retry;
#[path = "support/temp_home.rs"]
mod temp_home;

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use csr_engine::bridge::item::{BodyKind, ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::{scope, store};
use csr_engine::storage::Storage;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

const OUTPUTS: [&str; 3] = [
    "db-backups/csr-engine.nightly.db",
    "db-backups/bridge.nightly.db",
    "export/csr-memory.db",
];
const BACKUP_CANARY: &str = "synthetic-backup-secret-416";
const AUTHORED_TABLES: &str = "
    rerank_reaction_labels reflection_embeddings witness_verdicts reflections retrieval_events
    reaction_shadow_scores transcript_mirror ratification_scores witness_ledger witness_generations
    witness_chunk_bindings resolution_ledger resolution_proposals episodes episode_index episode_anchors
    episode_watermarks episode_compact_records journal_headlines session_cards narrative_usage dreams_v1
    dream_threads dream_relations dream_plans dream_deliveries dream_attributions correction_deliveries
    assertions intent_events session_registry memory_registry meta";

struct Fixture {
    root: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    db: PathBuf,
    bridge: PathBuf,
    room: String,
}

impl Fixture {
    fn new() -> Self {
        let root = temp_home::tempdir().unwrap();
        let home = root.path().join("home");
        let data = home.join(".claude-self-reflect");
        let db = data.join("csr-engine.db");
        let keep = data.join("csr-companion");
        let stub = root.path().join("bin");
        for dir in [&data, &stub, &root.path().join("projects")] {
            fs::create_dir_all(dir).unwrap();
        }
        temp_home::copy_embedding_cache(&home);
        assert!(
            temp_home::model_cache(&home).join("fastembed").is_dir(),
            "prime the local FastEmbed model cache before running the executable fixture"
        );
        for tool in ["launchctl", "ssh", "rsync", "restic"] {
            let path = stub.join(tool);
            fs::write(
                &path,
                "#!/bin/sh\necho \"$0\" >> \"$DMN1_SERVICE_LOG\"\nexit 77\n",
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let repo = root.path().join("repo");
        assert!(Command::new("git")
            .env_clear()
            .env("HOME", &home)
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let (room, worktree) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(3))
            .expect("room for the fixture repo");
        drop(Storage::open(&db).unwrap());
        Connection::open(&db).unwrap().execute(
            "INSERT INTO reflections(id,content,timestamp) VALUES ('fixture-ref','synthetic memory','2020-01-01T00:00:00Z')", [],
        ).unwrap();
        scope::set_enabled(&keep, true, "fixture", &[Provider::Codex]).unwrap();
        let bridge = store::default_path(&keep);
        store::BridgeStore::open(&bridge)
            .unwrap()
            .publish(
                store::PublishRequest {
                    room: room.clone(),
                    origin: Origin {
                        provider: Provider::Codex,
                        session: "fixture".into(),
                        worktree,
                    },
                    kind: ItemKind::Decision,
                    summary: "synthetic decision".into(),
                    data: json!({}),
                    to: None,
                    body: Some((
                        BodyKind::Transcript,
                        format!("synthetic restore body <private>{BACKUP_CANARY}</private>"),
                    )),
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: "nightly-backup-fixture".into(),
                    caused_by: None,
                    observed_at: store::now_secs(),
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
        Self {
            root,
            home,
            data,
            db,
            bridge,
            room,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let binary = std::env::var_os("CSR_TEST_NIGHTLY_BACKUP_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_csr-engine").into());
        let mut command = Command::new(binary);
        let bin = self.root.path().join("bin");
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env(
                "DMN1_SERVICE_LOG",
                self.root.path().join("service-calls.log"),
            )
            .env("HF_HUB_OFFLINE", "1")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_CODEX_IMPORT", "1")
            .env("CSR_NO_MEMORY_REGISTRY", "1")
            .env("CSR_NO_MIRROR", "1")
            .env("CSR_NO_CODEMAP", "1")
            .env("CSR_NO_GRAPH_DRAIN", "1")
            .env("CSR_NO_JOURNAL_SERVER", "1")
            .arg("--db-path")
            .arg(&self.db)
            .arg("--projects-dir")
            .arg(self.root.path().join("projects"))
            .args(args)
            .stdin(Stdio::null());
        command
    }

    fn status(&self, label: &str) -> Value {
        let out = self.command(&["status"]).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::write(
            self.root.path().join(format!("status-{label}.json")),
            &out.stdout,
        )
        .unwrap();
        let status: Value = serde_json::from_slice(&out.stdout).unwrap();
        status["daemon"]["backup"].clone()
    }

    fn wait_for_run(&self, daemon: &mut spawn_retry::ChildGuard, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(45);
        let state = self.data.join("backup-status.json");
        let log = || {
            let lines = fs::read_to_string(self.root.path().join("daemon.log")).unwrap_or_default();
            lines.lines().rev().take(10).collect::<Vec<_>>().join("\n")
        };
        loop {
            if let Ok(bytes) = fs::read(&state) {
                let status: Value = serde_json::from_slice(&bytes).unwrap();
                if status["last_run"]["local"]["state"] == expected
                    && status["blockers"].as_array().is_some_and(Vec::is_empty)
                {
                    return;
                }
            }
            assert!(
                daemon.0.try_wait().unwrap().is_none(),
                "daemon exited\n{}",
                log()
            );
            assert!(
                Instant::now() < deadline,
                "no completed {expected} backup run\n{}",
                log()
            );
            thread::sleep(Duration::from_millis(200));
        }
    }
}

fn read_only(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn assert_restore(root: &Path, paths: &[PathBuf; 3]) {
    let restore = root.join("restore");
    fs::create_dir(&restore).unwrap();
    let copies = paths.each_ref().map(|path| {
        let copy = restore.join(path.file_name().unwrap());
        fs::copy(path, &copy).unwrap();
        let bytes = fs::read(&copy).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(BACKUP_CANARY));
        let connection = read_only(&copy);
        let result: String = connection
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(result, "ok", "{}", copy.display());
        println!("quick_check=ok {}", copy.display());
        copy
    });
    let export = read_only(&copies[2]);
    export
        .execute(
            "ATTACH DATABASE ?1 AS corpus",
            [copies[0].to_str().unwrap()],
        )
        .unwrap();
    let count: i64 = export
        .query_row(
            "SELECT count(*) FROM main.sqlite_schema WHERE type='table'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 33);
    assert_eq!(AUTHORED_TABLES.split_whitespace().count(), 33);
    for table in AUTHORED_TABLES.split_whitespace() {
        let matches: bool = export.query_row(
            &format!("SELECT
                (SELECT count(*) FROM main.\"{table}\") = (SELECT count(*) FROM corpus.\"{table}\")
                AND NOT EXISTS(SELECT * FROM main.\"{table}\" EXCEPT SELECT * FROM corpus.\"{table}\")
                AND NOT EXISTS(SELECT * FROM corpus.\"{table}\" EXCEPT SELECT * FROM main.\"{table}\")"),
            [],
            |row| row.get(0),
        ).unwrap();
        assert!(
            matches,
            "restored table {table} differs from corpus snapshot"
        );
    }
    let memory: String = export
        .query_row(
            "SELECT content FROM reflections WHERE id='fixture-ref'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(memory, "synthetic memory");
    let decision: String = read_only(&copies[1])
        .query_row(
            "SELECT summary FROM bridge_items WHERE kind='decision'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(decision, "synthetic decision");
    let body: String = read_only(&copies[1])
        .query_row("SELECT text FROM bridge_bodies", [], |row| row.get(0))
        .unwrap();
    assert!(body.starts_with("synthetic restore body"));
    assert!(!body.contains(BACKUP_CANARY));
    println!("restored 33 matching tables, a reflection, and a bridge decision with body");
}

fn start_integrity_daemon(fixture: &Fixture) -> spawn_retry::ChildGuard {
    let log = File::create(fixture.root.path().join("daemon.log")).unwrap();
    spawn_retry::ChildGuard(spawn_retry::spawn_retrying(
        fixture
            .command(&["daemon", "--no-ai"])
            .stdout(Stdio::null())
            .stderr(log),
    ))
}

fn wait_for_bridge_change(daemon: &mut spawn_retry::ChildGuard, observed: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(45);
    while !observed() {
        assert!(
            daemon.0.try_wait().unwrap().is_none(),
            "fixture daemon exited"
        );
        assert!(
            Instant::now() < until,
            "fixture daemon did not complete bridge maintenance"
        );
        thread::sleep(Duration::from_millis(150));
    }
}

#[test]
#[ignore = "requires the cached FastEmbed model for an offline daemon"]
fn bridge_daemon_start_restores_old_snapshot_and_preserves_broken_header() {
    let f = Fixture::new();
    let keep = f.bridge.parent().unwrap();
    let backup = keep.join("backups/bridge-00000000000000000001.db");
    fs::create_dir(backup.parent().unwrap()).unwrap();
    fs::copy(&f.bridge, &backup).unwrap();
    let damaged = b"synthetic corrupted bridge header";
    fs::write(&f.bridge, damaged).unwrap();

    let mut daemon = start_integrity_daemon(&f);
    wait_for_bridge_change(&mut daemon, || {
        fs::read_dir(keep).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("bridge-corrupt-")
                && fs::read(e.path().join("bridge.db")).is_ok_and(|data| data == damaged)
        }) && read_only_decision(&f.bridge).as_deref() == Some("synthetic decision")
    });
}

fn read_only_decision(path: &Path) -> Option<String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()?
        .query_row(
            "SELECT summary FROM bridge_items WHERE kind='decision'",
            [],
            |r| r.get(0),
        )
        .ok()
}

#[test]
#[ignore = "requires the cached FastEmbed model for an offline daemon"]
fn bridge_daemon_hourly_rotates_24_real_snapshots() {
    let f = Fixture::new();
    let backups = f.bridge.parent().unwrap().join("backups");
    fs::create_dir(&backups).unwrap();
    for n in 1..=24 {
        let path = backups.join(format!("bridge-{n:020}.db"));
        fs::copy(&f.bridge, &path).unwrap();
        File::open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
    }
    let mut daemon = start_integrity_daemon(&f);
    wait_for_bridge_change(&mut daemon, || {
        !backups.join("bridge-00000000000000000001.db").exists()
    });
    let mut retained: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "db"))
        .collect();
    retained.sort();
    assert_eq!(retained.len(), 24);
    assert_eq!(
        read_only_decision(retained.last().unwrap()).as_deref(),
        Some("synthetic decision")
    );
}

#[test]
#[ignore = "requires a primed local FastEmbed model for an offline daemon startup"]
fn nightly_backup_runs_in_daemon_restores_all_outputs_and_reports_one_failure() {
    let f = Fixture::new();
    let disabled = f.status("disabled");
    fs::write(
        f.data.join("backup.toml"),
        toml::to_string(&json!({
            "enabled": true,
            "local_time": "00:00",
            "room_repo": f.root.path().join("repo"),
            "ship_command": ["/bin/sh", "-c",
                "for p in \"$CSR_BACKUP_CORPUS\" \"$CSR_BACKUP_EXPORT\" \"$CSR_BACKUP_BRIDGE\"; do test -s \"$p\" || exit 1; done
                 printf '%s\\n' \"$CSR_BACKUP_BRIDGE\" >> ship-receipt"]
        })).unwrap(),
    ).unwrap();
    let pending = f.status("pending");
    let log = File::create(f.root.path().join("daemon.log")).unwrap();
    let mut daemon = spawn_retry::ChildGuard(spawn_retry::spawn_retrying(
        f.command(&["daemon", "--no-ai"])
            .stdout(Stdio::null())
            .stderr(log),
    ));
    f.wait_for_run(&mut daemon, "complete");
    assert_eq!(disabled["state"], "disabled");
    assert_eq!(pending["state"], "pending");
    let green = f.status("complete");
    assert_eq!(
        green["last_run"]["local"],
        json!({"state":"complete","bridge_included":true})
    );
    assert_eq!(green["last_run"]["shipping"]["state"], "complete");
    println!("status disabled → pending → {green}");
    let paths = OUTPUTS.map(|file| f.data.join(file));
    assert_restore(f.root.path(), &paths);
    let previous = paths.each_ref().map(|path| fs::read(path).unwrap());

    Connection::open(&f.db)
        .unwrap()
        .execute(
            "UPDATE reflections SET content='stay in source' WHERE id='fixture-ref'",
            [],
        )
        .unwrap();
    File::create(f.data.join("export/csr-memory.db-wal")).unwrap();
    let state = f.data.join("backup-status.json");
    let mut missed: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    missed["first_enabled_on"] = json!("2000-01-01");
    missed["last_run"]["scheduled_for"] = json!("2000-01-01");
    let updated = f.data.join("fixture-state");
    fs::write(&updated, serde_json::to_vec(&missed).unwrap()).unwrap();
    fs::rename(updated, state).unwrap();
    f.wait_for_run(&mut daemon, "failed");
    let failed = f.status("failed");
    assert_eq!(failed["last_run"]["shipping"]["state"], "skipped");
    assert_eq!(failed["pending_blockers"], 0);
    assert_eq!(
        previous,
        paths.each_ref().map(|path| fs::read(path).unwrap())
    );
    assert_eq!(
        fs::read_to_string(f.data.join("ship-receipt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let peer = read_only(&f.bridge);
    let (count, room): (i64, String) = peer
        .query_row(
            "SELECT count(*), min(room) FROM bridge_items WHERE kind='blocker'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((count, &room), (1, &f.room));
    assert!(!f.root.path().join("service-calls.log").exists());
    println!("three last-good files preserved, one blocker in {room}, no service calls");
    println!("failure status {failed}");
    drop(daemon);
    let log = fs::read_to_string(f.root.path().join("daemon.log")).unwrap();
    assert!(!log.contains(BACKUP_CANARY));
    println!("E2E_DMN1_PRIVACY: restored_files=3 daemon_logs=1 leaks=0");
    println!("fixture artifacts {}", f.root.keep().display());
}

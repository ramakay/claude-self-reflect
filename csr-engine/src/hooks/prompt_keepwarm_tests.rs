use super::*;
use crate::daemon::{Daemon, DaemonConfig};
use crate::search::SearchEngine;
use std::process::Command;

#[path = "session_start_contact_tests.rs"]
mod session_start;

#[test]
fn keepwarm_enabled_daemon_answers_and_joins() {
    check_mode("enabled");
}

#[test]
fn keepwarm_disabled_daemon_skips_activity() {
    check_mode("disabled");
}

#[test]
fn keepwarm_read_only_server_skips_activity() {
    check_mode("read-only");
}

fn check_mode(mode: &str) {
    let log = run_daemon_child(
        mode,
        "hooks::prompt_transport::keepwarm_tests::process_child",
    );
    if mode == "enabled" {
        assert!(log.matches("index keep-warm contact").count() >= 3);
    }
    for mark in [
        "index keep-warm worker started",
        "index keep-warm worker stopped",
        "index keep-warm contact",
        "index keep-warm scan",
    ] {
        assert_eq!(
            log.contains(mark),
            mode == "enabled",
            "{mode}: unexpected presence of {mark}"
        );
    }
}

fn run_daemon_child(mode: &str, test: &str) -> String {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("child.log");
    let log = std::fs::File::create(&path).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .env("HOME", dir.path())
        .env("XDG_CACHE_HOME", dir.path())
        .env("CSR_TIMING_LOG", dir.path().join("hook-timing.log"))
        .env("CSR_KEEPWARM_TEST_MODE", mode)
        .env(
            "CSR_NO_INDEX_KEEPWARM",
            if mode == "disabled" { "1" } else { "0" },
        )
        .env("CSR_TIME_SCALE", "10")
        .env("CSR_NO_JOURNAL_SERVER", "1")
        .env("CSR_NO_BRIDGE", "1")
        .env("CSR_NO_AI_NARRATIVES", "1")
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    // What the child grants itself: 10 s of waits for the first answer, 30 s for the stop (the
    // daemon gives its loops 20 s to join, then a 5 s flush) and 2 s for the runtime. The rest is
    // for a busy machine.
    let deadline = Instant::now() + Duration::from_secs(75);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            let log = std::fs::read_to_string(&path).unwrap_or_default();
            panic!("{mode} child timed out:\n{log}");
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let log = std::fs::read_to_string(&path).unwrap();
    assert!(
        status.success() && log.contains("1 passed"),
        "{mode} child did not pass"
    );
    log
}

#[test]
#[ignore = "spawned in an isolated HOME by the keepwarm mode tests"]
fn process_child() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    crate::runtime::run_to_completion(runtime, exercise_daemon(), Duration::from_secs(2));
}

async fn exercise_daemon() {
    let mode = std::env::var("CSR_KEEPWARM_TEST_MODE").unwrap();
    tracing_subscriber::fmt()
        .with_env_filter("csr_engine::index_gen::keepwarm=trace")
        .init();
    let dir = PathBuf::from(std::env::var_os("HOME").unwrap());
    let db = dir.join("csr-engine.db");
    let engine = tests::fixture_over(&dir, crate::storage::Storage::open(&db).unwrap());
    let mut index = SearchEngine::new(10);
    index.insert_reflection("episode".into(), vec![0.1; 384]);
    index.dump_to_disk(engine.index_dir(), 0, 1).unwrap();
    *engine.search().write().await = SearchEngine::load_from_disk(engine.index_dir(), 0, 1)
        .unwrap()
        .unwrap();
    assert_eq!(engine.search().read().await.serving_sources().len(), 1);
    let readonly = mode == "read-only";
    let service = start_service(engine, readonly);
    let mut answered = false;
    for _ in 0..200 {
        if service.is_finished() {
            let _ = service.await;
            panic!("daemon exited before answering");
        }
        if socket_path(&dir).exists() && request(&db, &dir, tests::input(&dir)).await.is_some() {
            answered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(answered, "prompt socket never answered");
    if !readonly {
        let compact = HookInput {
            session_id: Some("test-compact".into()),
            compact_summary: Some("Test summary for the daemon.".into()),
            cwd: Some(dir.to_string_lossy().into()),
            ..Default::default()
        };
        assert!(post_compact(&db, &dir, compact).await);
        crate::search::vector_ipc::VectorClient::for_database(&db)
            .unwrap()
            .ping()
            .unwrap();
    }
    stop_service(service).await;
}

fn start_service(
    engine: Arc<crate::engine::Engine>,
    readonly: bool,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if readonly {
            crate::daemon::serve_only(engine).await.unwrap();
        } else {
            Daemon::new(
                engine.storage().clone(),
                engine.embeddings().clone(),
                engine.search().clone(),
                engine.projects_dir().to_owned(),
                engine.index_dir().to_owned(),
                DaemonConfig::default(),
                false,
            )
            .run(None, None)
            .await
            .unwrap();
        }
    })
}

async fn stop_service(service: tokio::task::JoinHandle<()>) {
    // Exercise the normal joins. Aborting only the daemon task would leave
    // its background loops alive while the child runtime tries to shut down.
    assert!(Command::new("kill")
        .args(["-TERM", &std::process::id().to_string()])
        .status()
        .unwrap()
        .success());
    tokio::time::timeout(Duration::from_secs(30), service)
        .await
        .unwrap()
        .unwrap();
}

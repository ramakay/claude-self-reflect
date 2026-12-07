use super::*;
use crate::search::vector_ipc::{self, VectorClient};
use std::os::unix::net::{UnixListener, UnixStream};

const DAEMON_CHILD: &str = "hooks::prompt_transport::keepwarm_tests::session_start::daemon_child";
const HOOK_CHILD: &str = "hooks::prompt_transport::keepwarm_tests::session_start::hook_child";
const PING: &str = "vector ping handled";
const CONTACT: &str = "index keep-warm contact";

#[test]
fn session_start_contacts_enabled_daemon() {
    let log = run_daemon_child("enabled", DAEMON_CHILD);
    assert_eq!(log.matches(PING).count(), 8, "{log}");
    assert_eq!(log.matches(CONTACT).count(), 8, "{log}");
}

#[test]
fn session_start_pings_daemon_with_worker_disabled() {
    let log = run_daemon_child("disabled", DAEMON_CHILD);
    assert_eq!(log.matches(PING).count(), 2, "{log}");
    assert!(!log.contains(CONTACT), "{log}");
    assert!(!log.contains("index keep-warm worker started"), "{log}");
    assert!(!log.contains("index keep-warm scan"), "{log}");
}

#[test]
fn session_start_hook_switch_skips_ping() {
    let log = run_daemon_child("hook-disabled", DAEMON_CHILD);
    assert!(log.contains("index keep-warm worker started"), "{log}");
    assert!(!log.contains(PING), "{log}");
    assert!(!log.contains(CONTACT), "{log}");
}

#[test]
fn session_start_skips_read_only_server() {
    let log = run_daemon_child("read-only", DAEMON_CHILD);
    assert!(!log.contains(PING), "{log}");
    assert!(!log.contains(CONTACT), "{log}");
}

#[test]
fn session_start_without_daemon_exits_normally() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    run_hook(dir.path(), "startup", false, false);

    let socket = vector_ipc::socket_path(dir.path());
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    run_hook(dir.path(), "startup", false, false);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "a socket alone must not trigger a Ping"
    );
    // Leave a socket pathname behind without a listener.
    drop(listener);
    run_hook(dir.path(), "startup", false, false);
}

#[test]
#[ignore = "spawned in an isolated HOME by the SessionStart tests"]
fn daemon_child() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    crate::runtime::run_to_completion(runtime, exercise_daemon(), Duration::from_secs(2));
}

async fn exercise_daemon() {
    tracing_subscriber::fmt()
        .with_env_filter(
            "csr_engine::index_gen::keepwarm=trace,csr_engine::search::vector_ipc=trace",
        )
        .init();
    let mode = std::env::var("CSR_KEEPWARM_TEST_MODE").unwrap();
    let dir = PathBuf::from(std::env::var_os("HOME").unwrap());
    let db = dir.join("csr-engine.db");
    let engine = tests::fixture_over(&dir, crate::storage::Storage::open(&db).unwrap());
    let readonly = mode == "read-only";
    let service = start_service(engine, readonly);
    let socket = if readonly {
        socket_path(&dir)
    } else {
        vector_ipc::socket_path(&dir)
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while UnixStream::connect(&socket).is_err() {
            assert!(!service.is_finished(), "server exited before bind");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("server never bound");

    let result = exercise_hooks(&dir, &db, &mode).await;
    stop_service(service).await;
    result.unwrap();
}

async fn exercise_hooks(dir: &Path, db: &Path, mode: &str) -> anyhow::Result<()> {
    match mode {
        "enabled" => {
            let mut count = 0;
            for proxied in [true, false] {
                for source in ["startup", "resume", "clear", "compact"] {
                    run_hook(dir, source, proxied, false);
                    count += 1;
                    expect_pings(dir, count, source).await?;
                }
            }
        }
        "disabled" => {
            run_hook(dir, "startup", true, false);
            expect_pings(dir, 1, "startup against disabled daemon").await?;
            // Confirm the worker's switch does not change the Pong reply.
            VectorClient::for_database(db).unwrap().ping()?;
        }
        "hook-disabled" => run_hook(dir, "startup", true, true),
        "read-only" => run_hook(dir, "startup", false, false),
        _ => panic!("unknown mode: {mode}"),
    }
    Ok(())
}

async fn expect_pings(dir: &Path, count: usize, source: &str) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let log = std::fs::read_to_string(dir.join("child.log")).unwrap();
            if log.matches(PING).count() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("missing vector Ping from {source}"))
}

fn run_hook(dir: &Path, source: &str, proxied: bool, disabled: bool) {
    let started = Instant::now();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", HOOK_CHILD, "--ignored", "--nocapture"])
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CACHE_HOME", dir)
        .env("CSR_TIMING_LOG", dir.join("hook-timing.log"))
        .env("CSR_NO_CODEMAP", "1")
        .env("CSR_NO_BRIDGE", "1")
        .env("CSR_NO_DAEMON_PROXY", if proxied { "0" } else { "1" })
        .env_remove("CSR_DAEMON_PROXY")
        .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
        .env("CSR_NO_INDEX_KEEPWARM", if disabled { "1" } else { "0" })
        .env("CSR_HOOK_DEADLINE_SECS", "4")
        .env("CSR_KEEPWARM_TEST_SOURCE", source)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stderr.contains("flush="),
        "{source}: {output:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5), "{source}");
}

#[test]
#[ignore = "spawned with a fixture HOME by the SessionStart tests"]
fn hook_child() {
    let dir = PathBuf::from(std::env::var_os("HOME").unwrap());
    let db = dir.join("csr-engine.db");
    let _operation = crate::hooks::try_start(&db, "session-start").unwrap();
    let engine = crate::engine::Engine::new_for_hook(&db, &dir.join("projects")).unwrap();
    assert_eq!(
        engine.is_proxied(),
        std::env::var("CSR_NO_DAEMON_PROXY").as_deref() == Ok("0")
    );
    let input = HookInput {
        cwd: Some(dir.join("workspace").to_string_lossy().into_owned()),
        session_id: Some("start".into()),
        source: Some(std::env::var("CSR_KEEPWARM_TEST_SOURCE").unwrap()),
        ..Default::default()
    };
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(crate::hooks::dispatch_hook(
            "session-start",
            &engine,
            input,
            Duration::ZERO,
        ))
        .unwrap();
}

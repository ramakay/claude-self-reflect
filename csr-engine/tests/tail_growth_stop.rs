#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[test]
fn real_stop_hook_keeps_every_turn() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let cache = home.join(if cfg!(target_os = "macos") {
        "Library/Caches/csr-engine"
    } else {
        ".cache/csr-engine"
    });
    std::fs::create_dir_all(&cache).unwrap();
    let existing_cache = csr_engine::embeddings::cache::cache_dir();
    if existing_cache.is_dir() {
        std::os::unix::fs::symlink(existing_cache, cache.join("fastembed")).unwrap();
    }
    let projects = dir.path().join("projects");
    let project = projects.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let db = dir.path().join("csr-engine.db");
    let source = project.join("stop-tail.jsonl");
    let timing = dir.path().join("timing.log");
    let input = serde_json::json!({
        "session_id": "stop-tail", "transcript_path": source, "cwd": project,
        "hook_event_name": "Stop"
    });
    for turn in 0..20 {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&source)
            .unwrap();
        for n in turn * 2..turn * 2 + 2 {
            let text =
                format!("Message {n} marker zebra{n:03} about the import path, short words only.");
            let mut row = if n % 2 == 0 {
                serde_json::json!({"type": "user", "message": {"content": text}})
            } else {
                serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
            };
            row["uuid"] = format!("message-{n}").into();
            row["timestamp"] = format!("2026-12-20T10:{n:02}:00Z").into();
            writeln!(file, "{row}").unwrap();
        }
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_800_000_000 + turn))
            .unwrap();
        drop(file);

        let mut child = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .arg("--db-path")
            .arg(&db)
            .arg("--projects-dir")
            .arg(&projects)
            .args(["hook", "stop"])
            .current_dir(&project)
            .env("HOME", &home)
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("CSR_NO_AGY", "1")
            .env("CSR_NO_DAEMON", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_CODEX_IMPORT", "1")
            .env("CSR_TIMING_LOG", &timing)
            .env_remove("CSR_STOP_INLINE")
            .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
        // The detached worker logs after it finishes the spooled Stop. Wait
        // for each one so coalescing cannot hide the incremental-import bug.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let completed = std::fs::read_to_string(&timing)
                .unwrap_or_default()
                .lines()
                .filter(|line| line.contains("CSR hook stop-work ["))
                .count();
            if completed > turn as usize {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Stop worker did not complete turn {turn}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let storage = csr_engine::storage::Storage::open(&db).unwrap();
    let count = (0..40)
        .filter(|n| {
            storage
                .fts5_chunk_doc_count(&format!("zebra{n:03}"), 2)
                .unwrap()
                == 1
        })
        .count();
    assert_eq!(count, 40);
    let parsed = csr_engine::import::parse_jsonl_file(&source, "proj").unwrap();
    let ids = storage.get_chunk_ids_for_conversation("stop-tail").unwrap();
    assert_eq!(ids.len(), parsed.len());
    assert_eq!(
        storage.get_chunk_vectors_by_ids(&ids).unwrap().len(),
        parsed.len()
    );
}

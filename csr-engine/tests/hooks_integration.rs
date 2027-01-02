//! Integration tests for hooks subsystem.
//!
//! Tests hook dispatch, injection formatting, anti-pattern storage,
//! TAD events, LAPI weights, and end-to-end session store→search flow.

#[cfg(unix)]
mod prompt_process {
    use std::io::{Seek, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// Launch the binary once, untimed, before any test times a spawn.
    ///
    /// The first exec of a newly linked `csr-engine` blocks before `main`
    /// while macOS evaluates the new image: measured on this harness at
    /// 0.6 s idle and 1.1–1.8 s under the parallel test load, with zero CPU
    /// in the child, while every later exec reaches `main` in ~4 ms. Every
    /// gate run follows a relink, so whichever test spawned first absorbed
    /// that one-off cost inside its own wall-clock bound, and
    /// `cold_process_ignores_large_index_and_missing_database`'s 3 s bound
    /// tripped whenever it was first and the evaluation ran long. Installed
    /// hooks pay it once per install, not per prompt; the bounds below are
    /// about the hook process, so the evaluation is taken here, once.
    fn warm_launch() {
        static WARM: std::sync::Once = std::sync::Once::new();
        WARM.call_once(|| {
            let status = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
                .arg("--version")
                .env("HOME", std::env::temp_dir().join("csr-warm-launch-home"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        });
    }

    fn command(dir: &std::path::Path) -> Command {
        warm_launch();
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        command
            .args(["hook", "prompt-submit", "--db-path"])
            .arg(dir.join("csr-engine.db"))
            .arg("--projects-dir")
            .arg(dir.join("projects"))
            .env("HOME", dir.join("home"))
            .env("CSR_TIMING_LOG", dir.join("timing.log"))
            .env("CSR_HOOK_TIMING_PROBE", "1")
            .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn payload(dir: &std::path::Path) -> Vec<u8> {
        serde_json::to_vec(
            &serde_json::json!({"prompt": "fix the authentication timeout regression",
            "cwd": dir, "session_id": "latency-test"}),
        )
        .unwrap()
    }

    /// `command` with the whole payload on stdin, from a file and not a pipe.
    ///
    /// The hook reads stdin to its end. macOS has no `pipe2`: std makes a pipe and marks it
    /// close-on-exec afterwards, so a test on another thread that starts a process in between
    /// gives that child the write end. Closing it here then ends nothing, and the hook waits
    /// for that child to exit until its own deadline stops it with nothing printed (one release
    /// gate, and 1 of 60 runs of this target). A file has no write end to leak.
    fn fed(dir: &std::path::Path) -> Command {
        let mut stdin = tempfile::tempfile().unwrap();
        stdin.write_all(&payload(dir)).unwrap();
        stdin.rewind().unwrap();
        let mut command = command(dir);
        command.stdin(stdin);
        command
    }

    #[test]
    fn cold_process_ignores_large_index_and_missing_database() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index-v3");
        std::fs::create_dir(&index).unwrap();
        // Sparse poison files: loading even the manifest would fail. The hook
        // must not create a DB, rebuild the index, or touch any of these files.
        for (name, size) in [
            ("chunks.hnsw.data", 956_000_000),
            ("chunks.hnsw.graph", 296_000_000),
            ("manifest.json", 26_600_000),
        ] {
            std::fs::File::create(index.join(name))
                .unwrap()
                .set_len(size)
                .unwrap();
        }
        for _ in 0..5 {
            let mut command = fed(dir.path());
            let parent_ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let started = Instant::now();
            let output = command.spawn().unwrap().wait_with_output().unwrap();
            let wall = started.elapsed();
            assert!(output.status.success());
            assert!(output.stdout.is_empty(), "{:?}", output.stdout);
            // On failure, say where the time went: before `main` (the OS
            // launch phase `warm_launch` exists for) or inside the hook.
            let stderr = String::from_utf8_lossy(&output.stderr);
            let before_main = stderr
                .lines()
                .find_map(|line| line.strip_prefix("CSR timing-probe main_unix_ns="))
                .and_then(|ns| ns.parse::<u128>().ok())
                .map(|ns| Duration::from_nanos(ns.saturating_sub(parent_ns) as u64));
            assert!(
                wall < Duration::from_secs(3),
                "wall={wall:?} before_main={before_main:?} stderr={stderr}"
            );
        }
        assert!(!dir.path().join("csr-engine.db").exists());
        assert_eq!(
            std::fs::metadata(index.join("manifest.json"))
                .unwrap()
                .len(),
            26_600_000
        );
        assert_eq!(std::fs::read_dir(index).unwrap().count(), 3);
    }
}

// ════════════════════════════════════════════════════════════════
// Injection Engine Tests
// ════════════════════════════════════════════════════════════════

/// A non-UTF-8 path argument is a valid Unix argv; the pre-parse argv scan must
/// not panic on it, for the retired hook or any other, probe or no probe.
#[cfg(unix)]
#[test]
fn non_utf8_path_arguments_do_not_panic_startup() {
    use std::os::unix::ffi::OsStrExt;
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().unwrap();
    let bad = std::ffi::OsStr::from_bytes(b"/tmp/csr-\xff\xfe-projects");
    for (hook, probe) in [
        ("subagent-stop", false),
        ("subagent-stop", true),
        ("stop", true),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        if probe {
            command.env("CSR_HOOK_TIMING_PROBE", "1");
        }
        let output = command
            .env("HOME", dir.path().join("home"))
            .args(["hook", hook, "--db-path"])
            .arg(dir.path().join("csr-engine.db"))
            .arg("--projects-dir")
            .arg(bad)
            // A live hook name exits at the recursion guard, before any engine
            // startup, which is as far as this test needs it to get.
            .env("CSR_DISABLE_RECURSIVE_HOOKS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{hook} probe={probe}: {stderr}");
        assert!(
            !stderr.contains("panicked"),
            "{hook} probe={probe}: {stderr}"
        );
        if hook == "subagent-stop" {
            assert!(output.stdout.is_empty() && output.stderr.is_empty());
        } else {
            // The probe still prints for a live hook name.
            assert!(stderr.contains("timing-probe"), "{stderr}");
        }
    }
}

/// The SessionStart `learnt` line and resume lineage, through the real binary
/// against a temp store (`--db-path`), temp HOME and temp transcript dir. No live
/// data is read.
#[cfg(unix)]
mod session_start_learnt {
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    const OLD_SID: &str = "aaaa1111-0000-0000-0000-old000000000";
    const CONCURRENT_SID: &str = "cccc3333-0000-0000-0000-concurrent00";
    const NEW_SID: &str = "dddd4444-0000-0000-0000-new0000000000";
    const OLD_REQUEST: &str = "Refactor the billing exporter into a streaming pipeline";
    const CONCURRENT_REQUEST: &str = "Tune the search ranker recency weighting";

    struct Fixture {
        dir: tempfile::TempDir,
    }

    struct Run {
        stdout: String,
        success: bool,
    }

    impl Fixture {
        fn new() -> Self {
            let fixture = Fixture {
                dir: tempfile::tempdir().unwrap(),
            };
            std::fs::create_dir_all(fixture.home()).unwrap();
            std::fs::create_dir_all(fixture.cwd()).unwrap();
            std::fs::create_dir_all(fixture.transcript_dir()).unwrap();
            // Open once so the schema exists, then close before the binary runs.
            drop(csr_engine::storage::Storage::open(&fixture.db()).unwrap());
            fixture
        }
        fn home(&self) -> PathBuf {
            self.dir.path().join("home")
        }
        fn cwd(&self) -> PathBuf {
            self.dir.path().join("projects").join("lproj")
        }
        fn transcript_dir(&self) -> PathBuf {
            self.dir.path().join("claude-projects").join("lproj")
        }
        fn db(&self) -> PathBuf {
            self.dir.path().join("csr-engine.db")
        }
        fn sql(&self, statements: &[(&str, Vec<String>)]) {
            let conn = rusqlite::Connection::open(self.db()).unwrap();
            for (sql, args) in statements {
                conn.execute(sql, rusqlite::params_from_iter(args.iter()))
                    .unwrap();
            }
        }
        fn episode(&self, session: &str, request: &str, completed: &str, timestamp: &str) {
            let content = serde_json::json!({
                "schema": "v2", "session_id": session, "project": "lproj",
                "timestamp": timestamp, "request": request, "investigated": [],
                "completed": completed, "outcome": "success", "error_signatures": [],
                "tools_used": [], "files_modified": [], "message_count": 12,
                "duration_minutes": 0, "recap_evidence_version": 1,
                "anchor_request": request,
                "completions": [{"claim": completed, "receipt": "1a2b3c4"}],
            })
            .to_string();
            let storage = csr_engine::storage::Storage::open(&self.db()).unwrap();
            storage
                .insert_reflection(
                    &format!("ep-{session}"),
                    &content,
                    &[
                        "session_episode".to_string(),
                        "schema_v2".to_string(),
                        "project_lproj".to_string(),
                        format!("conv_{session}"),
                    ],
                    &[0.0; 4],
                )
                .unwrap();
            drop(storage);
            self.sql(&[(
                "UPDATE reflections SET timestamp = ?1 WHERE id = ?2",
                vec![timestamp.to_string(), format!("ep-{session}")],
            )]);
        }
        fn note(&self, session: &str, slug: &str) {
            self.sql(&[(
                "INSERT INTO memory_registry
                    (file_path, project, slug, description, mem_type, origin_session_id,
                     modified_ts, file_mtime, content_hash, links_json, last_seen_scan)
                 VALUES (?1, 'm', ?2, 'd', 'project', ?3, '2026-10-16T09:00:00Z', 0, 'h', '[]', 1)",
                vec![
                    format!("/m/{session}/{slug}.md"),
                    slug.to_string(),
                    session.to_string(),
                ],
            )]);
        }
        fn transcript(&self, session: &str, body: &str) -> PathBuf {
            let path = self.transcript_dir().join(format!("{session}.jsonl"));
            std::fs::write(&path, body).unwrap();
            path
        }
        fn run(&self, source: &str, session: &str, env: &[(&str, &str)]) -> Run {
            let transcript = self.transcript(session, "");
            let payload = serde_json::json!({
                "session_id": session, "transcript_path": transcript,
                "cwd": self.cwd(), "source": source,
            });
            let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
            command
                .args(["hook", "session-start", "--db-path"])
                .arg(self.db())
                .arg("--projects-dir")
                .arg(self.dir.path().join("projects"))
                .env("HOME", self.home())
                .env("CSR_TIMING_LOG", self.dir.path().join("timing.log"))
                .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
                .env_remove("CSR_NO_LEARNT")
                .env_remove("CSR_NO_RECAP")
                .env_remove("CSR_DREAM_CONSUMPTION");
            for (key, value) in env {
                command.env(key, value);
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(payload.to_string().as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            Run {
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                success: output.status.success(),
            }
        }
    }

    fn learnt_lines(stdout: &str) -> Vec<&str> {
        stdout
            .lines()
            .filter(|l| l.starts_with("learnt ["))
            .collect()
    }

    fn recap_line(stdout: &str) -> &str {
        stdout
            .lines()
            .find(|l| l.starts_with("recap ["))
            .unwrap_or("")
    }

    fn continued_in(old: &str, new: &str) -> String {
        format!(
            "{{\"type\":\"user\",\"sessionId\":\"{old}\"}}\n{{\"type\":\"continued-in\",\"sessionId\":\"{old}\",\"continuedInSessionId\":\"{new}\"}}\n"
        )
    }

    fn seeded() -> Fixture {
        let f = Fixture::new();
        f.episode(
            OLD_SID,
            OLD_REQUEST,
            "Streaming exporter merged",
            "2026-10-15T04:20:30Z",
        );
        f.note(OLD_SID, "exporter-batch-size");
        f.note(OLD_SID, "billing-csv-quirks");
        f
    }

    #[test]
    fn resume_lineage_makes_recap_and_learnt_name_the_predecessor_not_the_concurrent_session() {
        let f = seeded();
        // A concurrent session in the same project is newer than the one resumed.
        f.episode(
            CONCURRENT_SID,
            CONCURRENT_REQUEST,
            "Ranker weights retuned",
            "2026-10-16T08:00:00Z",
        );
        f.note(CONCURRENT_SID, "ranker-recency-knob");

        // Control: with no `continued-in` row the newest episode wins (today's order).
        let control = f.run("resume", NEW_SID, &[]);
        assert!(control.success);
        assert!(
            recap_line(&control.stdout).contains("Tune the search ranker"),
            "{}",
            control.stdout
        );
        assert!(
            learnt_lines(&control.stdout)[0].contains("(cccc3333, "),
            "{}",
            control.stdout
        );

        // The old transcript gains its `continued-in` row naming the new sid.
        f.transcript(OLD_SID, &continued_in(OLD_SID, NEW_SID));
        let run = f.run("resume", NEW_SID, &[]);
        assert!(run.success);
        let recap = recap_line(&run.stdout);
        assert!(
            recap.contains("Refactor the billing exporter"),
            "{}",
            run.stdout
        );
        assert!(!recap.contains("Tune the search ranker"), "{}", run.stdout);
        let lines = learnt_lines(&run.stdout);
        assert_eq!(lines.len(), 1, "{}", run.stdout);
        assert!(lines[0].contains("(aaaa1111, "), "{}", lines[0]);
        assert!(!lines[0].contains("ranker-recency-knob"), "{}", lines[0]);
        // Nothing dropped: the concurrent session is still listed in the index.
        assert!(
            run.stdout.contains("Tune the search ranker"),
            "{}",
            run.stdout
        );

        // A `startup` never uses lineage, even with the row present. Use the
        // very sid the `continued-in` row names: lineage would match it, so only
        // the `source == "resume"` gate keeps the concurrent episode in front.
        let startup = f.run("startup", NEW_SID, &[]);
        assert!(startup.success);
        let recap = recap_line(&startup.stdout);
        assert!(
            recap.contains("Tune the search ranker"),
            "{}",
            startup.stdout
        );
        assert!(
            !recap.contains("Refactor the billing exporter"),
            "{}",
            startup.stdout
        );
        let lines = learnt_lines(&startup.stdout);
        assert_eq!(lines.len(), 1, "{}", startup.stdout);
        assert!(lines[0].contains("(cccc3333, "), "{}", lines[0]);
        assert!(!lines[0].contains("(aaaa1111, "), "{}", lines[0]);
    }
}

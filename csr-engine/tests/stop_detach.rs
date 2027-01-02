//! `csr-engine hook stop` returns at once and a detached worker does the
//! transcript work (see `hooks::stop_work`). These run the real binary against a
//! temp HOME and database, never live data.
#![cfg(unix)]

#[path = "support/temp_home.rs"]
mod temp_home;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use csr_engine::hooks::stop_work::{spool_dir, KeyLock};

struct World {
    _root: tempfile::TempDir,
    home: PathBuf,
    db: PathBuf,
    projects: PathBuf,
    timing: PathBuf,
}

impl World {
    fn new() -> Self {
        // macOS holds the first launch of a freshly built binary from a freshly
        // built parent in dyld for 1 to 3 s (measured: a `sample` of the hook
        // showed it parked in `_dyld_start`, before `main`). That is launch cost,
        // not hook time, and it would land on whichever test spawns first.
        static WARM: std::sync::Once = std::sync::Once::new();
        WARM.call_once(|| {
            for _ in 0..2 {
                let _ = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
                    .arg("--version")
                    .output();
            }
        });
        let root = temp_home::tempdir().unwrap();
        let home = root.path().join("home");
        // The binary resolves its model from $HOME: give it a clone of the one
        // this test process resolves, so nothing downloads.
        temp_home::copy_embedding_cache(&home);
        let data = root.path().join("data");
        let projects = root.path().join("projects");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&projects).unwrap();
        Self {
            timing: root.path().join("hook-timing.log"),
            db: data.join("csr-engine.db"),
            home,
            projects,
            _root: root,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.arg("--db-path")
            .arg(&self.db)
            .arg("--projects-dir")
            .arg(&self.projects)
            .args(args)
            .env("HOME", &self.home)
            .env_remove("XDG_CACHE_HOME")
            .env("CSR_TIMING_LOG", &self.timing)
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env("CSR_NO_CODEMAP", "1")
            .env_remove("CSR_STOP_INLINE")
            .env_remove("CSR_STOP_WORK_EXE")
            .env_remove("CSR_DISABLE_RECURSIVE_HOOKS");
        cmd
    }

    /// `hook stop` with `payload` on stdin; returns (wall time, output).
    fn stop(&self, payload: &serde_json::Value, env: &[(&str, &str)]) -> (Duration, Output) {
        let mut cmd = self.command(&["hook", "stop"]);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let started = Instant::now();
        let mut child = cmd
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
        (started.elapsed(), output)
    }

    fn timing_log(&self) -> String {
        std::fs::read_to_string(&self.timing).unwrap_or_default()
    }

    /// Total `runs=` over every `stop-work` timing line.
    fn worker_runs(&self) -> usize {
        self.timing_log()
            .lines()
            .filter(|l| l.contains("CSR hook stop-work ["))
            .filter_map(|l| l.rsplit("runs=").next()?.trim().parse::<usize>().ok())
            .sum()
    }

    fn query<T>(&self, f: impl FnOnce(&rusqlite::Connection) -> T) -> Option<T> {
        if !self.db.exists() {
            return None;
        }
        let conn = rusqlite::Connection::open_with_flags(
            &self.db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        Some(f(&conn))
    }

    /// The stored episodes, parsed, oldest first.
    fn episodes(&self) -> Vec<serde_json::Value> {
        self.query(|conn| {
            let Ok(mut stmt) = conn.prepare(
                "SELECT content FROM reflections WHERE tags LIKE '%session_episode%' \
                 ORDER BY timestamp, id",
            ) else {
                return Vec::new();
            };
            stmt.query_map([], |r| r.get::<_, String>(0))
                .map(|rows| {
                    rows.flatten()
                        .filter_map(|c| serde_json::from_str(&c).ok())
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }
}

fn line(kind: &str, text: &str, second: u32) -> String {
    format!(
        r#"{{"type":"{kind}","message":{{"content":[{{"type":"text","text":{}}}]}},"timestamp":"2026-10-20T10:00:{second:02}Z"}}"#,
        serde_json::to_string(text).unwrap()
    )
}

/// A small session: a request, an Edit, a reply.
fn small_transcript(request: &str) -> String {
    let edit = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Taking the lock before the dump."},{"type":"tool_use","name":"Edit","input":{"file_path":"/src/search.rs","old_string":"fn dump","new_string":"fn dump_locked"}}]},"timestamp":"2026-10-20T10:00:01Z"}"#;
    format!(
        "{}\n{edit}\n{}\n",
        line("user", request, 0),
        line(
            "assistant",
            "The dump now takes the advisory lock first.",
            2
        )
    )
}

struct Session {
    dir: PathBuf,
    id: String,
    _tmp: tempfile::TempDir,
}

impl Session {
    fn new(id: &str) -> Self {
        let tmp = temp_home::tempdir().unwrap();
        let dir = tmp.path().join("proj-stopdetach");
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            id: id.to_string(),
            _tmp: tmp,
        }
    }

    fn transcript(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.jsonl"))
    }

    fn payload(&self, transcript: &Path) -> serde_json::Value {
        serde_json::json!({
            "session_id": self.id,
            "transcript_path": transcript,
            "cwd": self.dir,
        })
    }
}

fn spool_of(world: &World, sid: &str) -> Option<serde_json::Value> {
    let path = spool_dir(&world.db).join(format!("{sid}.json"));
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Return once no process holds the flock on `path`. Closing a descriptor is not always the
/// release: a process another test is spawning holds a copy of the open file description until
/// its exec. Asks every 10 ms for at most 5 s; the probe is unlocked by hand before it returns.
fn wait_flock_free(path: &Path) {
    use fs2::FileExt;
    let file = std::fs::File::open(path).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if FileExt::try_lock_exclusive(&file).is_ok() {
            FileExt::unlock(&file).unwrap();
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the lock did not come free 5 s after its holder let go"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_burst_of_stops_while_a_worker_holds_the_lock_is_one_run_on_the_last_input() {
    let world = World::new();
    let session = Session::new("sid-burst");
    let dir = spool_dir(&world.db);
    let held = KeyLock::try_acquire(&dir, "sid-burst").unwrap();
    for (name, request) in [
        ("a", "First: rename the dump"),
        ("b", "Second: lock the dump"),
        ("c", "Third: add the advisory lock to the dump"),
    ] {
        let transcript = session.transcript(name);
        std::fs::write(&transcript, small_transcript(request)).unwrap();
        let (took, output) = world.stop(&session.payload(&transcript), &[]);
        assert!(output.status.success(), "{output:?}");
        assert!(took < Duration::from_secs(2), "{took:?}");
    }
    // Their workers were turned away by the lock; the spool is the third input.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(world.worker_runs(), 0);
    assert!(world.episodes().is_empty());
    let spool = spool_of(&world, "sid-burst").unwrap();
    assert_eq!(
        spool["input"]["transcript_path"],
        session.transcript("c").to_string_lossy().as_ref()
    );
    drop(held);
    wait_flock_free(&dir.join("sid-burst.lock"));

    // The next worker (here run in the foreground) takes the one input that is left.
    let output = world
        .command(&["hook", "stop-work", "--session", "sid-burst"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(world.worker_runs(), 1, "{}", world.timing_log());
    let episodes = world.episodes();
    assert_eq!(episodes.len(), 1);
    assert!(
        episodes[0]["request"]
            .as_str()
            .unwrap()
            .starts_with("Third:"),
        "the last input is the one processed: {}",
        episodes[0]
    );
    assert!(!dir.join("sid-burst.json").exists());
    assert!(!dir.join("sid-burst.work").exists());
}

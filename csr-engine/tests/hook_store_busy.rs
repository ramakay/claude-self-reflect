//! A hook never ends with an error because another program holds the store: Claude Code shows
//! such an error in red. The real program, in a scratch home, as Claude Code starts it.
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde_json::json;

const SESSION: &str = "85ec442c-1afd-4f1b-a2ab-039d5c1552ad";

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.0.path().join("work")).unwrap();
        fs::create_dir_all(home.db().parent().unwrap()).unwrap();
        let said = |role: &str, text: &str| {
            json!({"type":role,"sessionId":SESSION,"timestamp":"2026-12-25T10:00:00Z",
                "uuid":text,"message":{"role":role,"content":[{"type":"text","text":text}]}})
        };
        let rows = [
            said(
                "user",
                "Fix the database durability regression before release.",
            ),
            said("assistant", "I will look at the store first."),
        ];
        let text: String = rows.iter().map(|row| format!("{row}\n")).collect();
        fs::write(home.0.path().join("t.jsonl"), text).unwrap();
        home
    }
    fn db(&self) -> PathBuf {
        self.0.path().join(".claude-self-reflect/csr-engine.db")
    }
    fn program(&self) -> Command {
        let mut program = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        for (name, _) in std::env::vars_os() {
            let name = name.to_string_lossy();
            if name.starts_with("CSR_") || name.starts_with("HERDR_") {
                program.env_remove(&*name);
            }
        }
        program
            .current_dir(self.0.path().join("work"))
            .env("HOME", self.0.path())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("CSR_NO_AGY", "1")
            .env("CSR_NO_PANE", "1")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        program
    }
    fn hook(&self, name: &str) -> Child {
        let mut hook = self.program().args(["hook", name]).spawn().unwrap();
        let input = json!({"session_id":SESSION,"cwd":self.0.path().join("work"),
            "transcript_path":self.0.path().join("t.jsonl"),"source":"startup"});
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        hook
    }
}

/// The hook's exit, its words, and what it wrote as an error.
fn end(hook: Child) -> (Option<i32>, String, String) {
    let out = hook.wait_with_output().unwrap();
    let text = |raw: Vec<u8>| String::from_utf8(raw).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}

/// A store as a version before this one could have left it: it has to be written to on opening.
/// The connection holds it.
fn held(home: &Home) -> Connection {
    let other = Connection::open(home.db()).unwrap();
    other
        .execute_batch("CREATE TABLE older(x); BEGIN EXCLUSIVE")
        .unwrap();
    other
}

#[test]
fn a_store_that_stays_held_gives_no_error_and_the_write_comes_later() {
    let home = Home::new();
    let other = held(&home);
    let began = Instant::now();
    let hooks = ["session-start", "session-briefing", "precompact"].map(|n| (n, home.hook(n)));
    for (name, hook) in hooks {
        let (code, said, error) = end(hook);
        assert_eq!((code, said.as_str()), (Some(0), ""), "{name}: {error}");
    }
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "a short time only"
    );
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    // The snapshot before a compaction arrives without anybody's doing.
    let key = format!("compact_anchor:{SESSION}");
    let read = || {
        let db = Connection::open(home.db()).ok()?;
        let find = "SELECT value FROM meta WHERE key=?1";
        db.query_row(find, [&key], |r| r.get::<_, String>(0)).ok()
    };
    let until = Instant::now() + Duration::from_secs(60);
    let kept = loop {
        if let Some(kept) = read() {
            break kept;
        }
        assert!(Instant::now() < until, "the snapshot was lost");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(kept.contains("durability regression"), "{kept}");
}

#[test]
fn a_store_that_is_free_again_soon_is_simply_waited_for() {
    let home = Home::new();
    let other = held(&home);
    let hook = home.hook("session-start");
    std::thread::sleep(Duration::from_millis(1_200));
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    let (code, _, error) = end(hook);
    assert_eq!(code, Some(0), "{error}");
    let log = home.db().parent().unwrap().join("hook-timing.log");
    let log = fs::read_to_string(log).unwrap_or_default();
    assert!(!log.contains("store_busy=1"), "it had its store: {log}");
}

#[test]
fn hooks_and_the_server_that_open_a_new_store_together_all_end_well() {
    for round in 0..6 {
        let home = Home::new();
        let mut server = home.program().spawn().unwrap();
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"1"}}});
        let mut stdin = server.stdin.take().unwrap();
        writeln!(stdin, "{hello}").unwrap();
        let names = ["session-start", "session-briefing", "precompact"];
        for (name, hook) in names.map(|name| (name, home.hook(name))) {
            let (code, _, error) = end(hook);
            assert_eq!(code, Some(0), "round {round}, {name}: {error}");
        }
        drop(stdin);
        let _ = server.kill();
        let _ = server.wait();
    }
}

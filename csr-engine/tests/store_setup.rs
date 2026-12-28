//! Several programs that open a new or an older store at the same moment all get it: one sets it
//! up, the others wait and find the work done. The real program in a scratch home where a process
//! matters, threads with a connection each where only the store does.
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{mpsc, Arc, Barrier},
    time::{Duration, Instant},
};

use csr_engine::storage::Storage;
use rusqlite::Connection;
use serde_json::{json, Value};

/// The empty store of the published 10.1.5.
const OLDER: &str = include_str!("fixtures/store-10.1.5.sql");

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.0.path().join("work")).unwrap();
        fs::create_dir_all(home.db().parent().unwrap()).unwrap();
        home
    }
    fn older() -> Self {
        let home = Self::new();
        let db = Connection::open(home.db()).unwrap();
        db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))
            .unwrap();
        db.execute_batch(OLDER).unwrap();
        home
    }
    /// The same, with the keyword index as versions before 9.4 had it: the text a second time
    /// inside it. The upgrade makes a new index, fills it and compacts the file.
    fn much_older() -> Self {
        let home = Self::older();
        let db = Connection::open(home.db()).unwrap();
        db.execute_batch(
            "BEGIN; DROP TRIGGER chunks_fts_ai; DROP TRIGGER chunks_fts_ad;
             DROP TRIGGER chunks_fts_au; DROP TABLE chunks_fts;
             CREATE VIRTUAL TABLE chunks_fts USING fts5(content, tokenize='porter unicode61');
             DELETE FROM meta WHERE key = 'chunks_fts_external_content_v1';
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
             INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
             SELECT 'c' || i, 'c', 'p', '2026-12-25T00:00:00Z', 'the store and word' || i, 1 FROM n;
             INSERT INTO chunks_fts(rowid, content) SELECT rowid, content FROM chunks; COMMIT",
        )
        .unwrap();
        home
    }
    fn db(&self) -> PathBuf {
        self.0.path().join(".claude-self-reflect/csr-engine.db")
    }
    fn program(&self) -> Command {
        // `CSR_SETUP_ENGINE`: the same tests on another build, a released one for example.
        let engine = std::env::var_os("CSR_SETUP_ENGINE");
        let engine = engine.unwrap_or_else(|| env!("CARGO_BIN_EXE_csr-engine").into());
        let mut program = Command::new(engine);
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
}

/// An MCP server as a host runs it. Killed at the end, whatever happened.
struct Server {
    child: Child,
    stdin: ChildStdin,
    answers: mpsc::Receiver<Value>,
}

impl Server {
    fn start(home: &Home) -> Self {
        let mut child = home.program().spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tell, answers) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if let Ok(answer) = serde_json::from_str(&line) {
                    let _ = tell.send(answer);
                }
            }
        });
        let stdin = child.stdin.take().unwrap();
        let mut server = Self {
            child,
            stdin,
            answers,
        };
        let who = json!({"protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"1"}});
        server.say(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":who}));
        server
    }
    fn say(&mut self, message: Value) {
        // A server that has ended does not read: the missing answer tells it.
        let _ = writeln!(self.stdin, "{message}");
    }
    fn answer(&self, id: u64, wait: Duration) -> Option<Value> {
        let until = Instant::now() + wait;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            let answer = self.answers.recv_timeout(left).ok()?;
            if answer["id"] == id {
                return Some(answer);
            }
        }
        None
    }
    /// What it wrote as an error, for the message of a test that fails.
    fn error(mut self) -> String {
        let _ = self.child.kill();
        let mut text = String::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
        }
        text
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn names(db: &Path) -> BTreeSet<String> {
    let db = Connection::open(db).unwrap();
    let mut find = db
        .prepare("SELECT type || ' ' || name FROM sqlite_schema")
        .unwrap();
    let names = find.query_map([], |row| row.get(0)).unwrap();
    names.collect::<rusqlite::Result<_>>().unwrap()
}

/// The names in a store that one program made undisturbed.
fn whole(home: &Home) -> BTreeSet<String> {
    drop(Storage::open(&home.db()).unwrap());
    names(&home.db())
}

/// Open the store of `home` in `n` threads at one moment; the errors they got.
fn together(home: &Home, n: usize) -> Vec<String> {
    let start = Arc::new(Barrier::new(n));
    let threads: Vec<_> = (0..n)
        .map(|_| {
            let (start, db) = (start.clone(), home.db());
            std::thread::spawn(move || {
                start.wait();
                Storage::open(&db).err().map(|error| format!("{error:#}"))
            })
        })
        .collect();
    let done = threads.into_iter().map(|thread| thread.join().unwrap());
    done.flatten().collect()
}

fn rounds(usual: usize) -> usize {
    let asked = std::env::var("CSR_SETUP_ROUNDS").ok();
    asked.and_then(|n| n.parse().ok()).unwrap_or(usual)
}

#[test]
fn a_new_store_opened_by_many_at_once_is_made_once() {
    let expected = whole(&Home::new());
    let mut failed = Vec::new();
    for round in 0..rounds(25) {
        let home = Home::new();
        let errors = together(&home, 8);
        failed.extend(errors.into_iter().map(|e| format!("round {round}: {e}")));
        assert_eq!(names(&home.db()), expected, "round {round}: {failed:#?}");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_store_of_10_1_5_opened_by_many_at_once_is_upgraded_once() {
    let expected = whole(&Home::older());
    let mut failed = Vec::new();
    for round in 0..rounds(25) {
        let home = Home::older();
        let errors = together(&home, 8);
        failed.extend(errors.into_iter().map(|e| format!("round {round}: {e}")));
        assert_eq!(names(&home.db()), expected, "round {round}: {failed:#?}");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_store_with_a_long_upgrade_opened_by_many_at_once_is_upgraded_once() {
    let expected = whole(&Home::much_older());
    let mut failed = Vec::new();
    for round in 0..rounds(12) {
        let home = Home::much_older();
        let errors = together(&home, 8);
        failed.extend(errors.into_iter().map(|e| format!("round {round}: {e}")));
        assert_eq!(names(&home.db()), expected, "round {round}: {failed:#?}");
        let db = Connection::open(home.db()).unwrap();
        let found = "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'store'";
        let found: i64 = db.query_row(found, [], |row| row.get(0)).unwrap();
        assert_eq!(found, 2000, "round {round}: {failed:#?}");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn servers_started_together_on_a_new_store_all_answer() {
    for round in 0..rounds(4) {
        let home = Home::new();
        let servers: Vec<_> = (0..4).map(|_| Server::start(&home)).collect();
        for server in servers {
            if server.answer(1, Duration::from_secs(20)).is_none() {
                panic!("round {round}: no answer. {}", server.error());
            }
        }
    }
}

/// Codex gives a server ten seconds. Here another program holds the older store for longer than
/// SQLite waits.
#[test]
fn a_server_answers_while_its_store_is_being_upgraded_and_works_afterwards() {
    let home = Home::older();
    let other = Connection::open(home.db()).unwrap();
    // Something to be done for certain, whatever 10.1.5 had.
    other
        .execute_batch("DROP TABLE legacy_import_frontier; BEGIN IMMEDIATE")
        .unwrap();
    let began = Instant::now();
    let mut server = Server::start(&home);
    let Some(hello) = server.answer(1, Duration::from_secs(9)) else {
        panic!("no answer to initialize. {}", server.error());
    };
    assert_eq!(hello["result"]["serverInfo"]["name"], "csr-engine");
    server.say(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    server.say(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let tools = server.answer(2, Duration::from_secs(9)).expect("the tools");
    let tools = tools["result"]["tools"].as_array().unwrap().len();
    assert!(tools >= 10, "{tools}");
    server.say(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"get_recent_work","arguments":{}}}));
    std::thread::sleep(Duration::from_secs(7).saturating_sub(began.elapsed()));
    assert!(server.child.try_wait().unwrap().is_none(), "it ended");
    other.execute_batch("ROLLBACK").unwrap();
    let worked = server.answer(3, Duration::from_secs(30)).expect("the call");
    assert_ne!(worked["result"]["isError"], true, "{worked}");
    assert!(worked["error"].is_null(), "{worked}");
}

/// The lock goes with its program, and what it had done is not in the way.
#[test]
fn a_program_killed_in_the_middle_leaves_a_store_that_opens() {
    for older in [false, true] {
        let home = || match older {
            true => Home::much_older(),
            false => Home::new(),
        };
        let expected = whole(&home());
        for round in 0..rounds(12) as u64 {
            let home = home();
            let mut server = Server::start(&home);
            std::thread::sleep(Duration::from_millis(5 + 9 * (round % 40)));
            server.child.kill().unwrap();
            server.child.wait().unwrap();
            let began = Instant::now();
            Storage::open(&home.db()).unwrap();
            assert!(began.elapsed() < Duration::from_secs(4), "it was held");
            assert_eq!(names(&home.db()), expected, "round {round}, older {older}");
        }
    }
}

/// `CSR_OPEN_STORE=path cargo test --test store_setup -- --ignored open_cost --nocapture`: what
/// opening a current store takes. A copy of a real store, or a new one without the variable.
#[test]
#[ignore = "a measurement"]
fn open_cost() {
    let home = Home::new();
    let asked = std::env::var_os("CSR_OPEN_STORE").map(PathBuf::from);
    let db = asked.unwrap_or_else(|| home.db());
    drop(Storage::open(&db).unwrap());
    let mut took: Vec<_> = (0..500)
        .map(|_| {
            let began = Instant::now();
            drop(Storage::open(&db).unwrap());
            began.elapsed()
        })
        .collect();
    took.sort();
    println!("open: p50 {:?} p95 {:?}", took[250], took[475]);
}

#[test]
fn a_current_store_waits_for_nobody() {
    let home = Home::new();
    whole(&home);
    let lock = home.db().with_file_name("store-setup.lock");
    let lock = fs::File::create(lock).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let writer = Connection::open(home.db()).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let began = Instant::now();
    Storage::open(&home.db()).unwrap();
    assert!(began.elapsed() < Duration::from_secs(3));
}

//! The compactor on a made thread: a rollout file, and a server that answers as Codex 0.180.0 did.

use super::{
    rollout::{self},
    server::{Sent, Server, Socket, Status},
    *,
};
use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
};

const THREAD: &str = "01a2ae3a-c318-79f3-bfc5-b760e8094fbe";
const WINDOW: f64 = 258_400.;

fn stamp(at: f64) -> String {
    chrono::DateTime::from_timestamp_millis((at * 1000.) as i64)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A thread on disk.
struct Thread {
    _dir: tempfile::TempDir,
    files: Files,
    home: PathBuf,
    rollout: PathBuf,
}

impl Thread {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        let home = dir.path().join("codex");
        let day = home.join("sessions/2026/12/25");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(&paths.keep).unwrap();
        let rollout = day.join(format!("rollout-2026-12-25T09-23-36-{THREAD}.jsonl"));
        std::fs::write(&rollout, "").unwrap();
        let files = Files::new(&paths, THREAD).unwrap();
        let this = Self {
            _dir: dir,
            files,
            home,
            rollout,
        };
        this.line("session_meta", json!({"id": THREAD, "cwd": "/w/demo"}));
        this.files
            .update(|s| {
                s["rollout"] = json!(this.rollout);
                s["codex_home"] = json!(this.home);
                s["stop_at"] = json!(1.);
            })
            .unwrap();
        this
    }
    fn line_at(&self, at: f64, kind: &str, payload: Value) {
        // Codex's own order: the reader judges a huge record by its first bytes.
        let line = format!(
            r#"{{"timestamp":"{}","type":"{kind}","payload":{payload}}}"#,
            stamp(at)
        );
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.rollout)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }
    fn line(&self, kind: &str, payload: Value) {
        self.line_at(paths::now(), kind, payload);
    }
    fn tokens(&self, used: f64) {
        self.line(
            "event_msg",
            json!({"type": "token_count", "info": {"last_token_usage": {"total_tokens": used},
                "model_context_window": WINDOW}}),
        );
    }
    /// A person's turn of three requests that ended with `used` tokens in context.
    fn turn(&self, id: &str, asked: &str, answer: &str, used: f64) {
        self.line(
            "event_msg",
            json!({"type": "task_started", "turn_id": id, "model_context_window": WINDOW}),
        );
        self.line(
            "event_msg",
            json!({"type": "item_completed", "turn_id": id,
                "item": {"type": "UserMessage", "content": [{"type": "text", "text": asked}]}}),
        );
        for part in [0.98, 0.99, 1.] {
            self.tokens(used * part);
        }
        self.line(
            "event_msg",
            json!({"type": "task_complete", "turn_id": id, "last_agent_message": answer}),
        );
    }
}

#[test]
fn both_bridge_wake_pointers_stay_out_of_compaction_requests() {
    let t = Thread::new();
    t.turn(
        "wake-old",
        "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID.",
        "done",
        20_000.,
    );
    t.turn(
        "wake-new",
        "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID and answer the sender.",
        "done",
        20_000.,
    );
    let personal = "CSR bridge item b1_0123456789abcdef is pending. Please explain the item.";
    t.turn("human", personal, "done", 20_000.);
    let facts = rollout::read(&t.rollout).unwrap();
    assert_eq!(facts.first_said.as_deref(), Some(personal));
    assert_eq!(
        facts.said.iter().map(String::as_str).collect::<Vec<_>>(),
        vec![personal]
    );
}

/// Read one masked client frame.
fn client_frame(stream: &mut impl Read) -> Value {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head[1] & 0x80, 0x80, "a client masks");
    let len = match head[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            stream.read_exact(&mut b).unwrap();
            usize::from(u16::from_be_bytes(b))
        }
        n => usize::from(n),
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).unwrap();
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).unwrap();
    for (i, b) in body.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    serde_json::from_slice(&body).unwrap_or(Value::Null)
}

/// `body` as server frames, cut in two when it can be.
fn server_frames(body: &str) -> Vec<u8> {
    let bytes = body.as_bytes();
    let (a, b) = bytes.split_at(bytes.len() / 2);
    let mut out = vec![0x89, 0]; // a ping first: it must not stand in the way
    for (first, part) in [(0x01u8, a), (0x80, b)] {
        out.push(first);
        if part.len() < 126 {
            out.push(part.len() as u8);
        } else {
            out.push(126);
            out.extend((part.len() as u16).to_be_bytes());
        }
        out.extend(part);
    }
    out
}

#[test]
fn the_socket_speaks_to_the_owning_server_and_asks_state_last() {
    // A short path: a Unix socket's name holds about 100 bytes.
    let dir = tempfile::Builder::new()
        .prefix("cc")
        .tempdir_in("/tmp")
        .unwrap();
    let home = dir.path().to_path_buf();
    std::fs::create_dir_all(home.join("app-server-control")).unwrap();
    let real = home.join("s");
    let listener = UnixListener::bind(&real).unwrap();
    std::os::unix::fs::symlink(
        &real,
        home.join("app-server-control/app-server-control.sock"),
    )
    .unwrap();
    let served = home.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut hello = vec![];
        while !hello.ends_with(b"\r\n\r\n") {
            let mut b = [0u8; 1];
            stream.read_exact(&mut b).unwrap();
            hello.push(b[0]);
        }
        stream
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .unwrap();
        let mut asked = vec![];
        while asked.last().map(String::as_str) != Some("thread/compact/start") {
            let request = client_frame(&mut stream);
            let Some(method) = request["method"].as_str() else {
                continue; // the pong
            };
            asked.push(method.to_owned());
            let result = match method {
                "initialize" => json!({ "codexHome": served }),
                "thread/turns/list"
                    if request["params"]["threadId"] == "stopped-loaded"
                        || request["params"]["threadId"] == "stopped-unloaded" =>
                {
                    assert_eq!(request["params"]["limit"], 1);
                    json!({"data": [{"id": "t-stop", "status": "interrupted"}]})
                }
                "thread/turns/list" if request["params"]["threadId"] == "in-progress" => {
                    assert_eq!(request["params"]["limit"], 1);
                    json!({"data": [{"id": "t-running", "status": "inProgress"}]})
                }
                "thread/turns/list" => json!({"data": [{"id": "t2", "status": "completed"}]}),
                "thread/loaded/list" => {
                    json!({"data": [THREAD, "busy", "just-unloaded", "stopped-loaded", "in-progress", "turn-list-fails"]})
                }
                "thread/read" if request["params"]["threadId"] == "busy" => {
                    json!({"thread": {"status": {"type": "active"}}})
                }
                "thread/read" if request["params"]["threadId"] == "just-unloaded" => {
                    json!({"thread": {"status": {"type": "notLoaded"}}})
                }
                "thread/read" => json!({"thread": {"status": {"type": "idle"}}}),
                _ => json!({}),
            };
            if request["id"].is_number() {
                let noise = json!({"method": "thread/status/changed", "params": {}}).to_string();
                stream.write_all(&server_frames(&noise)).unwrap();
                let said = if method == "thread/turns/list" && request["params"]["threadId"] == "turn-list-fails" {
                    json!({"id": request["id"], "error": {"code": -32603, "message": "turn list failed"}})
                } else {
                    json!({"id": request["id"], "result": result})
                }.to_string();
                stream.write_all(&server_frames(&said)).unwrap();
            }
        }
        asked
    });
    let mut socket = Socket::open(&home).unwrap();
    assert!(!socket.wakeable_thread("closed").unwrap());
    assert!(!socket.wakeable_thread("busy").unwrap());
    assert!(socket.wakeable_thread(THREAD).unwrap());
    assert_eq!(socket.wake_thread_status("closed").unwrap(), None);
    assert_eq!(socket.wake_thread_status("just-unloaded").unwrap(), None);
    assert_eq!(
        socket.wake_thread_status("busy").unwrap(),
        Some(Status::Working)
    );
    assert_eq!(
        socket.wake_thread_status(THREAD).unwrap(),
        Some(Status::Idle)
    );
    assert_eq!(
        socket.wake_thread_state("stopped-loaded").unwrap(),
        (Some(Status::Idle), true)
    );
    assert_eq!(
        socket.wake_thread_state("stopped-unloaded").unwrap(),
        (None, true)
    );
    assert_eq!(
        socket.wake_thread_state("in-progress").unwrap(),
        (Some(Status::Idle), false)
    );
    assert_eq!(
        socket.wake_thread_state("turn-list-fails").unwrap(),
        (Some(Status::Idle), false)
    );
    assert_eq!(
        socket.wake_thread_state(THREAD).unwrap(),
        (Some(Status::Idle), false)
    );
    assert_eq!(
        socket
            .compact_if_idle(THREAD, Some("t1"), &|| false)
            .unwrap(),
        Sent::Refused("a turn started")
    );
    assert_eq!(
        socket
            .compact_if_idle(THREAD, Some("t2"), &|| true)
            .unwrap(),
        Sent::Refused("Codex compacted first")
    );
    assert_eq!(
        socket
            .compact_if_idle(THREAD, Some("t2"), &|| false)
            .unwrap(),
        Sent::Started
    );
    let asked = server.join().unwrap();
    assert_eq!(
        asked
            .iter()
            .filter(|method| *method == "initialize")
            .count(),
        1
    );
    assert!(asked
        .windows(3)
        .any(|calls| calls == ["thread/loaded/list", "thread/read", "thread/turns/list"]));
    assert!(asked
        .windows(2)
        .any(|calls| calls == ["thread/loaded/list", "thread/turns/list"]));
    assert_eq!(
        asked[asked.len() - 3..],
        ["thread/turns/list", "thread/read", "thread/compact/start"]
    );
    assert_eq!(
        asked
            .iter()
            .filter(|m| *m == "thread/compact/start")
            .count(),
        1
    );
}

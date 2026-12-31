//! The one control CSR uses on a Codex thread: the app-server that already owns it.
//!
//! A Codex terminal starts (or joins) one local app-server for its `CODEX_HOME`, which listens on
//! `app-server-control/app-server-control.sock`: a WebSocket over a Unix socket, one JSON-RPC
//! message a text frame (measured on Codex 0.180.0). CSR connects there as one more client. It
//! never starts a server and never resumes a thread, so a thread this server does not hold (a
//! `--no-daemon` terminal, the desktop app, an older Codex) has no control here, and the caller
//! says so.
//!
//! `thread/compact/start` on a thread that is working stops that turn (measured: the terminal
//! says "Conversation interrupted"). So [`Server::compact_if_idle`] reads the thread's state on
//! the same connection right before it sends, and sends nothing unless it is idle.

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::{fs::FileTypeExt, fs::MetadataExt, net::UnixStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SOCKET: &str = "app-server-control/app-server-control.sock";
/// How long one answer may take.
const ANSWER: Duration = Duration::from_secs(4);
/// The largest message CSR reads.
const MESSAGE_MAX: usize = 16 * 1024 * 1024;
/// How many loaded threads are asked whether they are this thread's children.
const CHILDREN_MAX: usize = 48;

/// What a thread does now, in the server's own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working,
    /// It waits on the person: an approval or a question.
    Asking,
    /// Not this server's, or it failed.
    Away,
}

/// One look at a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub status: Status,
    /// The newest turn.
    pub turn: Option<String>,
    /// Threads this one started that still work.
    pub children: usize,
    /// Commands still running in the background.
    pub background: usize,
    /// Messages waiting to be sent.
    pub queued: usize,
}

/// A turn as the server lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub id: String,
    pub interrupted: bool,
}

/// What became of a request to compact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Started,
    /// Nothing was sent, and why.
    Refused(&'static str),
}

pub trait Server {
    fn look(&mut self, thread: &str) -> Result<Look>;
    /// Compact `thread` when it is idle, `turn` is still its newest one and `compacted` says that
    /// nobody compacted it meanwhile. A compaction is a turn of its own on this server, so the
    /// first two see Codex's own as well, running or done.
    fn compact_if_idle(
        &mut self,
        thread: &str,
        turn: Option<&str>,
        compacted: &dyn Fn() -> bool,
    ) -> Result<Sent>;
    /// The newest turns, newest first.
    fn turns(&mut self, thread: &str, limit: usize) -> Result<Vec<Turn>>;
    /// `model_auto_compact_token_limit`, when the person set one.
    fn limit(&mut self, cwd: &str) -> Result<Option<f64>>;
    /// CSR's compaction hooks that Codex will not run yet: the person has not trusted them.
    fn untrusted(&mut self, cwd: &str) -> Result<Vec<String>>;
}

/// The server's own error to one request, by its code.
#[derive(Debug)]
struct Refusal(i64);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the Codex server refused ({})", self.0)
    }
}

impl std::error::Error for Refusal {}

pub struct Socket {
    stream: UnixStream,
    held: Vec<u8>,
    next: u64,
}

/// The live socket of the app-server of `codex_home`: a socket this user owns.
fn socket_of(codex_home: &Path) -> Result<PathBuf> {
    // The name is a link into /tmp: what it leads to must be this user's own socket.
    let path = codex_home.join(SOCKET).canonicalize()?;
    let meta = std::fs::metadata(&path)?;
    ensure!(meta.file_type().is_socket(), "not a socket");
    // SAFETY: getuid has no failure mode and touches no memory.
    ensure!(
        meta.uid() == unsafe { libc::getuid() },
        "another user's socket"
    );
    Ok(path)
}

impl Socket {
    /// A saved thread can be read after it closes. Its loaded status is a separate fact.
    pub(crate) fn wake_thread_status(&mut self, thread: &str) -> Result<Option<Status>> {
        let loaded = self.ask("thread/loaded/list", json!({}))?;
        let ids = loaded["data"]
            .as_array()
            .context("no loaded threads list")?;
        if !ids.iter().any(|id| id == thread) {
            return Ok(None);
        }
        let read = self.ask("thread/read", json!({"threadId": thread}))?;
        if read["thread"]["status"]["type"] == "notLoaded" {
            return Ok(None);
        }
        Ok(Some(status_of(&read["thread"])))
    }

    pub(crate) fn wake_thread_state(&mut self, thread: &str) -> Result<(Option<Status>, bool)> {
        let status = self.wake_thread_status(thread)?;
        // Without a reachable server or a successful turn list we cannot detect an Esc.
        let interrupted = matches!(status, None | Some(Status::Idle))
            && self
                .turns(thread, 1)
                .is_ok_and(|turns| turns.first().is_some_and(|turn| turn.interrupted));
        Ok((status, interrupted))
    }

    #[cfg(test)]
    pub(crate) fn wakeable_thread(&mut self, thread: &str) -> Result<bool> {
        Ok(self.wake_thread_status(thread)? == Some(Status::Idle))
    }

    pub fn open(codex_home: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket_of(codex_home)?)?;
        stream.set_write_timeout(Some(ANSWER))?;
        let mut this = Self {
            stream,
            held: vec![],
            next: 1,
        };
        this.upgrade()?;
        let hello = this.ask(
            "initialize",
            json!({
                "clientInfo": {"name": "csr-engine", "title": "Self-Reflect",
                    "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true},
            }),
        )?;
        let home = hello["codexHome"].as_str().context("no codexHome")?;
        ensure!(
            Path::new(home).canonicalize()? == codex_home.canonicalize()?,
            "the server serves another CODEX_HOME"
        );
        this.send(&json!({"method": "initialized"}))?;
        Ok(this)
    }

    fn upgrade(&mut self) -> Result<()> {
        let key = base64::engine::general_purpose::STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
        let hello = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        self.stream.write_all(hello.as_bytes())?;
        let until = Instant::now() + ANSWER;
        loop {
            if let Some(end) = self.held.windows(4).position(|w| w == b"\r\n\r\n") {
                ensure!(
                    self.held.starts_with(b"HTTP/1.1 101"),
                    "the server refused a WebSocket"
                );
                self.held.drain(..end + 4);
                return Ok(());
            }
            ensure!(self.held.len() < 16 * 1024, "no WebSocket answer");
            self.fill(until)?;
        }
    }

    fn fill(&mut self, until: Instant) -> Result<()> {
        let left = until.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "the Codex server did not answer in time");
        self.stream.set_read_timeout(Some(left))?;
        let mut chunk = [0u8; 32 * 1024];
        match self.stream.read(&mut chunk) {
            Ok(0) => bail!("the Codex server closed"),
            Ok(n) => {
                self.held.extend_from_slice(&chunk[..n]);
                Ok(())
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => Ok(()),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Err(anyhow!("the Codex server did not answer in time"))
            }
            Err(e) => Err(e.into()),
        }
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        let bytes = frame(1, message.to_string().as_bytes(), mask());
        Ok(self.stream.write_all(&bytes)?)
    }

    /// The next whole message; control frames are answered on the way.
    fn message(&mut self, until: Instant) -> Result<Vec<u8>> {
        let mut whole = vec![];
        loop {
            let Some((head, used)) = parse_head(&self.held)? else {
                self.fill(until)?;
                continue;
            };
            ensure!(
                head.len <= MESSAGE_MAX && whole.len() + head.len <= MESSAGE_MAX,
                "the Codex server's answer is too large"
            );
            while self.held.len() < used + head.len {
                self.fill(until)?;
            }
            let body: Vec<u8> = self.held.drain(..used + head.len).skip(used).collect();
            match head.op {
                0..=2 => {
                    whole.extend(body);
                    if head.last {
                        return Ok(whole);
                    }
                }
                8 => bail!("the Codex server closed"),
                9 => {
                    // The answer CSR waits for may be here already: a pong that fails is no loss.
                    let pong = frame(10, &body, mask());
                    let _ = self.stream.write_all(&pong);
                }
                _ => (),
            }
        }
    }

    fn post(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    fn answer(&mut self, id: u64) -> Result<Value> {
        let until = Instant::now() + ANSWER;
        loop {
            let bytes = self.message(until)?;
            // Notices about any thread come between answers; none is needed.
            let Ok(mut said) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if said["id"].as_u64() != Some(id) || said.get("method").is_some() {
                continue;
            }
            if said.get("error").is_some_and(|e| !e.is_null()) {
                let code = said["error"]["code"].as_i64().unwrap_or_default();
                return Err(Refusal(code).into());
            }
            return Ok(said["result"].take());
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.post(method, params)?;
        self.answer(id)
    }

    fn count(&mut self, method: &str, thread: &str) -> Result<usize> {
        let said = self.ask(method, json!({ "threadId": thread }))?;
        Ok(said["data"].as_array().map_or(0, Vec::len))
    }

    fn children(&mut self, thread: &str) -> Result<usize> {
        let loaded = self.ask("thread/loaded/list", json!({}))?;
        let others: Vec<String> = loaded["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| *id != thread)
            .take(CHILDREN_MAX)
            .map(str::to_owned)
            .collect();
        let mut busy = 0;
        for id in others {
            // A thread that closed since the list is not running.
            let Ok(read) = self.ask("thread/read", json!({ "threadId": id })) else {
                continue;
            };
            let read = &read["thread"];
            let mine = read["parentThreadId"] == thread
                || read["source"]["subAgent"]["thread_spawn"]["parent_thread_id"] == thread;
            busy += usize::from(mine && read["status"]["type"] == "active");
        }
        Ok(busy)
    }
}

pub(super) fn status_of(thread: &Value) -> Status {
    let status = &thread["status"];
    match status["type"].as_str() {
        Some("idle") => Status::Idle,
        Some("active") => {
            if status["activeFlags"]
                .as_array()
                .is_some_and(|flags| !flags.is_empty())
            {
                Status::Asking
            } else {
                Status::Working
            }
        }
        _ => Status::Away,
    }
}

pub(super) fn turns_of(said: &Value) -> Vec<Turn> {
    said["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|turn| {
            Some(Turn {
                id: turn["id"].as_str()?.to_owned(),
                interrupted: turn["status"] == "interrupted",
            })
        })
        .collect()
}

fn turns_params(thread: &str, limit: usize) -> Value {
    json!({"threadId": thread, "limit": limit, "sortDirection": "desc", "itemsView": "notLoaded"})
}

impl Server for Socket {
    fn look(&mut self, thread: &str) -> Result<Look> {
        let read = self.ask("thread/read", json!({ "threadId": thread }))?;
        let status = status_of(&read["thread"]);
        if status == Status::Away {
            return Ok(Look {
                status,
                turn: None,
                children: 0,
                background: 0,
                queued: 0,
            });
        }
        Ok(Look {
            status,
            turn: self.turns(thread, 1)?.into_iter().next().map(|t| t.id),
            children: self.children(thread)?,
            background: self.count("thread/backgroundTerminals/list", thread)?,
            queued: self.count("thread/queue/list", thread)?,
        })
    }

    fn compact_if_idle(
        &mut self,
        thread: &str,
        turn: Option<&str>,
        compacted: &dyn Fn() -> bool,
    ) -> Result<Sent> {
        // One question at a time (the server answers two together in any order), the state last:
        // nothing stands between its answer and the request but this function. The protocol has
        // no request that compacts only an idle thread, so a turn that starts in that last
        // moment is still stopped: `runner` looks for one afterwards and says so.
        let newest = self.turns(thread, 1)?;
        if compacted() {
            return Ok(Sent::Refused("Codex compacted first"));
        }
        if newest.first().map(|t| t.id.as_str()) != turn {
            return Ok(Sent::Refused("a turn started"));
        }
        let state = self.ask("thread/read", json!({ "threadId": thread }))?;
        match status_of(&state["thread"]) {
            Status::Idle => (),
            Status::Asking => return Ok(Sent::Refused("Codex waits for your answer")),
            Status::Working => return Ok(Sent::Refused("a turn started")),
            Status::Away => return Ok(Sent::Refused("Codex closed the session")),
        }
        let sent = self.post("thread/compact/start", json!({ "threadId": thread }))?;
        Ok(match self.answer(sent) {
            Err(error) if error.is::<Refusal>() => Sent::Refused("Codex refused"),
            // No answer says nothing of whether it runs: the rollout does.
            _ => Sent::Started,
        })
    }

    fn turns(&mut self, thread: &str, limit: usize) -> Result<Vec<Turn>> {
        let said = self.ask("thread/turns/list", turns_params(thread, limit))?;
        Ok(turns_of(&said))
    }

    fn limit(&mut self, cwd: &str) -> Result<Option<f64>> {
        let said = self.ask("config/read", json!({"cwd": cwd, "includeLayers": false}))?;
        Ok(said["config"]["model_auto_compact_token_limit"]
            .as_f64()
            .filter(|n| *n > 0.))
    }

    fn untrusted(&mut self, cwd: &str) -> Result<Vec<String>> {
        let said = self.ask("hooks/list", json!({ "cwds": [cwd] }))?;
        Ok(untrusted_of(&said))
    }
}

pub(super) fn untrusted_of(said: &Value) -> Vec<String> {
    let folders = said["data"].as_array().into_iter().flatten();
    let mut out: Vec<String> = folders
        .flat_map(|folder| folder["hooks"].as_array().into_iter().flatten())
        .filter(|hook| {
            matches!(
                hook["eventName"].as_str(),
                Some("preCompact" | "postCompact" | "sessionStart")
            ) && hook["command"]
                .as_str()
                .is_some_and(crate::uninstall::is_csr_bridge_hook_command)
                && (hook["enabled"] == false
                    || !matches!(
                        hook["trustStatus"].as_str(),
                        Some("trusted" | "managed") | None
                    ))
        })
        .filter_map(|hook| hook["eventName"].as_str().map(str::to_owned))
        .collect();
    out.dedup();
    out
}

// ---------------------------------------------------------------- frames (RFC 6455)

struct Head {
    op: u8,
    last: bool,
    len: usize,
}

fn mask() -> [u8; 4] {
    let id = uuid::Uuid::new_v4();
    let b = id.as_bytes();
    [b[0], b[1], b[2], b[3]]
}

pub(super) fn frame(op: u8, body: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x80 | op];
    match body.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= usize::from(u16::MAX) => {
            out.push(0x80 | 126);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend((n as u64).to_be_bytes());
        }
    }
    out.extend(mask);
    out.extend(body.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// The header at the front of `held` and its length; none while it is not whole.
fn parse_head(held: &[u8]) -> Result<Option<(Head, usize)>> {
    let [first, second, ..] = *held else {
        return Ok(None);
    };
    ensure!(second & 0x80 == 0, "a server frame came masked");
    let (len, used) = match second & 0x7f {
        126 => match held.get(2..4) {
            Some(b) => (u16::from_be_bytes([b[0], b[1]]).into(), 4),
            None => return Ok(None),
        },
        127 => match held.get(2..10).and_then(|b| b.try_into().ok()) {
            Some(b) => (usize::try_from(u64::from_be_bytes(b))?, 10),
            None => return Ok(None),
        },
        n => (usize::from(n), 2),
    };
    let head = Head {
        op: first & 0x0f,
        last: first & 0x80 != 0,
        len,
    };
    Ok(Some((head, used)))
}

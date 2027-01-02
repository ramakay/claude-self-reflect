//! herdr's event stream: the pane ends with its agent's pane, and draws when its status moves.
//!
//! On by default whenever herdr's `HERDR_SOCKET_PATH` is set; `CSR_PANE_HERDR_EVENTS=0` turns it
//! off (any other value, or none, leaves it on). A thread subscribes over herdr's socket (newline
//! JSON), and keeps two facts for the watch loop:
//!
//! - wake: the agent's status changed (draw soon).
//! - gone: the agent pane closed or exited, and so does this pane. An event says so; and since a
//!   stream that was lost or reconnected replays nothing, each new subscription is followed by one
//!   `session.snapshot`, and an agent pane that is not in it counts as gone too.
//!
//! There is no "hidden": herdr says which tab its default focus is on, but each attached client
//! has a place of its own and the API does not list them, so a tab that is not the default focus
//! may be in front of someone. A pane that cannot know draws as it would without events; its own
//! gates keep a quiet one cheap.
//!
//! It fails open. A socket that is missing or refuses, an error or garbage answer to the
//! subscription, `events_lost`, an EOF, or a line too long to be herdr's drops the thread back to
//! plain polling, and it reconnects with a growing wait. Nothing it does can block or panic the
//! pane: the work is on its own thread, and leaving does not wait for it.
use super::{bell, send};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, ErrorKind, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// The wait before the first reconnect, and the most it grows to.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(10);
/// How long a snapshot read waits before the thread checks its stop flag and deadline.
const TICK: Duration = Duration::from_millis(250);
// A blocked subscription read wakes as soon as an event arrives. Only the idle stop-flag
// check needs a timer; it need not wake four times per second.
const EVENT_IDLE: Duration = Duration::from_secs(1);
const IO_LIMIT: Duration = Duration::from_secs(2);

/// The longest line read from herdr. A snapshot of a big session is far below it; a stream that
/// goes past it without a newline is not herdr.
const LINE_LIMIT: u64 = 4 << 20;

/// The socket, when herdr is there and the kill switch (`CSR_PANE_HERDR_EVENTS=0`) is not set.
pub fn config(var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if var("CSR_PANE_HERDR_EVENTS").as_deref() == Some("0") {
        return None;
    }
    var("HERDR_SOCKET_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The layout is a read-only socket request. The CLI is still used if the local API is absent or
/// cannot say, so older herdr releases and installations without a socket work as before.
pub(super) fn pane_layout(pane: &str) -> Option<String> {
    let socket = config(|name| std::env::var(name).ok())?;
    pane_layout_at(&socket, pane)
}

fn pane_layout_at(socket: &Path, pane: &str) -> Option<String> {
    const LIMIT: Duration = Duration::from_millis(150);
    let stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(LIMIT)).ok()?;
    stream.set_write_timeout(Some(LIMIT)).ok()?;
    let request = json!({"id":"csr-layout", "method":"pane.layout", "params":{"pane_id":pane}});
    (&stream)
        .write_all(format!("{request}\n").as_bytes())
        .ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let until = Instant::now() + LIMIT;
    loop {
        match read_some(&mut reader, &mut line).ok()? {
            Got::Line => break,
            Got::Part if Instant::now() < until => (),
            _ => return None,
        }
    }
    let value: Value = serde_json::from_slice(&line).ok()?;
    if value["id"] != "csr-layout" || !value["result"]["layout"].is_object() {
        return None;
    }
    String::from_utf8(line).ok()
}

#[derive(Default)]
struct Shared {
    status: AtomicBool,
    /// The agent's last reported status is "working".
    working: AtomicBool,
    gone: AtomicBool,
    stop: AtomicBool,
    /// The tab herdr brought to the front, until `take_focus` hands it on, and the last one known.
    focus: std::sync::Mutex<Front>,
}
#[derive(Default)]
struct Front {
    fresh: Option<String>,
    known: Option<String>,
}
impl Shared {
    fn front(&self, tab: &str) {
        if let Ok(mut front) = self.focus.lock() {
            front.fresh = Some(tab.to_owned());
            front.known = Some(tab.to_owned());
        }
        bell::ring();
    }
    /// The same from a snapshot: a panel can start while another tab is in front, and a switch
    /// can be missed. Only news is handed on.
    fn look_at_front(&self, seen: Option<&Value>) {
        let Some(tab) = seen.and_then(|seen| seen["focused_tab_id"].as_str()) else {
            return;
        };
        let known = |front: &Front| front.known.as_deref() == Some(tab);
        if !self.focus.lock().is_ok_and(|front| known(&front)) {
            self.front(tab);
        }
    }
}
/// How often the tab in front is asked for, besides what herdr tells.
const LOOK_AT_FRONT: Duration = Duration::from_secs(60);

pub struct Watcher {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
/// A second opinion on "the agent pane is not in herdr's snapshot": true when the pane is still
/// there. herdr can change a pane's id (a move to another workspace) and keeps the old one as an
/// alias, so absence from the snapshot alone does not say the pane ended.
type StillThere = Arc<dyn Fn(&str) -> bool + Send + Sync>;

impl Watcher {
    /// A watcher of herdr's events, when herdr is there and it is not switched off. `agent` is the pane given on the
    /// command line; without one it is the left neighbour, found in the thread.
    pub fn from_env(agent: Option<String>) -> Option<Self> {
        let socket = config(|name| std::env::var(name).ok())?;
        let still_there: StillThere = Arc::new(|pane| {
            (send::herdr(&["pane", "get", pane]))
                .and_then(|said| serde_json::from_str::<Value>(&said).ok())
                .is_some_and(|said| said["result"]["pane"].is_object())
        });
        Some(Self::start_with(
            socket,
            move || send::agent_pane(agent.as_deref()),
            still_there,
        ))
    }

    pub fn start(socket: PathBuf, agent: impl FnOnce() -> Option<String> + Send + 'static) -> Self {
        Self::start_with(socket, agent, Arc::new(|_| false))
    }

    fn start_with(
        socket: PathBuf,
        agent: impl FnOnce() -> Option<String> + Send + 'static,
        still_there: StillThere,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        // A thread that cannot be made leaves a watcher that sees nothing: the pane polls.
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("herdr-events".into())
                .spawn(move || run(&shared, &socket, agent().as_deref(), &*still_there))
                .ok()
        };
        Self { shared, thread }
    }

    /// The agent pane is closed or exited.
    pub fn agent_gone(&self) -> bool {
        self.shared.gone.load(Ordering::Relaxed)
    }
    /// The agent's last status event said it is working.
    pub fn working(&self) -> bool {
        self.shared.working.load(Ordering::Relaxed)
    }
    /// The agent's status changed since the last call.
    pub fn take_status(&self) -> bool {
        self.shared.status.swap(false, Ordering::Relaxed)
    }
    /// The tab that came to the front since the last call: a switch of tabs or of workspaces.
    pub fn take_focus(&self) -> Option<String> {
        self.shared.focus.lock().ok()?.fresh.take()
    }
}
impl Drop for Watcher {
    /// The thread sees the flag within an idle read and ends on its own: leaving does not wait for a
    /// herdr that is slow to answer.
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        drop(self.thread.take());
    }
}

fn subscription(agent: Option<&str>) -> String {
    let mut subscriptions = vec![];
    if let Some(agent) = agent {
        subscriptions.push(json!({ "type": "pane.agent_status_changed", "pane_id": agent }));
    }
    subscriptions.push(json!({ "type": "pane.closed" }));
    subscriptions.push(json!({ "type": "pane.exited" }));
    subscriptions.push(json!({ "type": "tab.focused" }));
    json!({
        "id": "csr",
        "method": "events.subscribe",
        "params": { "subscriptions": subscriptions },
    })
    .to_string()
}

fn run(shared: &Shared, socket: &Path, agent: Option<&str>, still_there: &dyn Fn(&str) -> bool) {
    let mut wait = RETRY;
    while !shared.stop.load(Ordering::Relaxed) && !shared.gone.load(Ordering::Relaxed) {
        let started = session(shared, socket, agent, still_there);
        wait = if matches!(started, Ok(true)) {
            RETRY
        } else {
            (wait * 2).min(RETRY_MAX)
        };
        let until = Instant::now() + wait;
        while Instant::now() < until && !shared.stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What one read from the stream brought.
enum Got {
    /// A whole line is in the buffer.
    Line,
    /// Some of one.
    Part,
    /// The stream ended.
    End,
}

/// One read from `reader` into `line`, up to the end of a line. It never reads twice, so the
/// caller looks at its stop flag between reads however slowly or quickly bytes arrive, and it
/// refuses a line past `LINE_LIMIT`.
fn read_some(reader: &mut BufReader<UnixStream>, line: &mut Vec<u8>) -> std::io::Result<Got> {
    let buffered = reader.fill_buf()?;
    if buffered.is_empty() {
        return Ok(Got::End);
    }
    let (taken, whole) = match buffered.iter().position(|b| *b == b'\n') {
        Some(end) => (end + 1, true),
        None => (buffered.len(), false),
    };
    line.extend_from_slice(&buffered[..taken]);
    reader.consume(taken);
    if line.len() as u64 > LINE_LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(if whole { Got::Line } else { Got::Part })
}

/// After this many lines in a row that are not JSON the stream is not herdr.
const GARBAGE: usize = 64;

/// One subscription, until it ends. Ok(true): it was acknowledged before it ended.
fn session(
    shared: &Shared,
    socket: &Path,
    agent: Option<&str>,
    still_there: &dyn Fn(&str) -> bool,
) -> std::io::Result<bool> {
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(EVENT_IDLE))?;
    stream.set_write_timeout(Some(IO_LIMIT))?;
    (&stream).write_all(format!("{}\n", subscription(agent)).as_bytes())?;
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut started = false;
    let mut garbage = 0;
    let mut looked = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        if started && looked.elapsed() >= LOOK_AT_FRONT {
            looked = Instant::now();
            shared.look_at_front(snapshot(shared, socket).as_ref());
        }
        match read_some(&mut reader, &mut line) {
            Ok(Got::End) => return Ok(started),
            Ok(Got::Part) => (),
            Ok(Got::Line) => {
                let parsed = serde_json::from_slice::<Value>(&line);
                line.clear();
                garbage = if parsed.is_ok() { 0 } else { garbage + 1 };
                if garbage >= GARBAGE {
                    return Ok(false);
                }
                let value = parsed.unwrap_or(Value::Null);
                if !started {
                    if value["result"]["type"] != "subscription_started" {
                        return Ok(false);
                    }
                    started = true;
                    // The stream does not replay what happened while there was none: read the
                    // layout once now, after the subscription so nothing falls between.
                    let seen = snapshot(shared, socket);
                    shared.look_at_front(seen.as_ref());
                    if agent_pane_missing(seen.as_ref(), agent, still_there) {
                        shared.gone.store(true, Ordering::Relaxed);
                        return Ok(started);
                    }
                    continue;
                }
                // `events_lost`, or any other error: this subscription is over.
                if value["error"].is_object() {
                    return Ok(started);
                }
                if event(shared, &value, agent) {
                    return Ok(started);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            // A line too long, or the socket broke.
            Err(e) if e.kind() == ErrorKind::InvalidData => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(started)
}

/// How long the snapshot is waited for, all told.
const SNAPSHOT_LIMIT: Duration = Duration::from_secs(4);

/// True when herdr's snapshot is readable, the agent pane is not in it, and herdr does not know
/// the pane under another id either: closed or exited (herdr drops a pane that ends) while no
/// event reached us. Unreadable, or no agent to look for, is not missing.
fn agent_pane_missing(
    seen: Option<&Value>,
    agent: Option<&str>,
    still_there: &dyn Fn(&str) -> bool,
) -> bool {
    let Some(agent) = agent else {
        return false;
    };
    let panes = seen.and_then(|seen| seen["panes"].as_array());
    panes.is_some_and(|panes| !panes.iter().any(|pane| pane["pane_id"] == agent))
        && !still_there(agent)
}

/// What herdr has now: its panes, and the tab in front. None: unreadable.
fn snapshot(shared: &Shared, socket: &Path) -> Option<Value> {
    let stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(TICK)).ok()?;
    stream.set_write_timeout(Some(IO_LIMIT)).ok()?;
    (&stream)
        .write_all(b"{\"id\":\"csr-snapshot\",\"method\":\"session.snapshot\",\"params\":{}}\n")
        .ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let until = Instant::now() + SNAPSHOT_LIMIT;
    loop {
        if shared.stop.load(Ordering::Relaxed) || Instant::now() >= until {
            return None;
        }
        match read_some(&mut reader, &mut line) {
            Ok(Got::Line) => break,
            Ok(Got::Part) => (),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Ok(Got::End) | Err(_) => return None,
        }
    }
    let mut value: Value = serde_json::from_slice(&line).ok()?;
    Some(value["result"]["snapshot"].take())
}

/// True when the agent pane is gone.
fn event(shared: &Shared, value: &Value, agent: Option<&str>) -> bool {
    let name = value["event"].as_str().unwrap_or("").replace('.', "_");
    let pane = value["data"]["pane_id"].as_str();
    match name.as_str() {
        "pane_agent_status_changed" if pane.is_some() && pane == agent => {
            shared.working.store(
                value["data"]["agent_status"] == "working",
                Ordering::Relaxed,
            );
            shared.status.store(true, Ordering::Relaxed);
            bell::ring();
            false
        }
        "pane_closed" | "pane_exited" if pane.is_some() && pane == agent => {
            shared.gone.store(true, Ordering::Relaxed);
            true
        }
        "tab_focused" => {
            if let Some(tab) = value["data"]["tab_id"].as_str() {
                shared.front(tab);
            }
            false
        }
        _ => false,
    }
}

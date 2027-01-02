//! Routes what the relay posts to the handler for its hook key, by the hook's shape.
//!
//! The manifest says what each key is (`Shape`); `Table` says what the engine does for it. A
//! handler gets a `Ctx` (the conversation's host, the session, the store, `sid`, `cwd`) and
//! returns a `Reply`; the shape decides which fields of the reply reach the relay:
//!
//! | shape | `/event` replies | `/after` replies |
//! |---|---|---|
//! | Gate | `answer` or `next` (and `id` when it left something for `/after`) | `result` |
//! | Notify | `{}` at once; the handler runs on, its calls go out on stdout | nothing |
//! | Render | `tree` or nothing | nothing |
//! | Answer | `answer` | nothing |
//! | Start | nothing (session opened) | nothing |
//!
//! An unknown key, or a key with no handler, answers `{}`: the relay passes the call through.

use super::{
    host::{parse_results, BoxFuture, Clock, Host, Hub, RelayHost},
    manifest::{self, Shape},
    session::{Ext, SessionRef, Sessions},
    timers::{HubTimers, TimerWork, Timers},
};
use crate::companion::{app::compactor, store::Store, wake};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    fs::File,
    future::Future,
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};

pub const TOAST: &str = "CSR updated: run /reload-plugins";

/// The `CSR_RELAY_LOG` file: one JSON row per request, for measuring and for tests.
#[derive(Default)]
pub struct Log(Option<Mutex<File>>);

impl Log {
    pub fn to(file: File) -> Self {
        Self(Some(Mutex::new(file)))
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub fn row(&self, row: Value) {
        if let Some(file) = &self.0 {
            if let Ok(mut file) = file.lock() {
                let _ = writeln!(file, "{row}");
            }
        }
    }
}

/// Everything a handler may use.
#[derive(Clone)]
pub struct Ctx {
    pub host: Arc<dyn Host>,
    pub session: SessionRef,
    pub store: Arc<Store>,
    pub clock: Arc<dyn Clock>,
    pub log: Arc<Log>,
    pub sid: String,
    pub cwd: String,
    /// The conversation id; for a gate, what its `/after` names. Empty for a Notify handler.
    pub id: String,
    /// On `/after`: what this key's `/event` left (`Reply::left`), if anything.
    pub left: Option<Value>,
    /// On the start event: the relay posted it again after a respawn.
    pub respawn: bool,
    pub pid: u32,
    /// `/event` requests so far, this one included.
    pub events: u64,
    /// The engine's timers; `after` and `every` below give their work a context.
    pub timers: Arc<dyn Timers>,
    /// What `kept` holds, one for the whole process.
    pub module: Arc<Mutex<Ext>>,
}

impl Ctx {
    /// The process-wide state of type `T`, made with `Default` the first time it is asked for: what
    /// the TypeScript kept in module variables, which lived as long as the Claude Code process, as
    /// this engine child does. A `/clear` keeps it; a respawn starts it again. `f` runs under a
    /// lock, so it must not wait on anything: copy out what an `.await` needs.
    pub fn kept<T: Default + Send + 'static, R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut module = self.module.lock().unwrap_or_else(|e| e.into_inner());
        f(module.get::<T>())
    }

    /// The context a timer's run gets: this one on `host`, with no conversation of its own.
    fn on_timer<F, Fut>(&self, work: F) -> TimerWork
    where
        F: Fn(Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let base = Ctx {
            id: String::new(),
            left: None,
            respawn: false,
            ..self.clone()
        };
        Arc::new(move |host| {
            let cx = Ctx {
                host,
                ..base.clone()
            };
            Box::pin(work(cx))
        })
    }

    /// Run `work` once, `ms` from now (`$.clock.after`). The id cancels it.
    pub fn after<F, Fut>(&self, ms: f64, work: F) -> u64
    where
        F: Fn(Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.timers.after(ms, self.on_timer(work))
    }

    /// Run `work` every `ms` (`$.clock.every`). The id cancels it.
    pub fn every<F, Fut>(&self, ms: f64, work: F) -> u64
    where
        F: Fn(Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.timers.every(ms, self.on_timer(work))
    }
}

/// What a handler wants sent back. Which fields count depends on the hook's shape.
#[derive(Default, Debug, Clone)]
pub struct Reply {
    /// Return this instead of calling `next` (Gate, Answer).
    pub answer: Option<Value>,
    /// Call `next` with this event instead (Gate).
    pub next: Option<Value>,
    /// The plain element tree (Render).
    pub tree: Option<Value>,
    /// On `/after`: return this instead of what `next` returned (Gate).
    pub result: Option<Value>,
    /// Kept for this gate's `/after`, which reads it as `Ctx::left`.
    pub left: Option<Value>,
}

impl Reply {
    pub fn none() -> Self {
        Self::default()
    }
    pub fn answer(value: Value) -> Self {
        Self {
            answer: Some(value),
            ..Self::default()
        }
    }
    pub fn next(value: Value) -> Self {
        Self {
            next: Some(value),
            ..Self::default()
        }
    }
    pub fn tree(value: Value) -> Self {
        Self {
            tree: Some(value),
            ..Self::default()
        }
    }
    pub fn result(value: Value) -> Self {
        Self {
            result: Some(value),
            ..Self::default()
        }
    }
}

pub type Handler = Arc<dyn Fn(Ctx, Value) -> BoxFuture<Result<Reply>> + Send + Sync>;

/// Wrap an async closure as a `Handler`.
pub fn handler<F, Fut>(f: F) -> Handler
where
    F: Fn(Ctx, Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Reply>> + Send + 'static,
{
    Arc::new(move |cx, e| Box::pin(f(cx, e)))
}

/// What one feature does for one hook key.
#[derive(Clone)]
pub struct Entry {
    /// The feature module that registered it (`touch`, `carry`, ...), for logs and tests.
    pub feature: &'static str,
    /// `/event`: `e` is the event as Claude Code gave it.
    pub event: Option<Handler>,
    /// `/after`: `e` is what `next` returned.
    pub after: Option<Handler>,
}

/// The entries of every hook key, in the order they run.
///
/// Several features may act in one hook; `app::table()` registers them in the order the
/// TypeScript's handler runs its statement groups. How they compose depends on the hook's shape:
///
/// - Notify: `/event` runs every entry, in order; a failure is logged and the next one still
///   runs. No `/after`.
/// - Gate: `/event` runs the entries in order. The first `answer` ends the chain. A `next` is the
///   event of the entries after it, and the last one goes back. An entry's `left` reaches its own
///   `/after`, which runs every entry in order, each seeing the `result` the one before replaced.
/// - Render, Answer: exactly one entry per key (a second one panics in tests); its reply goes
///   back. No `/after`.
/// - Start, press: every entry, in order.
/// - Stream: no `/event` (the relay posts only `/after`); every entry runs, with `{ e, result }`.
#[derive(Default)]
pub struct Table {
    rows: HashMap<&'static str, Vec<Entry>>,
}

impl Table {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add `entry` after the ones `key` has.
    pub fn add(&mut self, key: &'static str, entry: Entry) {
        #[cfg(test)]
        {
            let one = matches!(
                manifest::find(key).map(|hook| hook.shape),
                Some(Shape::Render | Shape::Answer)
            );
            if one && self.rows.get(key).is_some_and(|row| !row.is_empty()) {
                panic!("{key} takes one entry; {} is a second", entry.feature);
            }
        }
        self.rows.entry(key).or_default().push(entry);
    }

    /// An entry that has an `/event` handler only.
    pub fn on(&mut self, key: &'static str, feature: &'static str, event: Handler) {
        self.add(
            key,
            Entry {
                feature,
                event: Some(event),
                after: None,
            },
        );
    }

    /// An entry that has both.
    pub fn gate(
        &mut self,
        key: &'static str,
        feature: &'static str,
        event: Handler,
        after: Handler,
    ) {
        self.add(
            key,
            Entry {
                feature,
                event: Some(event),
                after: Some(after),
            },
        );
    }

    /// An entry that has an `/after` handler only.
    pub fn after(&mut self, key: &'static str, feature: &'static str, after: Handler) {
        self.add(
            key,
            Entry {
                feature,
                event: None,
                after: Some(after),
            },
        );
    }

    /// The entries of `key`, in the order they run.
    pub fn entries(&self, key: &str) -> &[Entry] {
        self.rows.get(key).map_or(&[], Vec::as_slice)
    }

    /// The features that act in `key`, in the order they run.
    pub fn features(&self, key: &str) -> Vec<&'static str> {
        self.entries(key)
            .iter()
            .map(|entry| entry.feature)
            .collect()
    }

    /// Every key with an entry, in no set order.
    pub fn keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.rows.keys().copied()
    }
}

/// The key a button press is routed by; it is not a hook, so the manifest does not list it.
pub const PRESS: &str = "press";

/// What the engine does: every feature's entries, in `app::table()`'s order.
pub fn default_table() -> Table {
    crate::companion::app::table()
}

/// Run one entry's handler apart, so a panic in it is one entry's failure, not the chain's.
async fn guarded(
    key: &str,
    feature: &str,
    log: &Log,
    run: &Handler,
    cx: Ctx,
    e: Value,
) -> Option<Reply> {
    let work = tokio::spawn(run(cx, e));
    let failed = match work.await {
        Ok(Ok(reply)) => return Some(reply),
        Ok(Err(error)) => format!("{error:#}"),
        Err(error) => format!("panicked: {error}"),
    };
    log.row(json!({ "k": "error", "for": key, "feature": feature, "error": failed }));
    None
}

/// What each entry of a gate left, as the one value `Session::leave` keeps: `[[index, left]]`.
fn pack(lefts: Vec<(usize, Value)>) -> Option<Value> {
    if lefts.is_empty() {
        return None;
    }
    Some(Value::Array(
        lefts
            .into_iter()
            .map(|(at, left)| json!([at, left]))
            .collect(),
    ))
}

/// What entry number `at` left, out of what `pack` made.
fn unpack(packed: &Option<Value>, at: usize) -> Option<Value> {
    let rows = packed.as_ref()?.as_array()?;
    let row = rows.iter().find(|row| row[0].as_u64() == Some(at as u64))?;
    Some(row[1].clone())
}

/// `/event` for every entry of `key`, by the hook's shape.
async fn chain_event(key: &str, shape: Shape, entries: &[Entry], cx: Ctx, e: Value) -> Reply {
    let mut current = e;
    let mut rewritten = false;
    let mut lefts = Vec::new();
    for (at, entry) in entries.iter().enumerate() {
        let Some(run) = &entry.event else { continue };
        let own = Ctx {
            left: None,
            ..cx.clone()
        };
        let Some(reply) = guarded(key, entry.feature, &cx.log, run, own, current.clone()).await
        else {
            continue;
        };
        if !matches!(shape, Shape::Gate | Shape::Render | Shape::Answer) {
            continue;
        }
        if reply.answer.is_some() || reply.tree.is_some() {
            return reply;
        }
        if let Some(next) = reply.next {
            current = next;
            rewritten = true;
        }
        if let Some(left) = reply.left {
            lefts.push((at, left));
        }
    }
    Reply {
        next: rewritten.then_some(current),
        left: pack(lefts),
        ..Reply::none()
    }
}

/// `/after` for every entry of `key`: each one sees the result the one before replaced.
async fn chain_after(
    key: &str,
    shape: Shape,
    entries: &[Entry],
    cx: Ctx,
    result: Value,
    left: Option<Value>,
) -> Reply {
    let mut current = result;
    let mut replaced = false;
    for (at, entry) in entries.iter().enumerate() {
        let Some(run) = &entry.after else { continue };
        let own = Ctx {
            left: unpack(&left, at),
            ..cx.clone()
        };
        let Some(reply) = guarded(key, entry.feature, &cx.log, run, own, current.clone()).await
        else {
            continue;
        };
        if let (Shape::Gate, Some(result)) = (shape, reply.result) {
            current = result;
            replaced = true;
        }
    }
    Reply {
        result: replaced.then_some(current),
        ..Reply::none()
    }
}

pub struct App {
    pid: u32,
    hub: Arc<Hub>,
    sessions: Mutex<Sessions>,
    store: Arc<Store>,
    clock: Arc<dyn Clock>,
    log: Arc<Log>,
    table: Table,
    events: AtomicU64,
    warned: AtomicBool,
    timers: Arc<dyn Timers>,
    module: Arc<Mutex<Ext>>,
    /// Where the panes of this relay's sessions keep their pid files. Unset: no pane is woken.
    keep: OnceLock<PathBuf>,
}

/// A pane to wake once the hook that calls for it has been handled.
struct Wake {
    keep: PathBuf,
    sid: String,
    kind: wake::Kind,
}
impl Wake {
    fn send(self) {
        wake::notify(&self.keep, &self.sid, self.kind);
    }
}

impl App {
    pub fn new(
        hub: Arc<Hub>,
        store: Arc<Store>,
        clock: Arc<dyn Clock>,
        log: Arc<Log>,
        table: Table,
    ) -> Arc<Self> {
        Arc::new(Self {
            pid: std::process::id(),
            timers: HubTimers::new(hub.clone()),
            module: Arc::default(),
            hub,
            sessions: Mutex::new(Sessions::default()),
            store,
            clock,
            log,
            table,
            events: AtomicU64::new(0),
            warned: AtomicBool::new(false),
            keep: OnceLock::new(),
        })
    }

    /// Wake the panes whose pid files are under `keep` when a hook changes what they show.
    pub fn wake_panes_in(&self, keep: PathBuf) {
        let _ = self.keep.set(keep);
    }

    fn wake_for(&self, path: &str, key: &str, sid: &str) -> Option<Wake> {
        let keep = self.keep.get()?.clone();
        let kind = wake::classify(path, key)?;
        Some(Wake {
            keep,
            sid: sid.to_string(),
            kind,
        })
    }

    /// No conversation with the relay is parked waiting for its next step.
    pub fn idle(&self) -> bool {
        self.hub.waiting() == 0
    }
    pub fn log(&self) -> &Log {
        &self.log
    }

    pub fn session_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// One request from the relay. `/step` carries no `sid`; the rest open their session here.
    pub async fn handle(self: &Arc<Self>, path: &str, body: &Value) -> Value {
        if path == "/panel" {
            return self.panel(body).await;
        }
        self.check_version(body);
        if path == "/step" {
            let id = body.get("id").and_then(Value::as_str).unwrap_or("");
            return self.hub.step(id, parse_results(body)).await;
        }
        let text = |name: &str| {
            body.get(name)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let (sid, cwd) = (text("sid"), text("cwd"));
        let session = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.touch(&sid, &cwd, self.clock.now()).0
        };
        let events = if path == "/event" {
            self.events.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            self.events.load(Ordering::Relaxed)
        };
        let (key, mut e) = match path {
            "/press" => (PRESS.to_string(), body.clone()),
            _ => (text("k"), body.get("e").cloned().unwrap_or(Value::Null)),
        };
        // The seat of a call (a fork's `plugin` and `tier`) is on the hook's `next` in Claude Code,
        // not in the event; the relay posts it beside the event when it is set. Handlers read it as
        // `e["origin"]`, unless the event has an origin of its own (a prompt's).
        let seat = body.get("origin").filter(|seat| !seat.is_null());
        let seat = match (path, seat, e.as_object_mut()) {
            ("/event", Some(seat), Some(fields)) if !fields.contains_key("origin") => {
                fields.insert("origin".to_string(), seat.clone());
                Some(seat.clone())
            }
            _ => None,
        };
        let at = Request {
            sid,
            cwd,
            session,
            events,
            respawn: body.get("respawn").and_then(Value::as_bool) == Some(true),
        };
        match path {
            "/event" => without_seat(self.event(&key, e, at).await, seat),
            "/after" => {
                let id = body.get("id").and_then(Value::as_str).unwrap_or("");
                let left = at.session.lock().map_or(None, |mut s| s.take_left(id));
                let result = body.get("result").cloned().unwrap_or(Value::Null);
                // A stream's `/after` names what went in beside what came out.
                let told = match manifest::find(&key).map(|hook| hook.shape) {
                    Some(Shape::Stream) => json!({ "e": e, "result": result }),
                    _ => result,
                };
                self.after(&key, told, left, at).await
            }
            "/press" => self.press(e, at).await,
            _ => json!({}),
        }
    }

    /// The relay's version differs from this engine's: one toast, once. The engine's own version
    /// is the one the binary was built as: a binary replaced under a running relay is another.
    fn check_version(&self, body: &Value) {
        let sent = body.get("v").and_then(Value::as_str);
        if sent != Some(env!("CARGO_PKG_VERSION")) && !self.warned.swap(true, Ordering::Relaxed) {
            self.hub.detach(|host| {
                Box::pin(async move {
                    let _ = host.call("ui.toast", vec![json!(TOAST)]).await;
                })
            });
        }
    }

    fn ctx(&self, host: Arc<dyn Host>, at: &Request, id: &str, left: Option<Value>) -> Ctx {
        Ctx {
            host,
            session: at.session.clone(),
            store: self.store.clone(),
            clock: self.clock.clone(),
            log: self.log.clone(),
            sid: at.sid.clone(),
            cwd: at.cwd.clone(),
            id: id.to_string(),
            left,
            respawn: at.respawn,
            pid: self.pid,
            events: at.events,
            timers: self.timers.clone(),
            module: self.module.clone(),
        }
    }

    async fn event(&self, key: &str, e: Value, at: Request) -> Value {
        let Some(hook) = manifest::find(key) else {
            return json!({});
        };
        let wake = self.wake_for("/event", key, &at.sid);
        if hook.shape == Shape::Start {
            if let Ok(mut session) = at.session.lock() {
                session.interactive = e.get("isInteractive").and_then(Value::as_bool);
            }
        }
        let entries: Vec<Entry> = (self.table.entries(key).iter())
            .filter(|entry| entry.event.is_some())
            .cloned()
            .collect();
        if entries.is_empty() {
            return json!({});
        }
        if hook.shape == Shape::Notify {
            let cx_of = self.cx_maker(at);
            self.hub.detach(move |host| {
                Box::pin(async move {
                    // One host for the whole chain: its calls go out in the order the entries ran.
                    chain_event(hook.key, hook.shape, &entries, cx_of(host, ""), e).await;
                    if let Some(wake) = wake {
                        wake.send();
                    }
                })
            });
            return json!({});
        }
        let reply = self
            .converse(hook.key, hook.shape, false, entries, e, None, at)
            .await;
        if let Some(wake) = wake {
            wake.send();
        }
        reply
    }

    async fn after(&self, key: &str, result: Value, left: Option<Value>, at: Request) -> Value {
        let Some(hook) = manifest::find(key) else {
            return json!({});
        };
        let entries: Vec<Entry> = self.table.entries(key).to_vec();
        if entries.iter().all(|entry| entry.after.is_none()) {
            return json!({});
        }
        let wake = self.wake_for("/after", key, &at.sid);
        let reply = self
            .converse(hook.key, hook.shape, true, entries, result, left, at)
            .await;
        if let Some(wake) = wake {
            wake.send();
        }
        reply
    }

    async fn press(&self, e: Value, at: Request) -> Value {
        let entries: Vec<Entry> = (self.table.entries(PRESS).iter())
            .filter(|entry| entry.event.is_some())
            .cloned()
            .collect();
        if entries.is_empty() {
            return json!({});
        }
        self.converse(PRESS, Shape::Start, false, entries, e, None, at)
            .await
    }

    /// What a companion panel asks of a session of this engine: its compactor answers. Not a
    /// request of the relay: it opens no session, and its host calls go out as pushed lines.
    async fn panel(&self, body: &Value) -> Value {
        let sid = body["sid"].as_str().unwrap_or("");
        let found = (self.sessions.lock().unwrap_or_else(|e| e.into_inner())).get(sid);
        let Some(session) = found else {
            return json!({ "known": false });
        };
        let cwd = session.lock().map(|s| s.cwd.clone()).unwrap_or_default();
        let cx_of = self.cx_maker(Request {
            sid: sid.to_string(),
            cwd,
            session,
            events: self.events.load(Ordering::Relaxed),
            respawn: false,
        });
        let ask = body.clone();
        let work = move |host: Arc<RelayHost>| -> BoxFuture<Value> {
            let cx = cx_of(host, "");
            Box::pin(async move { compactor::panel::answer(&cx, &ask).await })
        };
        self.hub.converse(work).await
    }

    fn cx_maker(&self, at: Request) -> impl FnOnce(Arc<dyn Host>, &str) -> Ctx + Send + 'static {
        let base = self.ctx(Arc::new(NoHost), &at, "", None);
        move |host, id| Ctx {
            host,
            id: id.to_string(),
            ..base
        }
    }

    /// Run a key's entries as one conversation: their host calls become `{ id, calls }` replies.
    #[allow(clippy::too_many_arguments)]
    async fn converse(
        &self,
        key: &'static str,
        shape: Shape,
        after: bool,
        entries: Vec<Entry>,
        e: Value,
        left: Option<Value>,
        at: Request,
    ) -> Value {
        let cx_of = self.cx_maker(at);
        self.hub
            .converse(move |host| {
                Box::pin(async move {
                    let id = host.id().to_string();
                    let cx = cx_of(host, &id);
                    let session = cx.session.clone();
                    let reply = if after {
                        chain_after(key, shape, &entries, cx, e, left).await
                    } else {
                        chain_event(key, shape, &entries, cx, e).await
                    };
                    let keep = shape == Shape::Gate && !after && reply.answer.is_none();
                    if let (true, Some(value), Ok(mut session)) =
                        (keep, reply.left.clone(), session.lock())
                    {
                        session.leave(&id, value);
                    }
                    shaped(shape, after, &reply, &id)
                })
            })
            .await
    }
}

/// The reply with the seat the engine added to the event taken out of the `next` it carries: the
/// relay passes `next` on to Claude Code, and the seat was never part of the event.
fn without_seat(mut reply: Value, seat: Option<Value>) -> Value {
    let carried = reply.get_mut("next").and_then(Value::as_object_mut);
    if let (Some(seat), Some(next)) = (seat, carried) {
        if next.get("origin") == Some(&seat) {
            next.remove("origin");
        }
    }
    reply
}

struct Request {
    sid: String,
    cwd: String,
    session: SessionRef,
    events: u64,
    respawn: bool,
}

/// The reply fields the hook's shape allows.
fn shaped(shape: Shape, after: bool, reply: &Reply, id: &str) -> Value {
    let mut out = Map::new();
    let mut put = |name: &str, value: &Option<Value>| {
        if let Some(value) = value {
            out.insert(name.to_string(), value.clone());
        }
    };
    match (shape, after) {
        (Shape::Gate, false) => {
            if reply.answer.is_some() {
                put("answer", &reply.answer);
            } else {
                put("next", &reply.next);
                if reply.left.is_some() {
                    put("id", &Some(json!(id)));
                }
            }
        }
        (Shape::Gate, true) => put("result", &reply.result),
        (Shape::Render, false) => put("tree", &reply.tree),
        (Shape::Answer, false) => put("answer", &reply.answer),
        _ => (),
    }
    Value::Object(out)
}

/// A host for a context that has not met its conversation yet; never reached.
struct NoHost;

#[async_trait::async_trait]
impl Host for NoHost {
    async fn batch(
        &self,
        _calls: Vec<super::host::Call>,
    ) -> Result<Vec<std::result::Result<Value, String>>> {
        anyhow::bail!("no conversation")
    }
    fn detach(&self, _work: super::host::Detached) {}
}

/// A `Ctx` on the scripted `FakeHost`, for feature tests.
#[cfg(test)]
pub mod testing {
    use super::super::host::fake::{FakeClock, FakeHost, World};
    use super::super::timers::fake::FakeTimers;
    use super::*;

    pub struct Fixture {
        pub cx: Ctx,
        pub host: FakeHost,
        pub clock: Arc<FakeClock>,
        /// The context's timers: `timers.advance(ms, host)` fires what falls due.
        pub timers: Arc<FakeTimers>,
        pub dir: tempfile::TempDir,
        _clear: ClearTimers,
    }

    /// Clears the timers when the fixture goes (see `FakeTimers::clear`). A field of its own, not
    /// a `Drop` on `Fixture`, so a test may still take the fixture's parts one by one.
    pub struct ClearTimers(Arc<super::super::timers::fake::FakeTimers>);

    impl Drop for ClearTimers {
        fn drop(&mut self) {
            self.0.clear();
        }
    }

    /// A context in session `s` at `/repo`, with a store in a temp folder of its own.
    pub fn fixture(world: World) -> Fixture {
        fixture_in(world, "s")
    }

    /// The same, in session `sid`.
    pub fn fixture_in(world: World, sid: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let host = FakeHost::new(world);
        let clock = host.clock.clone();
        let session = Sessions::default().touch(sid, "/repo", clock.now()).0;
        session.lock().unwrap().interactive = Some(true);
        let timers = FakeTimers::new(clock.clone());
        let cx = Ctx {
            host: Arc::new(host.clone()),
            session,
            store: Arc::new(Store::at(dir.path().join("csr-companion/companion.db"))),
            clock: clock.clone(),
            log: Arc::new(Log::default()),
            sid: sid.into(),
            cwd: "/repo".into(),
            id: "e1".into(),
            left: None,
            respawn: false,
            pid: 1,
            events: 1,
            timers: timers.clone(),
            module: Arc::default(),
        };
        Fixture {
            cx,
            host,
            clock,
            _clear: ClearTimers(timers.clone()),
            timers,
            dir,
        }
    }

    /// `/event` for `key` through the entries `table` holds, as the app runs them; a key that is
    /// not a hook (a press) runs as a start does.
    pub async fn run(table: &Table, key: &str, cx: &Ctx, e: Value) -> Reply {
        let shape = manifest::find(key).map_or(Shape::Start, |hook| hook.shape);
        chain_event(key, shape, table.entries(key), cx.clone(), e).await
    }

    /// Let tasks the runtime holds run until `done` holds. It returns the moment it does, so the
    /// bound is a hang guard and not a speed check: a host with every core busy can take longer
    /// than a second to schedule a task, which is not a defect in what the test is about.
    pub async fn until(mut done: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
            if done() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        done()
    }
}

#[cfg(test)]
mod tests {
    use super::super::host::fake::FakeClock;
    use super::*;

    use std::time::Duration;
    use tokio::sync::mpsc;

    struct Rig {
        app: Arc<App>,
        _lines: mpsc::UnboundedReceiver<String>,
        _dir: tempfile::TempDir,
    }

    fn rig(table: Table) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let (push, lines) = mpsc::unbounded_channel();
        let clock = FakeClock::new(1_000.);
        let app = App::new(
            Hub::new(push),
            Arc::new(Store::at(dir.path().join("csr-companion/companion.db"))),
            clock.clone(),
            Arc::new(Log::default()),
            table,
        );
        Rig {
            app,
            _lines: lines,
            _dir: dir,
        }
    }

    /// Let the tasks the runtime holds run until they wait again.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn post(app: &Arc<App>, path: &str, body: Value) -> Value {
        let mut body = body;
        body["v"] = json!(env!("CARGO_PKG_VERSION"));
        app.handle(path, &body).await
    }

    fn ev(sid: &str, k: &str, e: Value) -> Value {
        json!({ "sid": sid, "cwd": "/repo", "k": k, "e": e })
    }

    // The registry: several features in one hook, on the scripted FakeHost.

    /// A pane listening at the pipe the relay writes to.
    fn listening_pane(keep: &std::path::Path, sid: &str) -> wake::Listener {
        std::fs::create_dir_all(keep.join("panes")).unwrap();
        wake::Listener::open(keep, sid).unwrap()
    }

    /// The wakes that arrive within a second, polled as the pane's loop polls.
    async fn woken(pane: &mut wake::Listener) -> (bool, bool) {
        let mut got = (false, false);
        for _ in 0..500 {
            let (now, soon) = pane.take();
            got = (got.0 | now, got.1 | soon);
            if got != (false, false) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        got
    }

    #[tokio::test]
    async fn a_hook_that_changes_the_pane_wakes_it_once_the_handler_has_run_and_the_rest_do_not() {
        let ran = Arc::new(AtomicBool::new(false));
        let mark = ran.clone();
        let mut t = Table::new();
        t.on(
            "stop",
            "test",
            handler(move |_, _| {
                let mark = mark.clone();
                async move {
                    mark.store(true, Ordering::SeqCst);
                    Ok(Reply::none())
                }
            }),
        );
        t.gate(
            "tool",
            "test",
            handler(|_, _| async { Ok(Reply::none()) }),
            handler(|_, _| async { Ok(Reply::none()) }),
        );
        let rig = rig(t);
        let keep = rig._dir.path().join("keep");
        rig.app.wake_panes_in(keep.clone());
        let mut pane = listening_pane(&keep, "s");
        // Before a tool runs there is nothing new to show.
        post(&rig.app, "/event", ev("s", "tool", json!({}))).await;
        settle().await;
        assert_eq!(pane.take(), (false, false), "woken before the tool ran");
        // Another session's hook does not reach this pane.
        post(&rig.app, "/event", ev("other", "stop", json!({}))).await;
        settle().await;
        assert_eq!(pane.take(), (false, false), "woken by another session");
        post(&rig.app, "/event", ev("s", "stop", json!({}))).await;
        assert_eq!(woken(&mut pane).await, (true, false), "Stop wakes the pane");
        assert!(
            ran.load(Ordering::SeqCst),
            "the wake came after the handler ran"
        );
        // After a tool: the burst wake.
        let after = json!({ "sid": "s", "cwd": "/repo", "k": "tool", "id": "", "result": {} });
        post(&rig.app, "/after", after).await;
        assert_eq!(
            woken(&mut pane).await,
            (false, true),
            "a finished tool wakes the pane, soon"
        );
    }
}

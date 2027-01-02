pub use super::panel::Face;
use super::{
    bell,
    cli::PaneArgs,
    dormant,
    herdr_events::Watcher as HerdrEvents,
    neon::vendor_dreamer,
    pane::Pane,
    panel::{self, Shown},
    paths::{self, Paths},
    pid_file::{remove_pid_file, PidFile, Record},
    private,
    render::{
        kitty::{self, Drawn},
        text::{self, wrap},
    },
    send,
    sleep_log::{self, Decision},
    wake::{self, Debounce, Kind as WakeKind},
};
use crate::process::CommandDeadline;
use crossterm::{
    event::{
        self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
        Event, KeyCode, KeyModifiers, MouseButton, MouseEventKind,
    },
    execute, terminal,
};
use serde_json::json;
use std::{
    fs,
    io::{self, IsTerminal, Write},
    os::unix::{fs::MetadataExt, process::CommandExt},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};
thread_local! {
    static PANIC_LOCATION: std::cell::RefCell<Option<String>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Flush a changed input frame up to its presentation marker. Only complete events already
/// readable at that boundary belong to the previous picture. The terminal supplies no timestamp.
pub(super) fn write_frame(
    out: &mut impl Write,
    bytes: &[u8],
    input_redraw: bool,
    replay: &mut std::collections::VecDeque<Event>,
    mut pending: impl FnMut() -> io::Result<Option<Event>>,
) -> io::Result<Vec<event::MouseEvent>> {
    let _writing = super::terminal_pace::Writing::begin();
    let mut dropped = Vec::new();
    if let Some(prefix) = bytes
        .strip_suffix(kitty::SYNC_OFF.as_bytes())
        .filter(|_| input_redraw)
    {
        out.write_all(prefix)?;
        out.flush()?;
        // A press that waited behind wheel reports was aimed at the picture before them, too.
        while let Some(Event::Mouse(m)) = replay.front().filter(|e| pressed_left(e)) {
            dropped.push(*m);
            replay.pop_front();
        }
        let drained = loop {
            match pending() {
                Ok(Some(Event::Mouse(m))) if m.kind == MouseEventKind::Down(MouseButton::Left) => {
                    dropped.push(m);
                }
                Ok(Some(event)) => replay.push_back(event),
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        out.write_all(kitty::SYNC_OFF.as_bytes())?;
        out.flush()?;
        drained?;
    } else {
        out.write_all(bytes)?;
        out.flush()?;
    }
    Ok(dropped)
}
fn pressed_left(event: &Event) -> bool {
    matches!(event, Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left))
}
static ENDING: AtomicBool = AtomicBool::new(false);
/// Counts the loop's turns, for the watchdog to see that it is going round.
static TICKS: AtomicUsize = AtomicUsize::new(0);
extern "C" fn ending(_: libc::c_int) {
    ENDING.store(true, Ordering::Relaxed);
}

/// The terminal on stdin hung up: its emulator or multiplexer is gone and the kernel says so
/// with POLLHUP. Nothing else tells a pane: the terminal's reads return end of file, which
/// crossterm's reader takes for "nothing yet" and retries at once, so a pane that is inside its
/// `poll` when this happens never comes back out of it (and never sees SIGTERM's flag). So every
/// call into crossterm is made only after this has said no. A stdin that was never a terminal
/// is never gone. One that was a terminal at the start (`TTY`) is gone once the kernel says
/// POLLHUP or POLLERR, or once it is no longer one at all: on Linux the ioctls of a hung-up
/// terminal fail, and `isatty` with them.
fn tty_gone() -> bool {
    lost(
        TTY.load(Ordering::Relaxed),
        // An interrupted ioctl is no hangup.
        unsafe {
            libc::isatty(libc::STDIN_FILENO) == 1
                || io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
        },
        || wait_on(libc::STDIN_FILENO, Duration::ZERO),
    )
}
/// Whether stdin was a terminal when the pane started.
static TTY: AtomicBool = AtomicBool::new(false);
fn lost(was_terminal: bool, is_terminal: bool, look: impl FnOnce() -> Input) -> bool {
    was_terminal && (!is_terminal || look() == Input::Gone)
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Input {
    Quiet,
    Ready,
    Gone,
    /// Nothing from the terminal, but a wake or a word from herdr (`bell`).
    Rung,
}
/// Wait up to `wait` for the terminal `fd` to have bytes for us, or to hang up, or for the bell.
pub(super) fn wait_on(fd: libc::c_int, wait: Duration) -> Input {
    let mut both = [fd, bell::pipe()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let millis = wait.as_millis().min(i32::MAX as u128) as libc::c_int;
    // An interrupted wait (a signal came) is a quiet one: the loop looks at its flag next.
    if unsafe { libc::poll(both.as_mut_ptr(), 2, millis) } <= 0 {
        return Input::Quiet;
    }
    let [tty, bell] = both;
    if tty.revents == 0 && bell.revents != 0 {
        return Input::Rung;
    }
    if tty.revents & libc::POLLNVAL != 0 {
        // The descriptor cannot be polled (macOS says so of some live terminals): it is no
        // evidence of anything, and poll would answer again at once. Sleep the wait out.
        thread::sleep(wait);
        Input::Quiet
    } else if tty.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
        Input::Gone
    } else if tty.revents & libc::POLLIN != 0 {
        Input::Ready
    } else {
        Input::Quiet
    }
}
/// Whether a key or a click lies in the terminal that the loop has not read yet: it draws.
pub(super) fn key_waits() -> bool {
    // SAFETY: asks about a descriptor and changes nothing.
    let terminal = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
    terminal && wait_on(libc::STDIN_FILENO, Duration::ZERO) == Input::Ready
}
/// An event that is here now, without a wait for one.
fn ready_event() -> io::Result<Option<Event>> {
    if next_input(Duration::ZERO)? == Input::Ready {
        return event::read().map(Some);
    }
    Ok(None)
}
/// Crossterm's events, up to `wait`, with the terminal looked at before every call into it. On
/// the way (`bell::looks`) crossterm is asked about what it holds already: a resize arrives by a
/// signal, not on the terminal.
fn next_input(wait: Duration) -> io::Result<Input> {
    let look = bell::looks(wait);
    let start = Instant::now();
    loop {
        TICKS.fetch_add(1, Ordering::Relaxed);
        if tty_gone() {
            return Ok(Input::Gone);
        }
        // Events crossterm parsed already, and a resize, wait in it and not on the terminal.
        if event::poll(Duration::ZERO)? {
            return Ok(Input::Ready);
        }
        let left = wait.saturating_sub(start.elapsed());
        if left.is_zero() || ENDING.load(Ordering::Relaxed) {
            return Ok(Input::Quiet);
        }
        match wait_on(libc::STDIN_FILENO, left.min(look)) {
            Input::Gone => return Ok(Input::Gone),
            Input::Rung => return Ok(Input::Quiet),
            Input::Ready if event::poll(Duration::ZERO)? => return Ok(Input::Ready),
            _ => (),
        }
    }
}

/// The processor time this thread has used. Not the clock: on a busy machine a read takes longer
/// and costs the same.
fn worked() -> Duration {
    let mut at = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call only fills the struct it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut at) };
    Duration::new(at.tv_sec as u64, at.tv_nsec as u32)
}

pub struct TerminalGuard {
    raw: bool,
}
impl TerminalGuard {
    pub fn enter() -> io::Result<Self> {
        let raw = io::stdin().is_terminal();
        TTY.store(raw, Ordering::Relaxed);
        let guard = Self { raw };
        guard.resume()?;
        Ok(guard)
    }
    fn resume(&self) -> io::Result<()> {
        panel::quiet();
        if self.raw {
            terminal::enable_raw_mode()?;
            // Focus reports tell a pane outside herdr whether anyone looks at it (`dormant.rs`).
            execute!(io::stdout(), EnableMouseCapture, EnableFocusChange)?;
        }
        print!("\x1b]0;CSR\x07\x1b[?25l\x1b]11;rgb:fb/fb/f9\x1b\\");
        io::stdout().flush()
    }
    pub fn restore() {
        panel::loud();
        // A terminal that is gone has nothing to restore, and a write to it would only fail.
        if tty_gone() {
            return;
        }
        let _ = terminal::disable_raw_mode();
        let mut out = io::stdout();
        let _ = out.write_all(&Self::giveback());
        let _ = out.flush();
    }
    /// What the terminal is sent to be as it was found.
    fn giveback() -> Vec<u8> {
        let mut bytes = Vec::new();
        let _ = execute!(bytes, DisableFocusChange, DisableMouseCapture);
        let _ = writeln!(
            bytes,
            "{}\x1b]111\x1b\\\x1b[?25h\x1b]0;\x07",
            kitty::DELETE_ALL
        );
        bytes
    }
}
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.raw && !tty_gone() {
            let _ = terminal::disable_raw_mode();
        }
        Self::restore();
    }
}
struct Signals {
    old: [libc::sighandler_t; 2],
}
impl Signals {
    fn install() -> Self {
        ENDING.store(false, Ordering::Relaxed);
        Self {
            old: unsafe {
                [
                    libc::signal(libc::SIGTERM, ending as *const () as libc::sighandler_t),
                    libc::signal(libc::SIGHUP, ending as *const () as libc::sighandler_t),
                ]
            },
        }
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        unsafe {
            libc::signal(libc::SIGTERM, self.old[0]);
            libc::signal(libc::SIGHUP, self.old[1]);
        }
    }
}

struct BeatState {
    seen: Instant,
    stopped: bool,
}
pub struct Heartbeat {
    state: Arc<(Mutex<BeatState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}
impl Heartbeat {
    pub fn start(record: Option<Record>, every: Duration, stall: Duration) -> Self {
        let state = Arc::new((
            Mutex::new(BeatState {
                seen: Instant::now(),
                stopped: false,
            }),
            Condvar::new(),
        ));
        let shared = state.clone();
        let thread = record.map(|record| {
            thread::spawn(move || {
                let (lock, wake) = &*shared;
                let mut state = lock.lock().unwrap();
                loop {
                    let (next, _) = wake.wait_timeout(state, every).unwrap();
                    state = next;
                    if state.stopped {
                        break;
                    }
                    if state.seen.elapsed() > stall {
                        continue;
                    }
                    drop(state);
                    record.beat();
                    state = lock.lock().unwrap();
                }
            })
        });
        Self { state, thread }
    }
    pub fn alive(&self) {
        if let Ok(mut s) = self.state.0.lock() {
            s.seen = Instant::now();
        }
    }
    pub fn stop(&mut self) {
        if let Ok(mut s) = self.state.0.lock() {
            s.stopped = true;
            self.state.1.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop();
    }
}
/// How long the loop may go without turning, with the terminal gone or an end asked for, before
/// the watchdog ends the pane.
const STUCK: Duration = Duration::from_secs(2);
/// The last resort of a pane whose loop cannot end it: something inside the loop never returns
/// (crossterm's reader, on a terminal that hung up after the loop looked, spins on end of file
/// and never comes back). A thread of its own sees that the loop has not turned for `STUCK`
/// while the terminal is gone or an end was asked for, leaves what a clean exit leaves (no
/// pipe, lock or pid file; the terminal given back if it is there) and exits. A pane that is
/// only busy, with a live terminal and no end asked for, is never touched.
struct Watchdog {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Watchdog {
    fn start(wake: Option<wake::Cleaner>, pid_file: Option<PathBuf>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ended = stop.clone();
        let thread = thread::spawn(move || {
            let mut turns = TICKS.load(Ordering::Relaxed);
            let mut still = Instant::now();
            while !ended.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(250));
                let now = TICKS.load(Ordering::Relaxed);
                if now != turns {
                    (turns, still) = (now, Instant::now());
                    continue;
                }
                let asked = ENDING.load(Ordering::Relaxed);
                if still.elapsed() < STUCK || ended.load(Ordering::Relaxed) {
                    continue;
                }
                let gone = tty_gone();
                if !asked && !gone {
                    continue;
                }
                if let Some(wake) = &wake {
                    wake.remove();
                }
                if let Some(path) = &pid_file {
                    remove_pid_file(path);
                }
                if !gone {
                    // The loop may hold the terminal's lock: no waiting on it for long.
                    unsafe { libc::alarm(1) };
                    let _ = terminal::disable_raw_mode();
                    let bytes = TerminalGuard::giveback();
                    unsafe {
                        libc::write(libc::STDOUT_FILENO, bytes.as_ptr().cast(), bytes.len());
                    }
                }
                unsafe { libc::_exit(if asked { 0 } else { 1 }) };
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}
impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop();
    }
}
/// One line per left click: where it landed and whether a popup was up after it.
fn log_click(paths: &Paths, row: &serde_json::Value) {
    let path = paths.keep.join("pane-clicks.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= 1 << 18) {
        let _ = fs::rename(&path, paths.keep.join("pane-clicks.log.1"));
    }
    let _ = private::append(&path, &format!("{row}\n"), &paths.keep);
}
fn record_click(
    pane: &mut Pane,
    paths: &Paths,
    m: event::MouseEvent,
    now: f64,
    dropped: bool,
) -> bool {
    let (row, col) = (usize::from(m.row), usize::from(m.column));
    let mut entry = pane.click_target(row, col);
    let kept = dropped || pane.click(row, col, now);
    entry["at"] = json!(now);
    entry["after"] = pane.click_target(row, col)["popup"].clone();
    entry["dropped"] = json!(dropped);
    log_click(paths, &entry);
    kept
}
pub fn log_error(paths: &Paths, text: &str) {
    let path = paths.keep.join("pane-errors.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= 1 << 20) {
        let _ = fs::rename(&path, paths.keep.join("pane-errors.log.1"));
    }
    let text = crate::redact::redact_private(text);
    let _ = private::append(
        &path,
        &format!("{}{}", text, if text.ends_with('\n') { "" } else { "\n" }),
        &paths.keep,
    );
}
pub struct Boundary {
    pub failures: usize,
    pub due: f64,
    pub last: String,
}
impl Default for Boundary {
    fn default() -> Self {
        Self {
            failures: 0,
            due: 0.,
            last: String::new(),
        }
    }
}
impl Boundary {
    pub fn ready(&self, now: f64) -> bool {
        self.failures == 0 || now >= self.due
    }
    pub fn run<T>(&mut self, paths: &Paths, now: f64, call: impl FnOnce() -> T) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(call)) {
            Ok(v) => {
                self.failures = 0;
                self.last.clear();
                Some(v)
            }
            Err(p) => {
                self.failures += 1;
                let wait = [1, 2, 5, 10, 30][(self.failures - 1).min(4)];
                self.due = now + wait as f64;
                self.last = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "frame panicked".into());
                if let Some(location) = PANIC_LOCATION.with(|p| p.borrow_mut().take()) {
                    self.last.push_str(&format!(" · {location}"));
                }
                log_error(
                    paths,
                    &format!(
                        "{} pid {} failure {}: {}",
                        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
                        std::process::id(),
                        self.failures,
                        self.last
                    ),
                );
                None
            }
        }
    }
    pub fn card(&self, cols: usize, now: f64) -> String {
        let wait = (self.due - now).ceil().max(0.) as u64;
        wrap(
            &format!(
                "CSR pane error · {} · retry in {wait}s",
                text::one_line(&self.last, 200)
            ),
            cols.saturating_sub(2).max(1),
            4,
        )
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            format!(
                "\x1b[{};1H\x1b[48;2;200;68;42m\x1b[38;2;238;245;250m\x1b[1m {s}\x1b[K\x1b[0m",
                i + 1
            )
        })
        .collect()
    }
}
#[cfg(test)]
fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}
pub fn stopping() -> bool {
    ENDING.load(Ordering::Relaxed)
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    identity: (u64, u64),
}
fn stamp(path: &Path) -> io::Result<Stamp> {
    let m = fs::metadata(path)?;
    if !m.is_file() {
        return Err(io::Error::other("engine is not a file"));
    }
    Ok(Stamp {
        size: m.len(),
        modified: m.modified()?,
        identity: (m.dev(), m.ino()),
    })
}
pub(super) fn image_identity(path: &Path) -> Option<((u64, u64), u64)> {
    stamp(path).ok().map(|file| (file.identity, file.size))
}
/// The file that points the pane at a development build: one line, the path of a csr-engine
/// binary. While it names an executable file the pane runs that binary and reloads on every
/// rebuild; once it is gone the pane goes back to the engine it was started with.
pub const ENGINE_OVERRIDE: &str = "pane-engine";
/// The engine a pane was started with, carried across an exec into an override build so that
/// removing the override can bring the pane home.
pub(super) const HOME_ENGINE: &str = "CSR_PANE_HOME_ENGINE";
/// Which binary the pane should be running: the override when it names a file, else home.
fn engine_target(keep: &Path, home: &Path) -> PathBuf {
    fs::read_to_string(keep.join(ENGINE_OVERRIDE))
        .ok()
        .map(|text| PathBuf::from(text.trim()))
        .filter(|path| path.is_absolute() && path.is_file())
        .unwrap_or_else(|| home.to_path_buf())
}
struct Reload {
    loaded: Option<Stamp>,
    observed: Option<Stamp>,
    since: Instant,
    attempted: bool,
}
impl Reload {
    fn new(path: &Path, now: Instant) -> Self {
        let loaded = stamp(path).ok();
        Self {
            loaded,
            observed: loaded,
            since: now,
            attempted: false,
        }
    }
    /// Watch a different binary than the one this process runs: the first stable, probed look
    /// at it reloads.
    fn switch(path: &Path, now: Instant) -> Self {
        Self {
            loaded: None,
            observed: stamp(path).ok(),
            since: now,
            attempted: false,
        }
    }
    /// The binary on disk is again the one this process runs, so an earlier
    /// reload failure no longer applies.
    fn settled(&self) -> bool {
        self.observed.is_some() && self.observed == self.loaded
    }
    fn poll(&mut self, path: &Path, now: Instant, force: bool) -> io::Result<bool> {
        let current = stamp(path);
        let observed = current.as_ref().ok().copied();
        if observed != self.observed {
            self.observed = observed;
            self.since = now;
            self.attempted = false;
        }
        let current = match current {
            Ok(value) => value,
            Err(error) if !self.attempted => {
                self.attempted = true;
                return Err(error);
            }
            Err(_) => return Ok(false),
        };
        if self.attempted
            || (!force && Some(current) == self.loaded)
            || now.saturating_duration_since(self.since) < Duration::from_secs(1)
        {
            return Ok(false);
        }
        self.attempted = true;
        let out = std::process::Command::new(path)
            .args(["companion", "--version"])
            .output_with_deadline(Duration::from_secs(5))?;
        if stamp(path)? != current {
            return Err(io::Error::other("engine changed during probe"));
        }
        let named = out.stdout.starts_with(b"csr-engine-companion ");
        if !out.status.success() || !named {
            return Err(io::Error::other("engine version probe failed"));
        }
        Ok(true)
    }
}
/// How often the loop stats the engine binary. A reload waits a second of stable stamps anyway,
/// so a look every pass (five a second while quiet) saw nothing more than one a second does.
const RELOAD_EVERY: Duration = Duration::from_secs(1);
/// Whether the loop should look at the engine binary now: at once the first time, on a forced
/// restart, and else once the last look is `RELOAD_EVERY` old.
fn reload_look_due(last: Option<Instant>, now: Instant, force: bool) -> bool {
    force || last.is_none_or(|at| now.saturating_duration_since(at) >= RELOAD_EVERY)
}
/// The pane's own arguments with `--sid` set to `sid`: any given one dropped, the new one last.
pub(super) fn with_sid(args: &[std::ffi::OsString], sid: &str) -> Vec<std::ffi::OsString> {
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--sid" {
            it.next();
        } else if !arg.to_str().is_some_and(|a| a.starts_with("--sid=")) {
            out.push(arg.clone());
        }
    }
    out.extend(["--sid".into(), sid.into()]);
    out
}
fn failed_exec(
    exec: impl FnOnce() -> io::Error,
    resume: impl FnOnce() -> io::Result<()>,
) -> String {
    let error = exec();
    let mut message = format!("engine reload: {error}");
    if let Err(error) = resume() {
        message.push_str(&format!("; terminal: {error}"));
    }
    message
}
/// After a panic anywhere (the hook deleted every picture): the terminal is armed again and the
/// next draw is a full repaint. True when that happened, and then the pane has to draw at once
/// whatever its gates say, or it stays blank until its next deadline.
fn recover_terminal(
    epoch: &AtomicUsize,
    seen: &mut usize,
    drawn: &mut Option<Drawn>,
    resume: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    let current = epoch.load(Ordering::Acquire);
    if current == *seen {
        return Ok(false);
    }
    *drawn = None;
    resume()?;
    *seen = current;
    Ok(true)
}
pub fn watch(paths: Paths, args: &PaneArgs) -> anyhow::Result<()> {
    let picture = panel::picked(&paths);
    let running = std::env::current_exe()?;
    let home = std::env::var_os(HOME_ENGINE)
        .map(PathBuf::from)
        .unwrap_or_else(|| running.clone());
    let mut exe = engine_target(&paths.keep, &home);
    let mut reload = if exe == running {
        Reload::new(&exe, Instant::now())
    } else {
        Reload::switch(&exe, Instant::now())
    };
    let mut looked = Instant::now();
    let mut reload_looked: Option<Instant> = None;
    // When herdr was last asked which session the agent pane runs, and whether something was heard
    // of that session since.
    let (mut followed, mut news) = (Instant::now(), false);
    let mut reload_error = None;
    let epoch = Arc::new(AtomicUsize::new(0));
    let panics = epoch.clone();
    let mut restored = 0;
    let mut pane = Pane::new(paths.clone(), args);
    pane.enable_cards();
    pane.herdr = super::phone::Herdr::from_env(&paths.home);
    // Before the terminal, the pid file and the pipe: a start that fails leaves nothing behind.
    let mut pane = match picture {
        None => Shown::Cards(Box::new(pane)),
        Some(make) => Shown::Face(panel::start(|| make(pane, args))?),
    };
    // Whether the terminal has shown a page of the picture panel yet.
    let mut pictured = false;
    // Declared before the pane's pipe, lock and pid file, so it is dropped after them: a SIGTERM
    // that comes while they are being removed must still be caught, or it would end the process
    // between the pipe's removal and the lock's and leave the lock behind.
    let _signals = Signals::install();
    let sid = args.sid.as_deref().unwrap_or("");
    let mine = match &pane {
        Shown::Face(_) => PidFile::counting(&paths, sid)?,
        Shown::Cards(_) => PidFile::new(&paths, sid)?,
    };
    // The relay's wakes arrive here, where no pid is trusted: see `wake.rs`.
    let mut wake_pipe = wake::Listener::open(&paths.keep, sid);
    let _bell = wake_pipe.as_ref().and_then(bell::Bell::hang);
    let mut beat = Heartbeat::start(
        mine.record.clone(),
        Duration::from_secs(5),
        Duration::from_secs(120),
    );
    let terminal = TerminalGuard::enter()?;
    let mut dreamer = vendor_dreamer::Watch::new(&paths, pane.root(), args, terminal.raw);
    let mut watchdog = Watchdog::start(
        wake_pipe.as_ref().and_then(wake::Listener::cleaner),
        mine.path.clone(),
    );
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(location) = info.location() {
            PANIC_LOCATION.with(|p| {
                *p.borrow_mut() = Some(format!(
                    "{}:{}",
                    Path::new(location.file())
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    location.line()
                ))
            });
        }
        TerminalGuard::restore();
        panics.fetch_add(1, Ordering::Release);
    }));
    let mut drawn = None;
    // The pane's pictures and the bands last cut from them.
    let mut cut = kitty::BandCache::default();
    let mut boundary = Boundary::default();
    let mut pressed = true;
    let mut input_redraw = false;
    let mut last = Instant::now();
    let mut last_key = None;
    let mut restart_due = None;
    let mut wake = Debounce::default();
    // Resting: only a pane on a terminal can be woken by a key or a click.
    let mut idle = dormant::Idle::new(
        terminal
            .raw
            .then(|| dormant::idle_limit(|name| std::env::var(name).ok()))
            .flatten(),
        Instant::now(),
    );
    let mut stirred = false;
    // The last key, click, scroll, resize or focus.
    let mut touched = Instant::now();
    let mut replay: std::collections::VecDeque<Event> =
        super::wake_input::take_events().into_iter().collect();
    // How the terminal says it is looked at (outside herdr, the only word there is), and for how
    // long herdr has said the agent pane runs no session.
    let mut focus = dormant::Focus::Unknown;
    let mut absence = dormant::Absence::default();
    // Every rest, wake and stay-awake decision, for finding out why a pane is not asleep.
    let mut journal = sleep_log::Journal::new(&paths.keep, sid);
    let traffic = sleep_log::FrameJournal::new(&paths.keep, sid);
    sleep_log::prune(&paths.keep);
    let mut transcript_looked = Instant::now();
    let mut tail = dormant::Tail::default();
    let own_pane = std::env::var("HERDR_PANE_ID")
        .ok()
        .filter(|p| !p.is_empty());
    // For tests that count what the loop draws: one line per frame drawn and written out, and why
    // (`wake`, `pressed` or `due`).
    let frame_log = std::env::var_os("CSR_PANE_FRAME_LOG").map(PathBuf::from);
    // On inside herdr (`CSR_PANE_HERDR_EVENTS=0` turns it off): herdr says when the agent's status
    // changes and when its pane ends. Without herdr, or when it cannot be reached, nothing changes.
    let events = HerdrEvents::from_env(args.agent.clone());
    // For tests of the watchdog: make the loop stick, at once (`busy`) or where it would end
    // (`ending`: the terminal is gone or an end was asked for), as a hang inside a call would.
    let stick = std::env::var("CSR_PANE_TEST_STICK").ok();
    let mut pending_move: Option<String> = None;
    let result = (|| -> anyhow::Result<()> {
        while !ENDING.load(Ordering::Relaxed) {
            if stick.as_deref() == Some("busy") {
                loop {
                    thread::sleep(Duration::from_secs(1));
                }
            }
            // Before any draw: a write to a hung-up terminal is an error `print!` panics on.
            if terminal.raw && tty_gone() {
                break;
            }
            beat.alive();
            TICKS.fetch_add(1, Ordering::Relaxed);
            let now = paths::now();
            pressed |= recover_terminal(&epoch, &mut restored, &mut drawn, || terminal.resume())?;
            if pane.face().is_some() && boundary.failures >= if pictured { 3 } else { 1 } {
                // It drew off-screen at its start and cannot draw now: the classic panel can.
                watchdog.stop();
                TerminalGuard::restore();
                if let Some(dreamer) = &mut dreamer {
                    dreamer.cancel();
                }
                pane.release_vendor_view();
                unsafe { libc::alarm(0) };
                let error = panel::give_up(&boundary.last);
                anyhow::bail!("the classic panel did not start: {error}");
            }
            if boundary.failures >= 3 {
                restart_due.get_or_insert_with(|| Instant::now() + Duration::from_secs(30));
            } else {
                restart_due = None;
            }
            let force = restart_due.is_some_and(|due| Instant::now() >= due)
                || panel::again_due(now, touched.elapsed());
            if looked.elapsed() >= Duration::from_secs(1) {
                looked = Instant::now();
                let target = engine_target(&paths.keep, &home);
                if target != exe {
                    reload = if target == running {
                        Reload::new(&target, looked)
                    } else {
                        Reload::switch(&target, looked)
                    };
                    exe = target;
                    reload_looked = None;
                }
            }
            let reloading = reload_error.clone();
            let due = reload_look_due(reload_looked, Instant::now(), force);
            let polled = if due {
                reload_looked = Some(Instant::now());
                reload.poll(&exe, Instant::now(), force)
            } else {
                Ok(false)
            };
            match polled {
                Ok(true) => {
                    if stopping() {
                        break;
                    }
                    // The watchdog's alarm outlives an exec: it stands down before one, and is
                    // armed again if the exec fails.
                    watchdog.stop();
                    // For tests: an alarm armed as the watchdog's is, to see it does not outlive the exec.
                    if std::env::var_os("CSR_PANE_TEST_ALARM").is_some() {
                        unsafe { libc::alarm(1) };
                    }
                    TerminalGuard::restore();
                    if let Some(dreamer) = &mut dreamer {
                        dreamer.cancel();
                    }
                    pane.release_vendor_view();
                    reload_error = Some(failed_exec(
                        || {
                            unsafe { libc::alarm(0) };
                            panel::fresh_try(&mut std::process::Command::new(&exe))
                                .args(std::env::args_os().skip(1))
                                .env(HOME_ENGINE, &home)
                                .envs(crate::malloc_role::carried())
                                .exec()
                        },
                        || terminal.resume(),
                    ));
                    watchdog = Watchdog::start(
                        wake_pipe.as_ref().and_then(wake::Listener::cleaner),
                        mine.path.clone(),
                    );
                    drawn = None;
                }
                Err(error) => reload_error = Some(format!("engine reload: {error}")),
                Ok(false) if due && reload.settled() => reload_error = None,
                Ok(false) => (),
            }
            // A `/clear` or a resume gave the agent pane a new session id, and nothing tells
            // the pane: it draws the old session until it starts again on the new one. herdr
            // follows the id, so ask it, and exec with the new `--sid` as an engine reload does.
            if let Some(agent) = args
                .agent
                .as_deref()
                .filter(|_| followed.elapsed() >= bell::follow(touched.elapsed(), news))
            {
                (followed, news) = (Instant::now(), false);
                let state = send::session_state(&paths, agent);
                absence.observe(followed, &state);
                let cur_is_subagent = paths::vendor_session(sid).is_some_and(|(p, id)| {
                    p == crate::bridge::item::Provider::Agy
                        && send::resolve_agy_root_session(&home, id).as_deref() != Some(id)
                });
                let moved = match state.moved_from(sid) {
                    Some(next)
                        if cur_is_subagent || pending_move.as_deref() == Some(next.as_str()) =>
                    {
                        pending_move = None;
                        Some(next)
                    }
                    Some(next) => {
                        pending_move = Some(next);
                        None
                    }
                    None => {
                        pending_move = None;
                        None
                    }
                };
                if let Some(next) = moved {
                    if stopping() {
                        break;
                    }
                    watchdog.stop();
                    TerminalGuard::restore();
                    let argv: Vec<_> = std::env::args_os().skip(1).collect();
                    drop(dreamer.take());
                    pane.release_vendor_view();
                    reload_error = Some(failed_exec(
                        || {
                            unsafe { libc::alarm(0) };
                            std::process::Command::new(&running)
                                .args(with_sid(&argv, &next))
                                .env(HOME_ENGINE, &home)
                                .envs(crate::malloc_role::carried())
                                .exec()
                        },
                        || terminal.resume(),
                    ));
                    watchdog = Watchdog::start(
                        wake_pipe.as_ref().and_then(wake::Listener::cleaner),
                        mine.path.clone(),
                    );
                    drawn = None;
                }
            }
            // The error card comes and goes with the reload's error: draw when it does.
            pressed |= reload_error != reloading;
            if events.as_ref().is_some_and(HerdrEvents::agent_gone) {
                break;
            }
            // Another tab hides the panel; its own brings it back.
            if let Some(tab) = events.as_ref().and_then(HerdrEvents::take_focus) {
                pressed |= pane.face().is_some_and(|face| face.focused(&tab));
            }
            // The relay says the session did something: draw when the debounce lets it.
            let (now_wake, pipe_soon) = wake_pipe
                .as_mut()
                .map_or((false, false), wake::Listener::take);
            let status_moved = events.as_ref().is_some_and(HerdrEvents::take_status);
            let soon_wake = pipe_soon || status_moved;
            news |= now_wake || status_moved;
            if now_wake || soon_wake {
                let at = Instant::now();
                if now_wake {
                    wake.signal(at, WakeKind::Now);
                }
                if soon_wake {
                    wake.signal(at, WakeKind::Burst);
                }
            }
            let woke = wake.ready(Instant::now());
            pressed |= woke;
            let seen = dormant::Seen {
                wake: now_wake || soon_wake,
                input: std::mem::take(&mut stirred),
                working: events.as_ref().is_some_and(HerdrEvents::working),
            };
            idle.observe(Instant::now(), seen);
            if seen.input {
                touched = Instant::now();
            }
            for (on, cause) in [
                (
                    now_wake,
                    "idle clock reset by wake byte N (turn end, prompt, compaction)",
                ),
                (
                    pipe_soon,
                    "idle clock reset by wake byte S (tool finished, measurement)",
                ),
                (status_moved, "idle clock reset by herdr agent status event"),
                (
                    seen.input,
                    "idle clock reset by key, click, scroll, resize or focus-in",
                ),
                (
                    seen.working,
                    "idle clock reset by herdr says the agent is working",
                ),
            ] {
                if on {
                    journal.note(Instant::now(), Decision::StayAwake, cause, None, focus);
                }
            }
            if transcript_looked.elapsed() >= Duration::from_secs(1) {
                transcript_looked = Instant::now();
                let activity = tail.look(pane.transcript());
                idle.transcript(transcript_looked, &activity);
                if let Some(said) = activity.cause() {
                    match activity {
                        a if a.is_real() => journal.note(
                            transcript_looked,
                            Decision::StayAwake,
                            &format!("idle clock reset by {said}"),
                            None,
                            focus,
                        ),
                        dormant::Activity::Ignored(_) => {
                            journal.note(transcript_looked, Decision::Ignore, &said, None, focus)
                        }
                        _ => (),
                    }
                }
            }
            if idle.due(Instant::now()) {
                // An agent pane that has run no session for ten minutes of looks: end. Until
                // then keep looking, which a resting pane could not.
                if absence.confirmed(Instant::now()) {
                    journal.write(
                        Decision::Exit,
                        "herdr says the agent pane runs no session, ten minutes of looks",
                        None,
                        focus,
                        1,
                    );
                    break;
                }
                let looked = (!absence.pending())
                    .then(|| dormant::look(args.agent.as_deref(), own_pane.as_deref(), focus));
                let verdict = looked
                    .as_ref()
                    .map_or(dormant::Verdict::Busy, |l| l.verdict);
                let (cause, asked) = looked.as_ref().map_or(
                    (
                        "herdr says the agent pane runs no session, waiting it out",
                        None,
                    ),
                    |l| (l.cause, Some(l.asked)),
                );
                match verdict {
                    dormant::Verdict::Busy => {
                        journal.write(Decision::StayAwake, cause, asked, focus, 1);
                        idle.defer(Instant::now(), dormant::ASK_AGAIN)
                    }
                    dormant::Verdict::Sleep => {
                        if stopping() {
                            break;
                        }
                        journal.write(Decision::Rest, cause, asked, focus, 1);
                        let (cols, _) = terminal::size().unwrap_or((60, 30));
                        let transcript = pane.transcript().map(Path::to_path_buf);
                        let card = dormant::card(
                            &dormant::project_of(&args.repo),
                            transcript.as_deref().and_then(dormant::quiet_for),
                            cols as usize,
                        );
                        let argv = dormant::carrying_sid(
                            &std::env::args_os().skip(1).collect::<Vec<_>>(),
                            sid,
                        );
                        watchdog.stop();
                        TerminalGuard::restore();
                        print!("{card}");
                        let _ = io::stdout().flush();
                        // A copy of the wake pipe's read end goes over the exec, so that what the
                        // relay writes in between waits for the resting pane; the transcript as
                        // this pane last saw it goes too, so that an append in between wakes it.
                        let handed = wake_pipe
                            .as_ref()
                            .and_then(wake::Listener::hold_across_exec);
                        let mut rest =
                            dormant::rest_env(transcript.as_deref(), tail.offset(), handed);
                        if let Some(dreamer) = &mut dreamer {
                            dreamer.cancel();
                        }
                        if let Some(sources) = pane.release_vendor_view() {
                            rest = dormant::rest_env(None, None, handed);
                            rest.push((dormant::VENDOR_SOURCES, sources.into()));
                        }
                        let failure = failed_exec(
                            || {
                                unsafe { libc::alarm(0) };
                                std::process::Command::new(&running)
                                    .args(dormant::with_dormant(&argv))
                                    .env(HOME_ENGINE, &home)
                                    .envs(rest)
                                    .envs(crate::malloc_role::carried())
                                    .exec()
                            },
                            || terminal.resume(),
                        );
                        if let Some(fd) = handed {
                            unsafe { libc::close(fd) };
                        }
                        log_error(&paths, &failure.replacen("engine reload", "rest", 1));
                        watchdog = Watchdog::start(
                            wake_pipe.as_ref().and_then(wake::Listener::cleaner),
                            mine.path.clone(),
                        );
                        drawn = None;
                        pressed = true;
                        idle.defer(Instant::now(), dormant::ASK_AGAIN);
                    }
                }
            }
            if let Some(dreamer) = &mut dreamer {
                dreamer.tick(now);
            }
            // The Shift Map's hold is up and it folds: draw it now.
            pressed |= pane.map_wait(now).1;
            // A compaction ended: draw it now.
            pressed |= pane.compaction_gone();
            // An answer to a goal is in the store, or could not be written: say so now.
            #[cfg(feature = "rune-native")]
            {
                pressed |= pane.native_goals_settled();
            }
            let away = pane.face().is_some_and(|face| face.away());
            pane.calm(touched.elapsed() >= bell::CALM_AFTER);
            let tick = !pressed && pane.arrival_wait(now) == Some(Duration::ZERO);
            let due = (boundary.failures > 0 && (boundary.ready(now) || pressed))
                || (boundary.failures == 0
                    && (pressed
                        || tick
                        || (!away && last.elapsed() >= wake.rest() && pane.due(now))));
            // A picture that failed waits for its next try: no motion draws it before that.
            let moving = boundary.failures == 0 && pane.animating().is_some();
            let rows_cols = (due || moving).then(|| terminal::size().unwrap_or((60, 30)));
            if let (Some((cols, rows)), Some(face)) = (rows_cols, pane.face()) {
                let mut pressed_late = false;
                let fresh = drawn.is_none();
                let before = worked();
                // A key or a click has read what it needed by itself. Its picture does not wait
                // for everything to be read once more.
                let read = due && (woke || !input_redraw);
                let mut data = false;
                let frame = boundary.run(&paths, now, || {
                    // An arrival's step reads nothing again: the old pane's `arrival_frame`.
                    data = read && !(tick && !fresh && face.arrive(now));
                    face.draw(cols as usize, rows as usize, data, fresh)
                });
                // Before the card goes out, and without asking for a draw at once: the next try
                // waits for `boundary.due`, as the classic panel's does.
                recover_terminal(&epoch, &mut restored, &mut drawn, || terminal.resume())?;
                let covered_wake = data && frame.is_some();
                pictured |= frame.as_ref().is_some_and(|bytes| !bytes.is_empty());
                let failed = frame.is_none();
                let mut output = match frame {
                    Some(bytes) => bytes,
                    // The next turn of the loop starts the classic panel: no card on the way.
                    None if !pictured || boundary.failures >= 3 => vec![],
                    None => boundary.card(cols as usize, now).into_bytes(),
                };
                // A motion's frame, or a draw nobody sees, says nothing about what a read costs.
                if read && !tick && !fresh && !away {
                    wake.cost(worked().saturating_sub(before));
                }
                if let Some(error) = &reload_error {
                    let card = Boundary {
                        last: error.clone(),
                        due: now,
                        failures: 0,
                    };
                    output.extend_from_slice(card.card(cols as usize, now).as_bytes());
                }
                // The face keeps its own screen; this only says one is up. After a failed draw
                // none is.
                drawn = (!failed).then(|| kitty::Drawn {
                    cols: cols as usize,
                    rows: rows as usize,
                    written: vec![],
                    placed: vec![],
                    ids: vec![],
                });
                if !output.is_empty() {
                    let mut stdout = io::stdout().lock();
                    let redraw = terminal.raw && input_redraw;
                    let dropped =
                        write_frame(&mut stdout, &output, redraw, &mut replay, ready_event)?;
                    drop(stdout);
                    for click in dropped {
                        // Aimed at the picture before this one: it counts only where both have
                        // the same goal under it.
                        let took = pane
                            .face()
                            .is_some_and(|face| face.late_click(click.column, click.row));
                        pressed_late |= took;
                        if took {
                            let (row, col) = (click.row, click.column);
                            let entry = json!({"row": row, "col": col, "at": now, "face": true,
                                "late": true, "dropped": false});
                            log_click(&paths, &entry);
                        } else {
                            record_click(&mut pane, &paths, click, now, true);
                        }
                    }
                    traffic.record(if due { "due" } else { "motion" }, output.len());
                    if due {
                        pane.arrival_shown(paths::now());
                    }
                }
                input_redraw = pressed_late;
                if let Some(mut file) = frame_log.as_ref().and_then(|log| {
                    fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(log)
                        .ok()
                }) {
                    let why = match (tick, woke, pressed, due) {
                        (true, ..) => "arrival",
                        (_, true, ..) => "wake",
                        (.., true, _) => "pressed",
                        (.., true) => "due",
                        _ => "motion",
                    };
                    let _ = writeln!(file, "{why}");
                }
                if due {
                    pressed = pressed_late;
                }
                if read {
                    last = Instant::now();
                    if covered_wake {
                        wake.drew_full(last);
                    } else {
                        wake.drew(last);
                    }
                }
            } else if due {
                let (cols, rows) = terminal::size().unwrap_or((60, 30));
                // A draw a wake earned is told from the clock's and the gate's own, so a test of
                // the debounce counts only its own.
                let why = if woke {
                    "wake"
                } else if pressed {
                    "pressed"
                } else {
                    "due"
                };
                let mut read_sources = false;
                let frame = boundary.run(&paths, now, || {
                    if tick
                        && drawn
                            .as_ref()
                            .is_some_and(|d| d.cols == cols as usize && d.rows == rows as usize)
                    {
                        if let Some(frame) = pane.arrival_frame(now) {
                            return frame;
                        }
                    }
                    read_sources = true;
                    pane.frame(cols as usize, rows as usize, now)
                });
                let covered_wake = read_sources && frame.is_some();
                // This draw is a full repaint already, and it clears `pressed`.
                recover_terminal(&epoch, &mut restored, &mut drawn, || terminal.resume())?;
                let mut output = Vec::new();
                if let Some(written) = frame {
                    if drawn.is_none() {
                        write!(output, "\x1b]0;CSR\x07\x1b[?25l\x1b]11;rgb:fb/fb/f9\x1b\\")?;
                    }
                    // Only on a full repaint: any byte, even an unchanged mode, makes herdr place every picture again.
                    if terminal.raw && drawn.is_none() {
                        terminal::enable_raw_mode()?;
                        crossterm::queue!(output, EnableMouseCapture)?;
                    }
                    let base = cut.update(&pane.placed, pane.bridge_bands());
                    let (paint, next) = kitty::repaint_layered(
                        drawn.as_ref(),
                        cols as usize,
                        rows as usize,
                        written,
                        base,
                        pane.arrival_overlays(),
                    );
                    output.extend_from_slice(paint.as_bytes());
                    drawn = Some(next);
                } else {
                    drawn = None;
                    output.extend_from_slice(boundary.card(cols as usize, now).as_bytes());
                }
                if let Some(error) = &reload_error {
                    let card = Boundary {
                        last: error.clone(),
                        due: now,
                        failures: 0,
                    };
                    let marker = kitty::SYNC_OFF.as_bytes();
                    let synced = output.ends_with(marker);
                    if synced {
                        output.truncate(output.len() - marker.len());
                    }
                    output.extend_from_slice(card.card(cols as usize, now).as_bytes());
                    if synced {
                        output.extend_from_slice(marker);
                    }
                    drawn = None;
                }
                let mut stdout = io::stdout().lock();
                let redraw = terminal.raw && input_redraw;
                let dropped = write_frame(&mut stdout, &output, redraw, &mut replay, ready_event)?;
                drop(stdout);
                for click in dropped {
                    record_click(&mut pane, &paths, click, now, true);
                }
                input_redraw = false;
                if !output.is_empty() {
                    pane.arrival_shown(paths::now());
                }
                traffic.record(
                    if tick || !pane.arrival_overlays().is_empty() {
                        "bridge_flash"
                    } else {
                        why
                    },
                    output.len(),
                );
                if let Some(log) = &frame_log {
                    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(log)
                    {
                        let _ = writeln!(file, "{why}");
                    }
                }
                pressed = false;
                last = Instant::now();
                if covered_wake {
                    wake.drew_full(last);
                } else {
                    wake.drew(last);
                }
            }
            pressed |= recover_terminal(&epoch, &mut restored, &mut drawn, || terminal.resume())?;
            // A pane that paints no picture for a while lets its frame buffers go.
            super::render::drain_frame_caches_if_quiet(Instant::now());
            if let Some(face) = pane.face() {
                face.quiet();
            }
            // A wake that is waiting for its gathering or its spacing shortens the poll.
            let wait = wake.next().map_or(bell::longest(touched.elapsed()), |at| {
                at.saturating_duration_since(Instant::now())
                    .clamp(Duration::from_millis(5), Duration::from_millis(200))
            });
            let wait = pane
                .arrival_wait(paths::now())
                .map_or(wait, |next| wait.min(next));
            let wait = pane.animating().map_or(wait, |next| wait.min(next));
            // A scroll that woke a resting pane comes first, once the first frame is on screen.
            let replaying = drawn.is_some() && !replay.is_empty();
            let input = if replaying {
                Input::Ready
            } else if terminal.raw {
                next_input(wait)?
            } else {
                thread::sleep(wait);
                Input::Quiet
            };
            if input == Input::Gone {
                break;
            }
            if input == Input::Ready {
                pressed |=
                    recover_terminal(&epoch, &mut restored, &mut drawn, || terminal.resume())?;
                let replayed = drawn.is_some().then(|| replay.pop_front()).flatten();
                let read = match replayed {
                    Some(event) => event,
                    // The terminal was recovered just now: draw first, replay after.
                    None if replaying => continue,
                    None => event::read()?,
                };
                // Looking away is no activity, and a focus report is no key: it changes what
                // the pane knows of the terminal and nothing else.
                stirred |= dormant::is_activity(&read);
                if let Some(now_focus) = dormant::Focus::of(&read) {
                    focus = now_focus;
                }
                match read {
                    Event::Resize(_, _) => {
                        input_redraw = true;
                    }
                    Event::Mouse(m) => match m.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            if let Some(face) = pane.face() {
                                // Its targets are its own: the log says what was open around it.
                                let seen = |p: &Pane| p.click_target(0, 0)["popup"].clone();
                                let mut entry = json!({
                                    "row": m.row, "col": m.column, "at": now, "face": true,
                                    "view": face.pane_ref().view, "popup": seen(face.pane_ref()),
                                });
                                face.click(m.column, m.row);
                                entry["after"] = seen(face.pane_ref());
                                log_click(&paths, &entry);
                            } else if !record_click(&mut pane, &paths, m, now, false) {
                                break;
                            }
                            // A tap on the popup's "c copy" puts the text out as the key does.
                            pane.put_out();
                            input_redraw = true;
                        }
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                            if let Some(face) = pane.face() {
                                // Every report already here goes into the next page.
                                let at = super::wake_input::wheel_run(
                                    m,
                                    &mut replay,
                                    ready_event,
                                    |m| {
                                        let up = m.kind == MouseEventKind::ScrollUp;
                                        face.scroll(m.column, m.row, up);
                                    },
                                )?;
                                if at.is_some() {
                                    face.hover(at);
                                }
                                input_redraw = true;
                            } else {
                                let mark = pane.ui_mark();
                                pane.scroll(super::wake_input::scroll_step(m.kind));
                                input_redraw |= pane.ui_mark() != mark;
                            }
                        }
                        MouseEventKind::Moved if pane.face().is_some() => {
                            // Only where it is now counts, not the way there.
                            let mut at = (m.column, m.row);
                            while replay.is_empty() && next_input(Duration::ZERO)? == Input::Ready {
                                match event::read()? {
                                    Event::Mouse(m) if m.kind == MouseEventKind::Moved => {
                                        at = (m.column, m.row);
                                    }
                                    other => replay.push_back(other),
                                }
                            }
                            if let Some(face) = pane.face() {
                                face.hover(Some(at));
                            }
                        }
                        _ => (),
                    },
                    Event::FocusLost => {
                        if let Some(face) = pane.face() {
                            face.hover(None);
                        }
                    }
                    Event::Key(k) if k.kind != event::KeyEventKind::Release => {
                        if k.modifiers.contains(KeyModifiers::CONTROL)
                            && k.code == KeyCode::Char('c')
                        {
                            ENDING.store(true, Ordering::Relaxed);
                            break;
                        }
                        let key = match k.code {
                            KeyCode::Char(c) if pane.editing_goal() => c.to_string(),
                            KeyCode::Char('G') => "G".into(),
                            KeyCode::Enter => "enter".into(),
                            KeyCode::Backspace => "backspace".into(),
                            // Shift+T is its own key (the Team sheet); `t` is Monologue.
                            KeyCode::Char('T') => "T".into(),
                            // Shift+N: "Where the work stands"; `n` is the next folded card.
                            KeyCode::Char('N') => "N".into(),
                            // The classic panel's keys for the Codex compactor.
                            KeyCode::Char(c @ ('A' | 'C')) if pane.face().is_none() => c.into(),
                            KeyCode::Char(c) => c.to_lowercase().to_string(),
                            KeyCode::Esc => "escape".into(),
                            KeyCode::Tab if k.modifiers.contains(KeyModifiers::SHIFT) => {
                                "shift+tab".into()
                            }
                            KeyCode::Tab => "tab".into(),
                            KeyCode::BackTab => "shift+tab".into(),
                            KeyCode::Up => "up".into(),
                            KeyCode::Down => "down".into(),
                            KeyCode::Left => "left".into(),
                            KeyCode::Right => "right".into(),
                            _ => String::new(),
                        };
                        let typing =
                            last_key.is_some_and(|t: Instant| t.elapsed() < Duration::from_secs(1));
                        last_key = Some(Instant::now());
                        // A key the pane does not answer leaves the page as it was: no frame.
                        let mark = pane.ui_mark();
                        if pane.editing_goal() || !(key == "q" && typing) {
                            let kept = match pane.face() {
                                Some(face) => {
                                    // Its picture is its own: draw whatever the key did.
                                    input_redraw = true;
                                    face.key(&key)
                                }
                                None => pane.key(&key),
                            };
                            if !kept {
                                ENDING.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        input_redraw |= pane.put_out();
                        input_redraw |= pane.ui_mark() != mark;
                    }
                    _ => (),
                }
                pressed |= input_redraw;
            }
        }
        if stick.is_some() {
            loop {
                thread::sleep(Duration::from_secs(1));
            }
        }
        Ok(())
    })();
    drop(dreamer);
    watchdog.stop();
    beat.stop();
    std::panic::set_hook(hook);
    drop(terminal);
    // For the test of the end: the SIGTERM that comes just here, with the terminal given back and
    // the pipe, lock and pid file still to remove.
    if std::env::var_os("CSR_PANE_TEST_TERM_AT_END").is_some() {
        unsafe { libc::raise(libc::SIGTERM) };
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    #[test]
    fn test_a_frame_that_raises_draws_the_card_and_the_loop_goes_on() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().into());
        let mut b = Boundary::default();
        assert!(b.run(&p, 1000., || panic!("broken")).is_none());
        assert!(b
            .card(100, 1000.)
            .contains("CSR pane error · broken · retry in 1s"));
        assert!(!b.ready(1000.5));
        assert_eq!(b.run(&p, 1001., || 7), Some(7));
        assert_eq!(b.failures, 0);
    }
    #[test]
    fn test_a_new_session_replaces_the_sid_and_keeps_every_other_argument() {
        let args = |list: &[&str]| {
            list.iter()
                .map(|a| a.into())
                .collect::<Vec<std::ffi::OsString>>()
        };
        for (given, want) in [
            (
                &[
                    "companion",
                    "pane",
                    "--watch",
                    "--sid",
                    "old",
                    "--agent",
                    "w1:p1",
                ][..],
                &[
                    "companion",
                    "pane",
                    "--watch",
                    "--agent",
                    "w1:p1",
                    "--sid",
                    "new",
                ][..],
            ),
            (
                &["companion", "pane", "--sid=old", "--watch"][..],
                &["companion", "pane", "--watch", "--sid", "new"][..],
            ),
            (
                &["companion", "pane", "--watch"][..],
                &["companion", "pane", "--watch", "--sid", "new"][..],
            ),
        ] {
            assert_eq!(with_sid(&args(given), "new"), args(want), "{given:?}");
        }
    }

    #[test]
    fn test_retries_wait_out_the_backoff() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().into());
        let mut b = Boundary::default();
        for (i, wait) in [1., 2., 5., 10., 30., 30.].iter().enumerate() {
            b.run(&p, 1000., || panic!("bad"));
            assert_eq!(b.due, 1000. + wait);
            assert_eq!(b.failures, i + 1);
        }
    }
    #[test]
    fn test_a_narrow_pane_wraps_the_card_over_its_top_rows() {
        let b = Boundary {
            last: "broken frame at pane.rs:12".into(),
            failures: 1,
            due: 5.,
        };
        let card = b.card(12, 0.);
        assert_eq!(card.matches("H\x1b[48;2").count(), 4);
    }
    #[test]
    fn test_the_log_moves_aside_at_one_megabyte_and_starts_again() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().into());
        log_error(&p, "first");
        let log = p.keep.join("pane-errors.log");
        File::options()
            .append(true)
            .open(&log)
            .unwrap()
            .set_len(1 << 20)
            .unwrap();
        log_error(&p, "after token=abc123");
        assert_eq!(
            fs::metadata(p.keep.join("pane-errors.log.1"))
                .unwrap()
                .len(),
            1 << 20
        );
        assert_eq!(fs::read_to_string(log).unwrap(), "after token=[redacted]\n");
    }
    #[test]
    fn test_a_terminal_that_stops_being_one_is_gone_and_a_stdin_that_never_was_is_not() {
        let gone = || Input::Gone;
        let quiet = || Input::Quiet;
        // Linux: the hangup makes isatty fail.
        assert!(lost(true, false, quiet));
        // macOS: isatty holds and poll says hangup.
        assert!(lost(true, true, gone));
        // A live terminal.
        assert!(!lost(true, true, quiet));
        // Redirected input never counts, whatever poll would say of a closed pipe.
        assert!(!lost(false, false, gone));
        assert!(!lost(false, true, gone));
    }
    #[test]
    fn test_a_descriptor_poll_cannot_watch_is_slept_on_not_spun_on() {
        // A descriptor number no process has open: poll answers POLLNVAL at once.
        let start = Instant::now();
        assert_eq!(wait_on(900_000, Duration::from_millis(150)), Input::Quiet);
        assert!(
            start.elapsed() >= Duration::from_millis(140),
            "returned after {:?}: a busy wait",
            start.elapsed()
        );
    }
    #[test]
    fn test_the_heartbeat_stops_when_the_loop_stalls_and_when_stopped() {
        let d = tempfile::tempdir().unwrap();
        let mine = PidFile::new(&Paths::new(d.path().into()), "s").unwrap();
        let path = mine.path.clone().unwrap();
        let mut beat = Heartbeat::start(
            mine.record.clone(),
            Duration::from_millis(10),
            Duration::from_millis(60),
        );
        thread::sleep(Duration::from_millis(120));
        let old = mtime(&path);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(mtime(&path), old);
        beat.alive();
        thread::sleep(Duration::from_millis(30));
        assert_ne!(mtime(&path), old);
        beat.stop();
        let old = mtime(&path);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(mtime(&path), old);
    }
}

#[cfg(test)]
mod reload_regressions {
    use super::*;
    fn script(path: &Path, text: &str) {
        crate::exec_script::write_executable(path, text);
    }
    #[test]
    fn reload_requires_an_existing_stable_binary_and_successful_version_probe() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("engine");
        let now = Instant::now();
        let mut reload = Reload::new(&path, now);
        assert!(reload.poll(&path, now, false).is_err());
        script(&path, "#!/bin/sh\nexit 1\n");
        assert!(!reload.poll(&path, now, false).unwrap());
        assert!(!reload
            .poll(&path, now + Duration::from_millis(999), false)
            .unwrap());
        assert!(reload
            .poll(&path, now + Duration::from_secs(1), false)
            .is_err());
        assert!(!reload
            .poll(&path, now + Duration::from_secs(2), false)
            .unwrap());
        script(&path, "#!/bin/sh\nprintf 'csr-engine-companion 1.0\\n'\n");
        assert!(!reload
            .poll(&path, now + Duration::from_secs(3), false)
            .unwrap());
        assert!(reload
            .poll(&path, now + Duration::from_secs(4), false)
            .unwrap());
    }
    /// Matched counters: a quiet pane's loop turns every 200 ms. Looks at the engine binary
    /// per 10 simulated seconds, before (every pass) and after (the gate).
    #[test]
    fn a_quiet_loop_looks_at_the_engine_once_a_second_not_every_pass() {
        let start = Instant::now();
        let (mut last, mut looks, passes) = (None, 0, 50);
        for pass in 0..passes {
            let now = start + Duration::from_millis(200 * pass);
            if reload_look_due(last, now, false) {
                last = Some(now);
                looks += 1;
            }
        }
        assert_eq!((passes, looks), (50, 10), "before: 50 looks, after: 10");
    }
    #[test]
    fn a_forced_restart_and_a_new_target_look_at_once() {
        let now = Instant::now();
        assert!(
            reload_look_due(None, now, false),
            "first pass, or a new target"
        );
        assert!(!reload_look_due(
            Some(now),
            now + Duration::from_millis(999),
            false
        ));
        assert!(reload_look_due(Some(now), now + RELOAD_EVERY, false));
        assert!(
            reload_look_due(Some(now), now, true),
            "force skips the wait"
        );
    }
    #[test]
    fn the_override_file_points_the_pane_at_a_build_and_its_removal_brings_it_home() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("installed");
        let dev = d.path().join("dev");
        script(&dev, "#!/bin/sh\nprintf 'csr-engine-companion 1.0\\n'\n");
        assert_eq!(engine_target(d.path(), &home), home);
        // A relative path, or one that is not a file, is ignored.
        fs::write(d.path().join(ENGINE_OVERRIDE), "dev\n").unwrap();
        assert_eq!(engine_target(d.path(), &home), home);
        fs::write(
            d.path().join(ENGINE_OVERRIDE),
            format!("{}\n", d.path().display()),
        )
        .unwrap();
        assert_eq!(engine_target(d.path(), &home), home);
        fs::write(
            d.path().join(ENGINE_OVERRIDE),
            format!("{}\n", dev.display()),
        )
        .unwrap();
        assert_eq!(engine_target(d.path(), &home), dev);
        fs::remove_file(d.path().join(ENGINE_OVERRIDE)).unwrap();
        assert_eq!(engine_target(d.path(), &home), home);
    }
    #[test]
    fn switching_to_another_binary_reloads_once_it_is_stable_and_probed() {
        let d = tempfile::tempdir().unwrap();
        let dev = d.path().join("dev");
        script(&dev, "#!/bin/sh\nprintf 'csr-engine-companion 1.0\\n'\n");
        let now = Instant::now();
        let mut reload = Reload::switch(&dev, now);
        assert!(!reload.settled());
        assert!(!reload.poll(&dev, now, false).unwrap());
        assert!(reload
            .poll(&dev, now + Duration::from_secs(1), false)
            .unwrap());
    }
    #[test]
    fn a_probe_that_is_not_the_companion_is_not_executed() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("engine");
        let now = Instant::now();
        let mut reload = Reload::new(&path, now);
        script(&path, "#!/bin/sh\nexit 0\n");
        assert!(!reload.poll(&path, now, false).unwrap());
        assert!(reload
            .poll(&path, now + Duration::from_secs(1), false)
            .is_err());
    }
    #[test]
    fn a_reload_error_clears_once_the_running_binary_is_back() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("engine");
        let aside = d.path().join("aside");
        script(&path, "#!/bin/sh\nprintf 'csr-engine-companion 1.0\\n'\n");
        let now = Instant::now();
        let mut reload = Reload::new(&path, now);
        assert!(reload.settled());
        fs::rename(&path, &aside).unwrap();
        assert!(reload.poll(&path, now, false).is_err());
        assert!(!reload.settled());
        fs::rename(&aside, &path).unwrap();
        assert!(!reload
            .poll(&path, now + Duration::from_secs(2), false)
            .unwrap());
        assert!(reload.settled());
    }
    #[test]
    fn a_binary_that_changes_during_its_probe_is_not_executed() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("engine");
        let now = Instant::now();
        let mut reload = Reload::new(&path, now);
        script(&path, "#!/bin/sh\nprintf 'changed' >> \"$0\"\nexit 0\n");
        assert!(!reload.poll(&path, now, false).unwrap());
        assert!(reload
            .poll(&path, now + Duration::from_secs(1), false)
            .is_err());
    }
    #[test]
    fn panic_recovery_rearms_before_the_error_card_and_invalidates_other_thread_frames() {
        let epoch = Arc::new(AtomicUsize::new(0));
        let worker = epoch.clone();
        std::thread::spawn(move || worker.fetch_add(1, Ordering::Release))
            .join()
            .unwrap();
        let mut seen = 0;
        let mut drawn = Some(Drawn {
            cols: 1,
            rows: 1,
            written: vec!["old".into()],
            placed: vec![],
            ids: vec![],
        });
        let mut resumed = false;
        let recovered = recover_terminal(&epoch, &mut seen, &mut drawn, || {
            resumed = true;
            Ok(())
        })
        .unwrap();
        assert!(
            recovered,
            "a recovery is a reason to draw, past both gates: the pictures are gone"
        );
        assert!(
            !recover_terminal(&epoch, &mut seen, &mut drawn, || panic!("only once")).unwrap(),
            "and only once"
        );
        assert!(
            resumed,
            "raw mode and mouse capture must precede cards and input"
        );
        assert!(
            drawn.is_none(),
            "another thread's panic requires a full repaint"
        );
        assert_eq!(seen, 1);
    }
}

#[cfg(test)]
mod failed_exec_tests {
    use super::*;
    #[test]
    fn failed_exec_resumes_the_terminal_and_keeps_heartbeat_and_pid_ownership() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().into());
        let mine = PidFile::new(&paths, "s").unwrap();
        let path = mine.path.as_ref().unwrap().clone();
        let before = mtime(&path);
        let mut beat = Heartbeat::start(
            mine.record.clone(),
            Duration::from_millis(5),
            Duration::from_secs(1),
        );
        let mut resumed = false;
        let error = failed_exec(
            || io::Error::other("exec refused"),
            || {
                resumed = true;
                Ok(())
            },
        );
        assert!(resumed);
        assert!(error.contains("exec refused"));
        std::thread::sleep(Duration::from_millis(30));
        assert_ne!(mtime(&path), before);
        beat.stop();
        drop(mine);
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod probe_timeout_tests {
    use super::*;
    #[test]
    fn a_version_probe_that_hangs_is_stopped_after_five_seconds() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("engine");
        let now = Instant::now();
        let mut reload = Reload::new(&path, now);
        crate::exec_script::write_executable(&path, "#!/bin/sh\nexec /bin/sleep 10\n");
        assert!(!reload.poll(&path, now, false).unwrap());
        let started = Instant::now();
        let error = reload
            .poll(&path, now + Duration::from_secs(1), false)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(8));
    }
}

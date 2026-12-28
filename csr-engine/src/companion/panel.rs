//! Which panel `companion pane` draws: the picture panel (`bin/csr-rune.rs`) or the classic one.
//!
//! The picture panel is the default, for a Claude, a Codex and an agy session alike. The classic
//! one is drawn when this build holds no picture panel, when the terminal shows no pictures
//! (`kitty::pixels_enabled`), when `CSR_COMPANION_RENDERER=classic` asks for it, or when the
//! picture panel could not start on this machine.
//!
//! "Could not start" is found out before anything is written to the terminal. The panel opens the
//! GPU and draws its first page off-screen; an error, a panic, a crash or no answer in time ends
//! the attempt. The process then execs itself once with `GAVE_UP` set (the same pid, so the pid
//! file, the wake pipe's name and herdr's split all hold), draws the classic panel, and writes the
//! reason to `pane-errors.log`. A picture panel that fails three draws in a row later goes the same
//! way. The mark stays through rests and session changes, so there is no loop of failed starts.
//!
//! A fault can pass, so the classic panel tries the picture panel again: 1, 5, 30 and then every
//! 60 minutes after a failed try (`WAITS`), once nobody has touched it for 30 seconds. A new
//! engine on disk drops the mark (`fresh_try`) and gets its own try at once.
use super::{
    cli::PaneArgs,
    clipboard::{self, CopyEnd},
    pane::Pane,
    paths::{self, Paths},
    render::kitty,
    watch,
};
use std::{
    ffi::{CString, OsStr, OsString},
    io,
    os::unix::{ffi::OsStrExt, process::CommandExt},
    panic::{catch_unwind, AssertUnwindSafe},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering},
        mpsc, Mutex, OnceLock, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

/// The off switch: `classic` keeps the panel of 10.1.5. Anything else is the default.
pub const SWITCH: &str = "CSR_COMPANION_RENDERER";
pub const CLASSIC: &str = "classic";
/// Set by this process for the one it becomes: why the picture panel could not start, and once
/// that is in the log, `NOTED`.
const GAVE_UP: &str = "CSR_COMPANION_PANEL_GAVE_UP";
const NOTED: &str = "noted";
/// Goes with `GAVE_UP`: the tries that failed, and when the next one is due (epoch seconds).
const AGAIN: &str = "CSR_COMPANION_PANEL_AGAIN";
/// Minutes from a failed try to the next one; the last value repeats.
const WAITS: [u64; 4] = [1, 5, 30, 60];
/// The panels change over only when nobody has used the classic one for this long.
const QUIET: Duration = Duration::from_secs(30);
/// A picture panel that drew for this long was well: its next fault counts as the first one.
const WELL: Duration = Duration::from_secs(600);
/// How long the first page may take, without the time the pane reads its data (`reading`). A cold
/// start on a busy machine takes one or two seconds.
const START: Duration = Duration::from_secs(10);
/// How often the clock of a start looks.
const TICK: Duration = Duration::from_millis(50);

/// What the picture panel's own code reads from the environment, with the values it is drawn
/// with. The first says "the picture panel draws here" to the shared code.
pub const SETTINGS: [(&str, &str); 6] = [
    (SWITCH, "rune-v3-test"),
    ("CSR_RUNE_IN_PANE", "1"),
    ("CSR_RUNE_LAYOUT", "journal"),
    ("CSR_RUNE_HOME", "edition"),
    ("CSR_RUNE_STUDY", "tide"),
    ("CSR_RUNE_COPY", "1"),
];

/// Another picture of the same pane. The loop (`watch`) keeps everything that makes a pane: its
/// lifecycle, wakes, sleep and input reading. The face only draws and answers input.
pub trait Face {
    fn pane_ref(&self) -> &Pane;
    fn pane(&mut self) -> &mut Pane;
    /// The bytes that bring the terminal up to date; empty when nothing changed.
    /// `data`: recompose first. `fresh`: the screen holds nothing of ours.
    fn draw(&mut self, cols: usize, rows: usize, data: bool, fresh: bool) -> Vec<u8>;
    /// The next step of a bridge arrival. False: there was none, so recompose the page.
    fn arrive(&mut self, now: f64) -> bool;
    fn click(&mut self, col: u16, row: u16);
    /// A click that came while the picture changed. True: it was taken, for both pictures have
    /// the same target there.
    fn late_click(&mut self, col: u16, row: u16) -> bool;
    /// The pointer is over a cell, or (None) no longer over the pane.
    fn hover(&mut self, at: Option<(u16, u16)>);
    fn scroll(&mut self, col: u16, row: u16, up: bool);
    /// False ends the pane.
    fn key(&mut self, key: &str) -> bool;
    /// How soon the next animation frame is wanted; `None` at rest.
    fn animating(&self) -> Option<Duration>;
    /// herdr brought `tab` to the front. True: draw now.
    fn focused(&mut self, tab: &str) -> bool;
    /// Nobody sees it: whether its data changed is not even looked at.
    fn away(&self) -> bool;
    /// How the copy ended that the last click or key asked for.
    fn copied(&mut self, end: CopyEnd);
    /// Every turn of the loop: what only drawing needs goes when nothing is drawn for a while.
    fn quiet(&mut self);
}
/// The loop's pane, whoever holds it: `watch` reaches it as a `Pane` either way.
pub(super) enum Shown {
    Cards(Box<Pane>),
    Face(Box<dyn Face>),
}
impl std::ops::Deref for Shown {
    type Target = Pane;
    fn deref(&self) -> &Pane {
        match self {
            Self::Cards(pane) => pane,
            Self::Face(face) => face.pane_ref(),
        }
    }
}
impl std::ops::DerefMut for Shown {
    fn deref_mut(&mut self) -> &mut Pane {
        match self {
            Self::Cards(pane) => pane,
            Self::Face(face) => face.pane(),
        }
    }
}
impl Shown {
    pub(super) fn face(&mut self) -> Option<&mut Box<dyn Face>> {
        match self {
            Self::Cards(_) => None,
            Self::Face(face) => Some(face),
        }
    }
    pub(super) fn animating(&self) -> Option<Duration> {
        match self {
            Self::Cards(_) => None,
            Self::Face(face) => face.animating(),
        }
    }
    /// Put what a click or a key wants copied on the clipboard, and tell the face how that went.
    /// False: there was nothing to copy.
    pub(super) fn put_out(&mut self) -> bool {
        let Some(text) = self.take_copy() else {
            return false;
        };
        let end = clipboard::copy(&text);
        if let Some(face) = self.face() {
            face.copied(end);
        }
        true
    }
}

/// Builds the picture panel over the loop's pane, with its first page drawn off-screen.
pub type Make = fn(Pane, &PaneArgs) -> Result<Box<dyn Face>, String>;
static MAKE: OnceLock<Make> = OnceLock::new();
/// The binary names its picture panel here: the library cannot see it.
pub fn register(make: Make) {
    let _ = MAKE.set(make);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    Picture,
    Classic(&'static str),
}
pub fn choose(built: bool, switch: Option<&str>, gave_up: bool, pictures: bool) -> Choice {
    if !built {
        Choice::Classic("not in this build")
    } else if switch.map(str::trim) == Some(CLASSIC) {
        Choice::Classic("switched off")
    } else if gave_up {
        Choice::Classic("it could not start here")
    } else if !pictures {
        Choice::Classic("the terminal shows no pictures")
    } else {
        Choice::Picture
    }
}

/// The picture panel for this pane, or `None` for the classic one. Called before any thread.
pub(super) fn picked(paths: &Paths) -> Option<Make> {
    let why = std::env::var(GAVE_UP).ok();
    if let Some(why) = why.as_deref().filter(|why| *why != NOTED) {
        watch::log_error(paths, &line(why));
        std::env::set_var(GAVE_UP, NOTED);
    }
    let make = MAKE.get().copied();
    let next = std::env::var(AGAIN).ok().as_deref().and_then(Again::read);
    let waits = why.is_some() && !next.is_some_and(|next| next.due(paths::now()));
    let switch = std::env::var(SWITCH).ok();
    let choice = |gave_up| {
        choose(
            make.is_some(),
            switch.as_deref(),
            gave_up,
            kitty::pixels_enabled(),
        )
    };
    if choice(waits) != Choice::Picture {
        // Only the failed try stands in the way: `again_due` says when to try once more.
        if choice(false) == Choice::Picture {
            *NEXT.lock().unwrap_or_else(PoisonError::into_inner) = next;
        }
        // An exec can hand the classic panel what the picture panel had set for itself.
        for (name, value) in &SETTINGS[..2] {
            if std::env::var_os(name).is_some_and(|v| v == *value) {
                std::env::remove_var(name);
            }
        }
        return None;
    }
    // What a person set for the look stays; the first two are facts about this process.
    for (at, (name, value)) in SETTINGS.iter().enumerate() {
        if at < 2 || std::env::var_os(name).is_none() {
            std::env::set_var(name, value);
        }
    }
    make
}
fn line(why: &str) -> String {
    format!(
        "{} pid {} picture panel: {why}. The classic panel took over.",
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
        std::process::id(),
    )
}

/// The next try of the picture panel after `failed` tries that went wrong.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Again {
    failed: usize,
    at: f64,
}
/// Set while the classic panel stands in for the picture panel.
static NEXT: Mutex<Option<Again>> = Mutex::new(None);
/// The coming exec is such a try, and not a new engine's first one.
static TRYING_AGAIN: AtomicBool = AtomicBool::new(false);
/// When this process began to start the picture panel.
static STARTED: OnceLock<Instant> = OnceLock::new();
impl Again {
    fn read(text: &str) -> Option<Self> {
        let (failed, at) = text.split_once(' ')?;
        Some(Self {
            failed: failed.parse().ok()?,
            at: at.parse().ok()?,
        })
    }
    fn write(self) -> String {
        format!("{} {}", self.failed, self.at)
    }
    /// One more failed try. `drew`: how long the picture panel had been up.
    fn after(before: Option<Self>, drew: Duration, now: f64) -> Self {
        let failed = before.filter(|_| drew < WELL).map_or(0, |b| b.failed);
        Self {
            failed: failed + 1,
            at: now + wait(failed).as_secs_f64(),
        }
    }
    fn due(self, now: f64) -> bool {
        // A clock that was set back must not put the try off for longer than any wait.
        now >= self.at || self.at - now > (60 * WAITS[WAITS.len() - 1]) as f64
    }
}
fn wait(failed: usize) -> Duration {
    let minutes = WAITS[failed.min(WAITS.len() - 1)];
    test_ms("CSR_PANE_TEST_AGAIN_MS").unwrap_or(Duration::from_secs(60 * minutes))
}
/// Whether the classic panel starts this engine once more now, for another try of the picture
/// panel. `quiet`: how long nobody has used the pane. If that start comes to nothing, the next
/// one waits its full time again.
pub(super) fn again_due(now: f64, quiet: Duration) -> bool {
    let mut next = NEXT.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(again) = next.as_mut() else {
        return false;
    };
    let wait = wait(again.failed);
    if !again.due(now) || quiet < QUIET.min(wait) {
        return false;
    }
    again.at = now + wait.as_secs_f64();
    TRYING_AGAIN.store(true, Ordering::Relaxed);
    true
}

/// This process's environment for the classic panel: without what `picked` set, and with `why`.
fn classic_env(why: &str) -> Vec<(OsString, OsString)> {
    let ours = |name: &OsStr, value: &OsStr| {
        [GAVE_UP, AGAIN].iter().any(|n| name == *n)
            || SETTINGS.iter().any(|(n, v)| name == *n && value == *v)
    };
    let mut env: Vec<_> = std::env::vars_os()
        .filter(|(name, value)| !ours(name, value))
        .collect();
    let carried = crate::malloc_role::carried();
    env.retain(|(name, _)| !carried.iter().any(|(n, _)| name == n));
    env.extend(carried.into_iter().map(|(n, v)| (n.into(), v)));
    // One line of plain text: it goes to a log.
    let why = super::render::text::one_line(why, 300);
    env.push((GAVE_UP.into(), why.into()));
    let before = std::env::var(AGAIN).ok().as_deref().and_then(Again::read);
    let drew = STARTED.get().map_or(Duration::ZERO, Instant::elapsed);
    let next = Again::after(before, drew, paths::now());
    env.push((AGAIN.into(), next.write().into()));
    env
}
/// Become the classic panel. Comes back only when the exec failed.
pub(super) fn give_up(why: &str) -> io::Error {
    loud();
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return error,
    };
    Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env_clear()
        .envs(classic_env(why))
        .exec()
}
/// A new engine is about to run in this pane: whatever stopped the old one is not its fault. Or
/// the same engine tries again: then its failed tries still count.
pub(super) fn fresh_try(command: &mut Command) -> &mut Command {
    if !TRYING_AGAIN.load(Ordering::Relaxed) {
        command.env_remove(AGAIN);
    }
    command.env_remove(GAVE_UP)
}

/// Whether this process draws the picture panel, or tries to.
static PICTURE: AtomicBool = AtomicBool::new(false);
/// Where stderr went before `quiet`, or -1.
static STDERR: AtomicI32 = AtomicI32::new(-1);
/// A graphics library writes its warnings to stderr, and in a panel that is the picture. Send
/// them nowhere while the picture is up. A stderr that is not the terminal is left alone.
pub(super) fn quiet() {
    unsafe {
        if !PICTURE.load(Ordering::Relaxed)
            || STDERR.load(Ordering::Relaxed) >= 0
            || libc::isatty(libc::STDERR_FILENO) != 1
        {
            return;
        }
        let kept = libc::fcntl(libc::STDERR_FILENO, libc::F_DUPFD_CLOEXEC, 3);
        let nowhere = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if kept >= 0 && nowhere >= 0 {
            libc::dup2(nowhere, libc::STDERR_FILENO);
            STDERR.store(kept, Ordering::Relaxed);
        }
        if nowhere >= 0 {
            libc::close(nowhere);
        }
    }
}
/// Give stderr back. Only calls a signal handler may make.
pub(super) fn loud() {
    let kept = STDERR.swap(-1, Ordering::Relaxed);
    if kept >= 0 {
        unsafe {
            libc::dup2(kept, libc::STDERR_FILENO);
            libc::close(kept);
        }
    }
}

/// The exec of the classic panel with everything prepared, for the two places that can prepare
/// nothing: a thread beside a stuck start, and a signal handler.
struct Escape {
    path: CString,
    argv: Vec<*const libc::c_char>,
    /// One environment for each `Fate`.
    envs: [Vec<*const libc::c_char>; 2],
    _held: Vec<CString>,
}
// SAFETY: the pointers go to the `CString`s it holds, and nothing changes after it is built.
unsafe impl Send for Escape {}
unsafe impl Sync for Escape {}
#[derive(Clone, Copy)]
enum Fate {
    Stuck = 0,
    Crashed = 1,
}
static ESCAPE: OnceLock<Escape> = OnceLock::new();
impl Escape {
    fn prepare(limit: Duration) -> io::Result<Self> {
        let mut held = Vec::new();
        let mut keep = |bytes: Vec<u8>| -> io::Result<*const libc::c_char> {
            // The `CString`'s buffer does not move when the vector grows.
            held.push(CString::new(bytes)?);
            Ok(held.last().map_or(std::ptr::null(), |s| s.as_ptr()))
        };
        let mut argv = Vec::new();
        for arg in std::env::args_os() {
            argv.push(keep(arg.as_bytes().to_vec())?);
        }
        argv.push(std::ptr::null());
        let mut env_for = |why: &str| -> io::Result<Vec<*const libc::c_char>> {
            let mut env = Vec::new();
            for (name, value) in classic_env(why) {
                env.push(keep([name.as_bytes(), b"=", value.as_bytes()].concat())?);
            }
            env.push(std::ptr::null());
            Ok(env)
        };
        let envs = [
            env_for(&format!("no first page after {} s", limit.as_secs_f32()))?,
            env_for("it crashed while it drew its first page")?,
        ];
        Ok(Self {
            path: CString::new(std::env::current_exe()?.as_os_str().as_bytes())?,
            argv,
            envs,
            _held: held,
        })
    }
    /// Only calls a signal handler may make.
    fn go(&self, fate: Fate) {
        loud();
        unsafe {
            // A handler runs with its signal blocked, and an exec keeps the mask.
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::pthread_sigmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            libc::execve(
                self.path.as_ptr(),
                self.argv.as_ptr(),
                self.envs[fate as usize].as_ptr(),
            );
        }
    }
}

const TRYING: u8 = 0;
const PASSED: u8 = 1;
const LEFT: u8 = 2;
static TRIAL: AtomicU8 = AtomicU8::new(TRYING);
fn decide(end: u8) -> bool {
    TRIAL
        .compare_exchange(TRYING, end, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}
const CRASHES: [libc::c_int; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGABRT,
    libc::SIGTRAP,
    libc::SIGFPE,
];
extern "C" fn crashed(signal: libc::c_int) {
    if decide(LEFT) {
        if let Some(escape) = ESCAPE.get() {
            escape.go(Fate::Crashed);
        }
    }
    // The exec failed, or this is a second crash: end as the signal says.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}
struct Crashes([libc::sigaction; 6]);
impl Crashes {
    fn caught() -> Self {
        Self(CRASHES.map(|signal| unsafe {
            let mut new: libc::sigaction = std::mem::zeroed();
            new.sa_sigaction = crashed as *const () as libc::sighandler_t;
            new.sa_flags = libc::SA_ONSTACK;
            libc::sigemptyset(&mut new.sa_mask);
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, &new, &mut old);
            old
        }))
    }
}
impl Drop for Crashes {
    fn drop(&mut self) {
        for (signal, old) in CRASHES.iter().zip(&self.0) {
            unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
        }
    }
}

/// A shorter time that a test asks for, in milliseconds.
fn test_ms(name: &str) -> Option<Duration> {
    if !cfg!(feature = "test-seams") {
        return None;
    }
    let ms = std::env::var(name).ok()?.parse().ok()?;
    Some(Duration::from_millis(ms))
}
/// How long a start may take.
fn limit() -> Duration {
    test_ms("CSR_PANE_TEST_START_MS").unwrap_or(START)
}
/// For tests: a start that goes wrong in the way the environment names. With
/// `CSR_PANE_TEST_START_WHILE`, only as long as that file is there.
#[cfg(feature = "test-seams")]
fn sabotage() -> Result<(), String> {
    if std::env::var_os("CSR_PANE_TEST_START_WHILE")
        .is_some_and(|file| !std::path::Path::new(&file).exists())
    {
        return Ok(());
    }
    match std::env::var("CSR_PANE_TEST_START").ok().as_deref() {
        Some("no-gpu") => Err("no GPU (a test said so)".into()),
        Some("panic") => panic!("a test asked this start to panic"),
        Some("hang") => loop {
            thread::sleep(Duration::from_secs(1));
        },
        Some("crash") => unsafe {
            libc::raise(libc::SIGSEGV);
            Ok(())
        },
        _ => Ok(()),
    }
}

/// The pane is reading its data.
static READING: AtomicBool = AtomicBool::new(false);
/// Read the pane's data with the clock of a start stopped. A long session takes many seconds to
/// read for the first time (781 MB: 10.7 s on a busy laptop). That says nothing about whether this
/// machine can draw the page, and the classic panel would only have to read it all again.
pub fn reading<T>(read: impl FnOnce() -> T) -> T {
    READING.store(true, Ordering::SeqCst);
    if TRIAL.load(Ordering::SeqCst) == TRYING {
        thread::sleep(test_ms("CSR_PANE_TEST_READ_MS").unwrap_or_default());
    }
    let out = read();
    READING.store(false, Ordering::SeqCst);
    out
}

/// Start the picture panel, or become the classic one. An error only when even that failed.
pub(super) fn start(
    make: impl FnOnce() -> Result<Box<dyn Face>, String>,
) -> anyhow::Result<Box<dyn Face>> {
    let _ = STARTED.set(Instant::now());
    let limit = limit();
    let _ = ESCAPE.set(Escape::prepare(limit)?);
    PICTURE.store(true, Ordering::Relaxed);
    quiet();
    // An unchanged room is not read again on a timer.
    super::bridge_view::keep_room_reads(true);
    let crashes = Crashes::caught();
    let (passed, wait) = mpsc::channel::<()>();
    let clock = thread::spawn(move || {
        let mut left = limit;
        while !left.is_zero() {
            let step = left.min(TICK);
            if wait.recv_timeout(step) != Err(mpsc::RecvTimeoutError::Timeout) {
                return;
            }
            if !READING.load(Ordering::SeqCst) {
                left -= step;
            }
        }
        if decide(LEFT) {
            if let Some(escape) = ESCAPE.get() {
                escape.go(Fate::Stuck);
            }
            // Not even the exec worked, and the start is stuck for good.
            std::process::exit(1);
        }
    });
    // A panic says its words in the log, not on the screen.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let made = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(feature = "test-seams")]
        sabotage()?;
        make()
    }));
    std::panic::set_hook(hook);
    if !decide(if matches!(made, Ok(Ok(_))) {
        PASSED
    } else {
        LEFT
    }) {
        // The clock ran out first: its thread is replacing this process.
        loop {
            thread::park();
        }
    }
    drop(passed);
    let _ = clock.join();
    drop(crashes);
    let why = match made {
        Ok(Ok(face)) => return Ok(face),
        Ok(Err(why)) => why,
        Err(panic) => {
            let words = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("no words");
            format!("it panicked: {words}")
        }
    };
    Err(anyhow::anyhow!("{why}; {}", give_up(&why)))
}

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;

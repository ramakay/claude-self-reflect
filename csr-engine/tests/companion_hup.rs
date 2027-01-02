//! A pane whose terminal goes away ends, and a pane always answers SIGTERM.
//!
//! The pane runs on a real pty here. A hung-up terminal reads as end of file, and crossterm's
//! reader takes a read of zero bytes for "nothing yet" and asks again at once, so a pane that
//! only polls for events never comes back to its own loop: it burns a core and ignores signals.
#![cfg(unix)]
#[path = "support/exec_script.rs"]
mod exec_script;
#[path = "support/goal_pane_pty.rs"]
mod goal_pane;
#[path = "support/spawn_retry.rs"]
mod spawn_retry;
use std::{
    fs,
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const SID: &str = "hup-test";
/// The tests run side by side. A child that inherited another test's master would keep that
/// terminal alive, so the pty and the child it feeds are made one test at a time, with the
/// master and slave closed on exec.
static SPAWN: Mutex<()> = Mutex::new(());

#[test]
fn a_dormant_pane_execs_the_replaced_image_on_its_first_heartbeat() {
    let home = tempfile::tempdir().unwrap();
    let engine = home.path().join("csr-engine");
    let replacement = home.path().join("replacement");
    exec_script::copy_executable(Path::new(env!("CARGO_BIN_EXE_csr-engine")), &engine);
    exec_script::write_executable(
        &replacement,
        b"#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/watch-argv\"\n",
    );
    let args = [
        "companion",
        "pane",
        "--watch",
        "--repo",
        home.path().to_str().unwrap(),
        "--sid",
        SID,
    ];
    let mut pane = spawn_retry::ChildGuard(spawn_retry::spawn_retrying(
        Command::new(&engine)
            .args(args)
            .arg("--dormant")
            .env("HOME", home.path())
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("HERDR_PANE_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::null()),
    ));
    let pid_file = home.path().join(format!(
        ".claude-self-reflect/csr-companion/panes/{SID}.json"
    ));
    let start = Instant::now();
    while !pid_file.exists() {
        assert!(start.elapsed() < Duration::from_secs(15) && pane.0.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(25));
    }
    fs::rename(replacement, &engine).unwrap();
    let swapped = Instant::now();
    loop {
        if let Some(status) = pane.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            swapped.elapsed() < Duration::from_secs(8),
            "missed first five-second look"
        );
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        fs::read_to_string(home.path().join("watch-argv"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        args
    );
}

struct Pane {
    child: Child,
    // `Some` until the terminal is closed.
    master: Option<(JoinHandle<fs::File>, Arc<AtomicBool>)>,
    // Everything the pane wrote to its terminal.
    shown: Arc<Mutex<Vec<u8>>>,
    home: tempfile::TempDir,
}
impl Drop for Pane {
    fn drop(&mut self) {
        // Only this test's own child is ever signalled, including after a failed assertion.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Pane {
    /// Start `companion pane --watch` on a fresh pty. With `controlling`, the pty is the pane's
    /// controlling terminal in a session of its own, as in a terminal emulator: its hangup then
    /// also sends SIGHUP.
    fn start(controlling: bool) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), controlling, &[])
    }
    fn start_in(home: tempfile::TempDir, controlling: bool, envs: &[(&str, &str)]) -> Self {
        Self::start_at(
            home,
            controlling,
            envs,
            Path::new(env!("CARGO_MANIFEST_DIR")),
            80,
        )
    }
    fn start_at(
        home: tempfile::TempDir,
        controlling: bool,
        envs: &[(&str, &str)],
        repo: &Path,
        cols: u16,
    ) -> Self {
        let spawning = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize {
            ws_row: 30,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
        for fd in [master, slave] {
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        command
            .env("HOME", home.path())
            .env("TERM_PROGRAM", "kitty")
            // The same loop runs both panels; `companion_panel.rs` runs the picture one.
            .env("CSR_COMPANION_RENDERER", "classic")
            .env_remove("CSR_COMPANION_PIXELS")
            .env_remove("CSR_PANE_HERDR_EVENTS")
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("CSR_PANE_HOME_ENGINE")
            .args([
                "companion",
                "pane",
                "--repo",
                repo.to_str().unwrap(),
                "--watch",
                "--sid",
                SID,
            ])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap());
        command.envs(envs.iter().copied());
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("HERDR") {
                command.env_remove(key);
            }
        }
        if controlling {
            unsafe {
                command.pre_exec(|| {
                    libc::setsid();
                    libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                    Ok(())
                });
            }
        }
        let child = command.spawn().unwrap();
        drop((slave, command));
        drop(spawning);
        // Nobody reads a terminal's output but its emulator: keep draining, or the pane blocks
        // on a full pty.
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let stop = Arc::new(AtomicBool::new(false));
        let ended = stop.clone();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let kept = shown.clone();
        let drain = thread::spawn(move || {
            let mut master = master;
            let mut sink = [0u8; 8192];
            while !ended.load(Ordering::Relaxed) {
                match master.read(&mut sink) {
                    Ok(n @ 1..) => kept.lock().unwrap().extend_from_slice(&sink[..n]),
                    _ => thread::sleep(Duration::from_millis(5)),
                }
            }
            master
        });
        let pane = Self {
            child,
            master: Some((drain, stop)),
            shown,
            home,
        };
        let up = Instant::now();
        while !pane.wake().exists() && up.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(pane.wake().exists(), "the pane came up");
        // Raw mode and the first frames come just after.
        thread::sleep(Duration::from_millis(500));
        pane
    }
    fn panes(&self) -> PathBuf {
        self.home
            .path()
            .join(".claude-self-reflect/csr-companion/panes")
    }
    fn wake(&self) -> PathBuf {
        self.panes().join(format!("{SID}.{}.wake", self.child.id()))
    }
    fn lock(&self) -> PathBuf {
        self.panes().join(format!("{SID}.{}.lock", self.child.id()))
    }
    fn pid_file(&self) -> PathBuf {
        self.panes().join(format!("{SID}.json"))
    }
    /// The terminal goes away: its emulator (or multiplexer) dies and the master is closed.
    fn close_terminal(&mut self) {
        let (drain, stop) = self.master.take().unwrap();
        stop.store(true, Ordering::Relaxed);
        drop(drain.join().unwrap());
    }
    fn signal(&self, signal: libc::c_int) {
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }
    fn terminate(&self) {
        self.signal(libc::SIGTERM);
    }
    /// Whether the pane gave the terminal back (cursor shown again) before it ended.
    fn restored_the_terminal(&self) -> bool {
        let shown = self.shown.lock().unwrap();
        shown.windows(6).any(|w| w == b"\x1b[?25h")
    }
    /// The exit status, if the pane ends within `within`.
    fn ends_within(&mut self, within: Duration) -> Option<ExitStatus> {
        let start = Instant::now();
        while start.elapsed() < within {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.child.try_wait().unwrap()
    }
    fn left_nothing_behind(&self) {
        for left in [self.wake(), self.lock(), self.pid_file()] {
            assert!(!exists(&left), "{} was left behind", left.display());
        }
    }
}
fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

#[test]
fn queued_mouse_down_is_logged_once_and_escape_is_replayed() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join(".claude-self-reflect");
    fs::create_dir(&data).unwrap();
    rusqlite::Connection::open(data.join("csr-engine.db"))
        .unwrap()
        .execute_batch(include_str!("fixtures/companion/home.sql"))
        .unwrap();
    let mut pane = Pane::start_in(home, true, &[("CSR_COMPANION_PIXELS", "1")]);
    let (drain, stop) = pane.master.take().unwrap();
    stop.store(true, Ordering::Relaxed);
    let mut tty = drain.join().unwrap();
    let keep = pane.panes().parent().unwrap().to_owned();
    let wait = |tty: &mut fs::File, ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() {
            let _ = std::io::copy(tty, &mut std::io::sink());
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "pane did not answer"
            );
            thread::sleep(Duration::from_millis(5));
        }
    };
    let frames = || {
        fs::read_to_string(pane.panes().join(format!("{SID}.frames.jsonl")))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let clicks = || {
        fs::read_to_string(keep.join("pane-clicks.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .collect::<Vec<_>>()
    };
    wait(&mut tty, &|| frames() > 0);
    // One write queues the whole burst before the pane can draw the sheet.
    tty.write_all(b"N\x1b[<0;4;3M\x1b").unwrap();
    wait(&mut tty, &|| !clicks().is_empty());
    let row = clicks().remove(0);
    assert_eq!(row["dropped"], true);
    assert_eq!(row["after"], true);
    // The replayed Escape closes the sheet. Its frame is a barrier for the next click.
    wait(&mut tty, &|| {
        let log = fs::read_to_string(pane.panes().join(format!("{SID}.frames.jsonl")))
            .unwrap_or_default();
        log.lines()
            .filter(|line| line.contains("\"pressed\""))
            .count()
            >= 3
    });
    tty.write_all(b"\x1b[<0;4;3M").unwrap();
    wait(&mut tty, &|| clicks().len() == 2);
    let row = clicks().remove(1);
    assert_eq!(row["popup"], false);
    assert_eq!(row["dropped"], false);
}

#[test]
fn a_pane_whose_terminal_hung_up_ends_and_cleans_up() {
    let mut pane = Pane::start(false);
    pane.close_terminal();
    assert!(
        pane.ends_within(Duration::from_secs(3)).is_some(),
        "the pane outlived its terminal"
    );
    pane.left_nothing_behind();
}

#[test]
fn a_pane_whose_controlling_terminal_hung_up_ends_and_cleans_up() {
    let mut pane = Pane::start(true);
    pane.close_terminal();
    assert!(
        pane.ends_within(Duration::from_secs(3)).is_some(),
        "the pane outlived its controlling terminal"
    );
    pane.left_nothing_behind();
}

#[test]
fn sigterm_ends_an_idle_pane_and_cleans_up() {
    let mut pane = Pane::start(false);
    pane.terminate();
    assert!(
        pane.ends_within(Duration::from_secs(2)).is_some(),
        "SIGTERM did not end an idle pane"
    );
    pane.left_nothing_behind();
    thread::sleep(Duration::from_millis(100));
    assert!(
        pane.restored_the_terminal(),
        "a live terminal was left as the pane had it"
    );
}

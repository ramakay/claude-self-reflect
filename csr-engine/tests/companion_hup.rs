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

use std::{
    fs,
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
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

struct Pane {
    child: Child,
    // `Some` until the terminal is closed.
    master: Option<(JoinHandle<fs::File>, Arc<AtomicBool>)>,
    // Everything the pane wrote to its terminal.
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
        let drain = thread::spawn(move || {
            let mut master = master;
            let mut sink = [0u8; 8192];
            while !ended.load(Ordering::Relaxed) {
                match master.read(&mut sink) {
                    Ok(1..) => {}
                    _ => thread::sleep(Duration::from_millis(5)),
                }
            }
            master
        });
        let pane = Self {
            child,
            master: Some((drain, stop)),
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

/// Linux ps reports a task name capped at 15 bytes, shorter than our copied binary's name.
#[cfg(target_os = "linux")]
fn running(pid: u32) -> String {
    fs::read_link(format!("/proc/{pid}/exe"))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

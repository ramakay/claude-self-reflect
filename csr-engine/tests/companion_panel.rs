//! Which panel `companion pane --watch` draws on a real pty: the picture panel by default, the
//! classic one where that cannot be, and the classic one after a start that went wrong in any way.
//!
//! The two are told apart by the ground they set behind their pictures (`OSC 11`). A machine
//! without a GPU (a Linux runner) shows the fallback itself, so the tests of the default ask the
//! log why, and accept only "no GPU".
#![cfg(all(unix, feature = "rune-native"))]
#[path = "support/spawn_retry.rs"]
mod spawn_retry;
use std::{
    fs,
    io::{Read, Write},
    os::{fd::FromRawFd, unix::process::CommandExt},
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// The grounds of the picture panel, light and dark, and of the classic one.
const PICTURE: [&str; 2] = ["]11;rgb:de/e5/e0", "]11;rgb:25/2d/2a"];
const CLASSIC: &str = "]11;rgb:fb/fb/f9";
const KITTY_PICTURE: &str = "\x1b_G";

struct Panel {
    child: spawn_retry::ChildGuard,
    shown: Arc<Mutex<Vec<u8>>>,
    keys: fs::File,
    home: tempfile::TempDir,
    sid: String,
}
impl Panel {
    fn start(terminal: &str, sid: &str, envs: &[(&str, &str)]) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), terminal, sid, envs)
    }
    fn start_in(home: tempfile::TempDir, terminal: &str, sid: &str, envs: &[(&str, &str)]) -> Self {
        let data = home.path().join(".claude-self-reflect");
        fs::create_dir(&data).unwrap();
        rusqlite::Connection::open(data.join("csr-engine.db"))
            .unwrap()
            .execute_batch(include_str!("fixtures/companion/home.sql"))
            .unwrap();
        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize {
            ws_row: 30,
            ws_col: 38,
            ws_xpixel: 38 * 13,
            ws_ypixel: 30 * 29,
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
        let mut master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy().into_owned();
            if ["HERDR", "CSR_"].iter().any(|p| key.starts_with(p)) {
                command.env_remove(key);
            }
        }
        command
            .env("HOME", home.path())
            .env("TERM_PROGRAM", terminal)
            .env_remove("__CFBundleIdentifier")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            // In a home without a login, asking agy for its usage opens a sign-in in the browser.
            .env("CSR_NO_AGY", "1")
            .envs(envs.iter().copied())
            .args(["companion", "pane", "--repo"])
            .arg(env!("CARGO_MANIFEST_DIR"))
            .args(["--watch", "--sid", sid])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap());
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        let child = spawn_retry::ChildGuard(spawn_retry::spawn_retrying(&mut command));
        drop((slave, command));
        let keys = master.try_clone().unwrap();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let kept = shown.clone();
        // Ends with the pane: the read fails once the last slave is closed.
        thread::spawn(move || {
            let mut sink = [0u8; 65536];
            while let Ok(n @ 1..) = master.read(&mut sink) {
                kept.lock().unwrap().extend_from_slice(&sink[..n]);
            }
        });
        Self {
            child,
            shown,
            keys,
            home,
            sid: sid.into(),
        }
    }
    fn keep(&self) -> PathBuf {
        self.home.path().join(".claude-self-reflect/csr-companion")
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.shown.lock().unwrap()).into_owned()
    }
    /// What the terminal shows as text: without the pictures' data, in which any word can occur.
    fn words(&self) -> String {
        let text = self.text();
        let mut parts = text.split(KITTY_PICTURE);
        let mut words = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            words.push_str(part.split_once("\x1b\\").map_or("", |(_, rest)| rest));
        }
        words
    }
    fn log(&self) -> String {
        fs::read_to_string(self.keep().join("pane-errors.log")).unwrap_or_default()
    }
    fn wait(&mut self, what: &str, ready: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !ready(self) {
            assert!(
                self.child.0.try_wait().unwrap().is_none(),
                "the pane ended before {what}: {} {:?}",
                self.log(),
                self.text().chars().take(600).collect::<String>()
            );
            assert!(
                start.elapsed() < Duration::from_secs(40),
                "no {what} in 40 s: {}",
                self.log()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn is_classic(&self) -> bool {
        // Frames of the loop itself, counted by its own journal, and none of them a picture
        // panel's.
        let frames = fs::read_to_string(
            self.keep()
                .join("panes")
                .join(format!("{}.frames.jsonl", self.sid)),
        );
        self.text().contains(CLASSIC)
            && !PICTURE.iter().any(|ground| self.text().contains(ground))
            && frames.is_ok_and(|f| f.lines().count() > 0)
    }

    fn ends_on(&mut self, key: &[u8]) {
        self.keys.write_all(key).unwrap();
        let start = Instant::now();
        while self.child.0.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "it did not end");
            thread::sleep(Duration::from_millis(20));
        }
        for left in fs::read_dir(self.keep().join("panes")).unwrap().flatten() {
            let name = left.file_name().to_string_lossy().into_owned();
            // The journal of rests stays with its own lock, once a key was pressed.
            let journal = name.ends_with(".sleep.lock");
            assert!(
                journal || !name.ends_with(".wake") && !name.ends_with(".lock"),
                "{name} was left behind"
            );
        }
    }
}

/// An error, a panic, a crash and a start that never ends: each time the same process goes on with
/// the classic panel, the reason is one line in the log and nothing of it is on the screen.
#[test]
fn a_start_that_goes_wrong_ends_in_the_classic_panel_once() {
    for (how, says) in [
        ("no-gpu", "no GPU"),
        ("panic", "a test asked this start to panic"),
        ("crash", "it crashed"),
        ("hang", "no first page after 1.5 s"),
    ] {
        let mut panel = Panel::start(
            "kitty",
            "sess-now",
            &[
                ("CSR_PANE_TEST_START", how),
                ("CSR_PANE_TEST_START_MS", "1500"),
            ],
        );
        let pid = panel.child.0.id();
        panel.wait("classic panel", Panel::is_classic);
        assert!(panel.text().contains(KITTY_PICTURE), "{how}: no pictures");
        // The pid file is this process's: it is the one that was started.
        let file = fs::read_to_string(panel.keep().join("panes/sess-now.json")).unwrap();
        assert!(
            file.contains(&pid.to_string()),
            "{how}: {file} is not {pid}"
        );
        // Long enough for a second try, if there were one.
        thread::sleep(Duration::from_secs(4));
        let log = panel.log();
        assert_eq!(log.lines().count(), 1, "{how}: {log}");
        assert!(log.contains(says), "{how}: {log}");
        let text = panel.words();
        for word in ["panicked", "GPU", "error", "CSR_", "classic"] {
            assert!(!text.contains(word), "{how}: {word:?} is on the screen");
        }
        panel.ends_on(b"q");
    }
}

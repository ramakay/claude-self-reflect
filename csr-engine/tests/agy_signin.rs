//! A live panel never makes agy open a Google sign-in, and says "signed out" in words.
//!
//! The panel is the real binary on a pty. agy is a stand-in that behaves as agy 1.6.4 was seen to
//! (2026-12-25): `-p` with no usable login opens a browser first; `usage` and `login --status`
//! only refuse. "Opens a browser" here is one line in a file: the stand-in looks up which `open`
//! would run and never runs it.
#![cfg(unix)]
#[path = "support/exec_script.rs"]
mod exec_script;
#[path = "support/spawn_retry.rs"]
mod spawn_retry;
use serde_json::{json, Value};
use spawn_retry::ChildGuard;
use std::{
    fs,
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    path::PathBuf,
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const AGY: &str = r#"#!/bin/sh
echo "$*" >> DIR/starts
login=$(cat DIR/login)
refuse() { echo "Error: $1" >&2; exit 1; }
answer() { echo "{\"status\":\"SUCCESS\",\"command\":{\"data\":$1}}"; exit 0; }
usage='{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.8}]}]}'
case "$*" in
  --version) echo 1.6.4; exit 0;;
  "login --status")
    [ $login = in ] && exit 0
    [ $login = expired ] && refuse "not signed in (saved credentials are expired or revoked); run 'agy login' to sign in"
    refuse "not signed in; run 'agy login' to sign in";;
  *"usage --json")
    [ $login = in ] || refuse "Please sign in to view account usage. Launch the CLI without arguments to sign in."
    answer "$usage";;
esac
if [ $login != in ]; then
  case "$(command -v open)" in */no-browser/open) ;; *) echo opened >> DIR/browser;; esac
  exit 1
fi
case "$*" in *"-p /usage"*) answer "$usage";; esac
answer '{"remaining_credits":120}'
"#;

/// The pty and the child it feeds are made one at a time, so no other child inherits them.
static SPAWN: Mutex<()> = Mutex::new(());

struct Home {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
}

struct Panel {
    _child: ChildGuard,
    master: fs::File,
}

impl Panel {
    /// Reads the panel's output away for `span`, so it never blocks on a full pty.
    fn run(&mut self, span: Duration) {
        let mut sink = [0u8; 8192];
        let start = Instant::now();
        while start.elapsed() < span {
            if !matches!(self.master.read(&mut sink), Ok(1..)) {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl Home {
    fn new(login: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(dir.join("repo")).unwrap();
        exec_script::write_executable(&dir.join("agy"), AGY.replace("DIR", dir.to_str().unwrap()));
        fs::write(dir.join("login"), login).unwrap();
        // CSR is set up: without its database a panel says only that, and reads nothing.
        let data = dir.join(".claude-self-reflect");
        fs::create_dir_all(&data).unwrap();
        drop(csr_engine::storage::Storage::open(&data.join("csr-engine.db")).unwrap());
        Self { _tmp: tmp, dir }
    }

    /// A person has run agy here, as a signed-out agy 1.6.4 leaves its folder.
    fn with_agy_used(self) -> Self {
        let agy = self.dir.join(".gemini/antigravity-cli");
        fs::create_dir_all(agy.join("log")).unwrap();
        fs::write(agy.join("installation_id"), "made-up").unwrap();
        self
    }

    fn engine(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if ["HERDR", "CSR_", "CLAUDE", "CODEX"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                command.env_remove(&key);
            }
        }
        command
            .args(["companion"])
            .args(args)
            .current_dir(self.dir.join("repo"))
            .env("HOME", &self.dir)
            .env("PATH", "/usr/bin:/bin")
            .env("BROWSER", "/usr/bin/false")
            .env("CSR_AGY_BIN", self.dir.join("agy"));
        command
    }

    fn panel(&self) -> Panel {
        let _one = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize {
            ws_row: 30,
            ws_col: 80,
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
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let mut command = self.engine(&["pane", "--watch", "--repo", "."]);
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        Panel {
            _child: ChildGuard(spawn_retry::spawn_retrying(&mut command)),
            master,
        }
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.dir.join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn kept(&self, name: &str) -> Value {
        let file = self
            .dir
            .join(".claude-self-reflect/csr-companion")
            .join(name);
        fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// The Usage page as text.
    fn usage_page(&self) -> String {
        let out = self
            .engine(&["pane", "--frame", "--page", "usage", "--repo", "."])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

/// Longer than a panel takes to ask, end and find the reading due again several times.
const WATCHED: Duration = Duration::from_secs(8);

fn stays_quiet_and_says_so(login: &str) {
    let home = Home::new(login).with_agy_used();
    home.panel().run(WATCHED);
    let starts = home.lines("starts");
    assert!(!starts.is_empty(), "the panel asked");
    assert_eq!(
        home.lines("browser"),
        [""; 0],
        "a browser opened: {starts:?}"
    );
    assert!(starts.len() <= 3, "asked again and again: {starts:?}");
    let page = home.usage_page();
    assert!(
        page.contains("Gemini: signed out · run agy to sign in"),
        "{page}"
    );
}

#[test]
fn a_signed_out_agy_opens_no_browser_and_the_panel_says_signed_out() {
    stays_quiet_and_says_so("out");
}

#[test]
fn an_expired_login_opens_no_browser_and_the_panel_says_signed_out() {
    stays_quiet_and_says_so("expired");
}

#[test]
fn a_signed_in_agy_still_gives_the_panel_its_reading() {
    let home = Home::new("in").with_agy_used();
    home.panel().run(WATCHED);
    let reading = home.kept("agy-usage.json");
    assert_eq!(reading["groups"][0]["buckets"][0]["left"], 0.8);
    assert_eq!(reading["credits"], 120.);
    assert_eq!(home.lines("browser"), [""; 0]);
    let page = home.usage_page();
    assert!(!page.contains("signed out"), "{page}");
}

#[test]
fn a_sign_in_after_a_signed_out_spell_brings_the_reading_back() {
    let home = Home::new("out").with_agy_used();
    let mut panel = home.panel();
    panel.run(WATCHED);
    let state = home.kept("agy-login.json");
    assert_eq!(state["state"], "signed-out");

    fs::write(home.dir.join("login"), "in").unwrap();
    fs::write(
        home.dir
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "not a token",
    )
    .unwrap();
    // The same panel, a minute on.
    let mut earlier = state.clone();
    earlier["at"] = json!(state["at"].as_f64().unwrap() - 61.);
    fs::write(
        home.dir
            .join(".claude-self-reflect/csr-companion/agy-login.json"),
        earlier.to_string(),
    )
    .unwrap();
    // A panel with nothing new to show looks again on its own slow beat.
    let start = Instant::now();
    while home.kept("agy-usage.json").is_null() && start.elapsed() < Duration::from_secs(90) {
        panel.run(Duration::from_millis(500));
    }
    assert_eq!(
        home.kept("agy-usage.json")["groups"][0]["buckets"][0]["left"],
        0.8
    );
    assert_eq!(home.kept("agy-login.json"), Value::Null);
    assert_eq!(home.lines("browser"), [""; 0]);
}

#[test]
fn two_panels_at_once_ask_a_signed_out_agy_once() {
    let home = Home::new("out").with_agy_used();
    let (mut one, mut two) = (home.panel(), home.panel());
    thread::scope(|s| {
        s.spawn(|| one.run(WATCHED));
        s.spawn(|| two.run(WATCHED));
    });
    assert_eq!(home.lines("browser"), [""; 0]);
    let starts = home.lines("starts");
    let asked = starts.iter().filter(|a| a.contains("usage")).count();
    assert_eq!(asked, 1, "{starts:?}");
}

/// `companion bridge on` writes agy's settings file, so it makes agy's folder. A panel took the
/// folder for a login. Two homes: one where this version did it, one where an older one had.
#[test]
fn the_folder_bridge_on_makes_does_not_start_agy() {
    let fresh = Home::new("out");
    let old = Home::new("out");
    let folder = old.dir.join(".gemini/antigravity-cli");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::write(folder.join("settings.json.csr-backup-1796659124"), "{}").unwrap();
    // agy is found on PATH, so the bridge sets it up.
    let on = fresh
        .engine(&["bridge", "on"])
        .env("PATH", format!("{}:/usr/bin:/bin", fresh.dir.display()))
        .output()
        .unwrap();
    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );
    assert!(fresh.dir.join(".gemini/antigravity-cli").is_dir());

    let (mut one, mut two) = (fresh.panel(), old.panel());
    thread::scope(|s| {
        s.spawn(|| one.run(WATCHED));
        s.spawn(|| two.run(WATCHED));
    });
    for home in [&fresh, &old] {
        assert_eq!(home.lines("browser"), [""; 0]);
        assert_eq!(home.lines("starts"), [""; 0], "agy was started");
    }
}

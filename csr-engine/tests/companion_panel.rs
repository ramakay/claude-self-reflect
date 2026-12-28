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
    fn is_picture(&self) -> bool {
        let text = self.text();
        PICTURE
            .iter()
            .filter_map(|ground| text.find(ground))
            .any(|at| text[at..].contains(KITTY_PICTURE))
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
    /// The picture panel is up, or this machine has no GPU and says so.
    fn is_default(&mut self) {
        self.wait("panel", |p| {
            p.is_picture() || p.is_classic() && !p.log().is_empty()
        });
        if !self.is_picture() {
            assert!(self.log().contains("no GPU"), "{}", self.log());
            if cfg!(target_os = "macos") {
                panic!("every Mac has a GPU: {}", self.log());
            }
            eprintln!("no GPU here: the default fell back");
        }
    }
    /// After a fault the picture panel draws again, in the same process, and then ends as asked.
    fn comes_back(&mut self) {
        let pid = self.child.0.id();
        self.wait("picture after the fault", |p| {
            let text = p.text();
            let last = |ground: &&str| text.rfind(*ground);
            // Every recovery of the terminal sets the classic ground first.
            let picture = PICTURE.iter().filter_map(last).max();
            picture > last(&CLASSIC) && picture.is_some_and(|at| text[at..].contains(KITTY_PICTURE))
        });
        let file = self.keep().join(format!("panes/{}.json", self.sid));
        let file = fs::read_to_string(file).unwrap();
        assert!(file.contains(&pid.to_string()), "{file} is not {pid}");
        self.ends_on(b"q");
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

#[test]
fn every_agent_gets_the_picture_panel_with_nothing_set() {
    for sid in [
        "sess-now",
        "codex:01a29eb7-e2fa-7e81-8736-9532fddae123",
        "agy:01a29eb7-e2fa-7e81-8736-9532fddae124",
    ] {
        let mut panel = Panel::start("herdr", sid, &[]);
        panel.is_default();
        let pid = fs::read_dir(panel.keep().join("panes"))
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().ends_with(".wake"));
        assert!(pid, "{sid}: no wake pipe");
        panel.ends_on(b"q");
    }
}

#[test]
fn a_terminal_without_pictures_and_the_off_switch_get_the_classic_panel() {
    for (terminal, envs) in [
        ("Apple_Terminal", &[][..]),
        ("vscode", &[]),
        ("kitty", &[("CSR_COMPANION_PIXELS", "0")]),
        ("kitty", &[("CSR_COMPANION_RENDERER", "classic")]),
    ] {
        let mut panel = Panel::start(terminal, "sess-now", envs);
        panel.wait("classic panel", Panel::is_classic);
        // Asked for, or plainly not possible: nothing went wrong, so nothing is in the log.
        assert_eq!(panel.log(), "", "{terminal} {envs:?}");
        panel.ends_on(b"q");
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

/// A long session is read for longer than a start may take: that is no fault of the picture panel.
#[test]
fn a_session_that_is_slow_to_read_still_gets_the_picture_panel() {
    let mut panel = Panel::start(
        "kitty",
        "sess-now",
        &[
            ("CSR_PANE_TEST_READ_MS", "5000"),
            ("CSR_PANE_TEST_START_MS", "3000"),
        ],
    );
    panel.is_default();
    if panel.is_picture() {
        assert_eq!(panel.log(), "");
    }
    panel.ends_on(b"q");
}

/// A fault that passes: the same process comes back to the picture panel, without a new engine.
#[test]
fn a_fault_that_passes_does_not_leave_the_classic_panel_for_good() {
    let faults = tempfile::tempdir().unwrap();
    let fault = faults.path().join("fault");
    let path = fault.to_str().unwrap();

    // Three draws in a row fail in a panel that was up.
    let mut panel = Panel::start(
        "kitty",
        "sess-now",
        &[
            ("CSR_RUNE_PANE_FAIL", path),
            ("CSR_PANE_TEST_AGAIN_MS", "3000"),
        ],
    );
    panel.is_default();
    if !panel.is_picture() {
        return;
    }
    fs::write(&fault, "").unwrap();
    let start = Instant::now();
    panel.keys.write_all(b"?").unwrap();
    panel.wait("classic panel", |p| p.log().contains("took over"));
    let took = start.elapsed();
    fs::remove_file(&fault).unwrap();
    panel.comes_back();
    // The tries wait 1 and 2 seconds, so that a short fault never gets this far.
    let log = panel.log();
    assert!(took > Duration::from_millis(2500), "{took:?} for {log}");

    // The start fails, and later it would not.
    fs::write(&fault, "").unwrap();
    let mut panel = Panel::start(
        "kitty",
        "sess-now",
        &[
            ("CSR_PANE_TEST_START", "no-gpu"),
            ("CSR_PANE_TEST_START_WHILE", path),
            ("CSR_PANE_TEST_AGAIN_MS", "3000"),
        ],
    );
    panel.wait("classic panel", Panel::is_classic);
    fs::remove_file(&fault).unwrap();
    panel.comes_back();
}

/// A press on the title's copy icon goes through the pane's own loop to the clipboard program (one
/// of the test's own, first on the PATH) and to the terminal.
#[test]
fn the_title_s_copy_icon_reaches_the_clipboard_both_ways() {
    use base64::Engine;
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    let sessions = home.path().join(".claude/sessions");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("9.json"),
        r#"{"sessionId":"sess-now","name":"Harbour map","nameSource":"auto","nameSince":7}"#,
    )
    .unwrap();
    let (program, clip) = (bin.join("pbcopy"), home.path().join("clip"));
    // The file is there only once it is whole.
    let to = clip.display();
    let script = format!("#!/bin/sh\n/bin/cat > '{to}.part'\n/bin/mv '{to}.part' '{to}'\n");
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display());
    let envs = [("PATH", path.as_str()), ("CLAUDE_CONFIG_DIR", "")];
    let mut panel = Panel::start_in(home, "kitty", "sess-now", &envs);
    panel.is_default();
    if !panel.is_picture() {
        return;
    }
    let whole = "Harbour map\nsess-now";
    let coded = base64::engine::general_purpose::STANDARD.encode(whole);
    let asked = format!("\x1b]52;c;{coded}\x07");
    // The bar's first row of cells, between the way back and the look's button.
    for col in 6..31 {
        panel
            .keys
            .write_all(format!("\x1b[<0;{col};1M\x1b[<0;{col};1m").as_bytes())
            .unwrap();
        thread::sleep(Duration::from_millis(250));
        if panel.text().contains(&asked) {
            break;
        }
    }
    assert!(panel.text().contains(&asked), "the terminal was not asked");
    if cfg!(target_os = "macos") {
        panel.wait("copy", |_| clip.exists());
        assert_eq!(fs::read_to_string(&clip).unwrap(), whole);
    }
    panel.ends_on(b"q");
}

/// The panel's own test log and the loop's: what it drew, and how far the page stands scrolled.
struct Logs {
    draws: PathBuf,
    frames: PathBuf,
}
impl Logs {
    fn lines(path: &PathBuf) -> Vec<String> {
        let text = fs::read_to_string(path).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }
    /// The words of the last line that says where the page stands: points of the cards, then the
    /// top line of the old page.
    fn at(&self) -> (f32, usize) {
        let lines = Self::lines(&self.draws);
        let last = lines.iter().rev().find_map(|line| line.split_once(" at "));
        let (points, top) = last
            .and_then(|(_, at)| at.split_once(' '))
            .expect("the panel says where the page stands");
        (points.parse().unwrap(), top.parse().unwrap())
    }
    /// Pages the loop drew because something was pressed.
    fn pressed(&self) -> usize {
        let lines = Self::lines(&self.frames);
        lines.iter().filter(|line| *line == "pressed").count()
    }
    /// Until no press has drawn a page and the page has stood where it is for a second. Not
    /// until nothing is drawn: a moving look never stops drawing.
    fn rest(&self) {
        let start = Instant::now();
        let mut seen = None;
        loop {
            assert!(start.elapsed() < Duration::from_secs(40), "no rest in 40 s");
            let drawn = Self::lines(&self.draws).iter().any(|l| l.contains(" at "));
            let now = drawn.then(|| (self.pressed(), self.at()));
            match seen {
                Some((was, since)) if Some(was) == now => {
                    if Instant::elapsed(&since) >= Duration::from_secs(1) {
                        return;
                    }
                }
                _ => seen = now.map(|now| (now, Instant::now())),
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
/// Wheel reports as a terminal writes them, over the middle of the pane.
fn wheel(down: usize, up: usize) -> String {
    "\x1b[<65;19;15M".repeat(down) + &"\x1b[<64;19;15M".repeat(up)
}
/// A panel of this look, at rest, with its logs. None: no GPU here.
fn logged(look: &str) -> Option<(Panel, Logs, tempfile::TempDir)> {
    let folder = tempfile::tempdir().unwrap();
    let logs = Logs {
        draws: folder.path().join("draws"),
        frames: folder.path().join("frames"),
    };
    let mut envs = vec![
        ("CSR_RUNE_PANE_DRAWS", logs.draws.to_str().unwrap()),
        ("CSR_PANE_FRAME_LOG", logs.frames.to_str().unwrap()),
    ];
    if !look.is_empty() {
        envs.push(("CSR_RUNE_THEME", look));
    }
    let mut panel = Panel::start("kitty", "sess-now", &envs);
    panel.is_default();
    if !panel.is_picture() {
        return None;
    }
    logs.rest();
    Some((panel, logs, folder))
}
/// One write of the reports, as they stand in the terminal when the pane was busy drawing.
fn roll(panel: &mut Panel, logs: &Logs, input: &str) -> usize {
    let before = logs.pressed();
    panel.keys.write_all(input.as_bytes()).unwrap();
    let start = Instant::now();
    while logs.pressed() == before {
        assert!(start.elapsed() < Duration::from_secs(10), "no page");
        thread::sleep(Duration::from_millis(10));
    }
    logs.rest();
    logs.pressed() - before
}

/// One page for all the reports that wait: a page for each went on scrolling for seconds after the
/// wheel had stopped. Each report still moves the page its own step, one after the other.
#[test]
fn wheel_reports_that_wait_go_into_one_page_and_each_still_counts() {
    let Some((mut panel, logs, _folder)) = logged("") else {
        return;
    };
    roll(&mut panel, &logs, &wheel(1, 0));
    assert_eq!(logs.at().0, 40., "one notch moves as far as it did");
    let pages = roll(&mut panel, &logs, &wheel(3, 1));
    assert!(pages <= 2, "{pages} pages for 4 reports that waited");
    assert_eq!(logs.at().0, 120., "three down and one up");
    // Past the foot and back: the way back starts at the foot, not where the reports add up to.
    roll(&mut panel, &logs, &wheel(60, 0));
    let foot = logs.at().0;
    assert!(foot > 120., "the page ends at {foot}");
    roll(&mut panel, &logs, &wheel(0, 60));
    assert_eq!(logs.at().0, 0.);
    let pages = roll(&mut panel, &logs, &wheel(60, 1));
    assert!(pages <= 2, "{pages} pages for 61 reports that waited");
    assert_eq!(logs.at().0, foot - 40., "turning back works at once");
    // A press behind the reports comes after them and is not lost: the menu, at its top.
    roll(
        &mut panel,
        &logs,
        &(wheel(0, 1) + "\x1b[<0;36;1M\x1b[<0;36;1m"),
    );
    assert_eq!(logs.at().0, 0., "the menu did not open");
    let log = fs::read_to_string(panel.keep().join("pane-clicks.log")).unwrap();
    assert!(!log.contains("\"dropped\":true"), "{log}");
    panel.ends_on(b"q");
}

/// A look without the cards shows the old page, which hears the wheel through a handler of its own.
/// Reports that wait count one by one there too.
#[test]
fn wheel_reports_that_wait_each_move_the_old_page() {
    let Some((mut panel, logs, _folder)) = logged("tide") else {
        return;
    };
    roll(&mut panel, &logs, &wheel(1, 0));
    assert_eq!(logs.at().1, 2, "one notch is two lines, as before");
    let pages = roll(&mut panel, &logs, &wheel(5, 1));
    assert!(pages <= 2, "{pages} pages for 6 reports that waited");
    assert_eq!(logs.at().1, 10, "five down and one up");
    panel.ends_on(b"q");
}

/// A draw fails once and the next one does not: the classic panel never comes.
#[test]
fn a_fault_of_a_second_stays_on_the_picture_panel() {
    let faults = tempfile::tempdir().unwrap();
    let fault = faults.path().join("fault");
    let mut panel = Panel::start(
        "kitty",
        "sess-now",
        &[("CSR_RUNE_PANE_FAIL", fault.to_str().unwrap())],
    );
    panel.is_default();
    if !panel.is_picture() {
        return;
    }
    fs::write(&fault, "").unwrap();
    panel.keys.write_all(b"?").unwrap();
    panel.wait("failed draw", |p| p.log().contains("failure 1"));
    // Its error card says so for the second until the next try.
    panel.wait("error card", |p| p.words().contains("CSR pane error"));
    // Tries that do not wait would use up all three by now.
    thread::sleep(Duration::from_millis(900));
    fs::remove_file(&fault).unwrap();
    panel.comes_back();
    assert!(!panel.log().contains("took over"), "{}", panel.log());
}

/// Apple's GPU library locks a place in a cache of 256 for each process that draws, and a panel is
/// a new image each time it rests or wakes. It has one place while it is awake and none at rest,
/// however often it did that; before, each wake took one more.
#[cfg(target_os = "macos")]
#[test]
fn a_panel_that_rests_and_wakes_keeps_one_place_in_the_gpu_cache() {
    // A cache of its own: the shared one may be full, and must not get fuller by this.
    let run = |program: &str, args: &[&str]| {
        let out = Command::new(program).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let own = format!("csr-gpu-places-{}", std::process::id());
    let cache = run("/usr/bin/getconf", &["DARWIN_USER_CACHE_DIR"]);
    let cache = PathBuf::from(cache.trim()).join(&own);
    fs::create_dir(&cache).unwrap();
    let mut panel = Panel::start(
        "kitty",
        "sess-now",
        &[
            ("CSR_PANE_IDLE_MINS", "0.03"),
            ("DIRHELPER_USER_DIR_SUFFIX", &own),
        ],
    );
    panel.is_default();
    let pid = panel.child.0.id().to_string();
    let rests = || run("/bin/ps", &["-o", "command=", "-p", &pid]).contains("--dormant");
    let files = || {
        let open = run("/usr/sbin/lsof", &["-nP", "-p", &pid]);
        open.matches("com.apple.metal/").count()
    };
    let mut awake = vec![];
    for _ in 0..3 {
        // Its picture is up, so what a draw opens is open.
        let from = Instant::now();
        while files() == 0 && !rests() && from.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(50));
        }
        let seen = files();
        // The terminal looks away: outside herdr only that lets a panel rest.
        panel.keys.write_all(b"\x1b[O").unwrap();
        panel.wait("rest", |_| rests());
        awake.push(seen);
        thread::sleep(Duration::from_millis(500));
        assert_eq!(files(), 0, "held at rest ({awake:?} awake)");
        panel.keys.write_all(b"?").unwrap();
        panel.wait("wake", |_| !rests());
    }
    assert!(
        awake.iter().all(|n| (1..=8).contains(n)),
        "files held awake, wake after wake: {awake:?}"
    );
    let _ = fs::remove_dir_all(cache);
}

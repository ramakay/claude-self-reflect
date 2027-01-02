//! The countdown on Home, pressed as a person presses it. A real room and store in a scratch home;
//! herdr is a script that answers for one idle Claude window and writes down what it is told to type.
use super::*;
use crate::native_cases::pane_home::{args, state_home};
use csr_engine::{
    bridge::{
        item::{Origin, Provider},
        scope,
        store::{self, BridgeStore, Mode},
    },
    companion::{paths::Paths, render::kitty},
};
use rune::{Env, Runtime};
use serde_json::json;
use std::{path::PathBuf, time::Duration};

const SID: &str = "85ec442c-1afd-4f1b-a2ab-039d5c1552ad";

fn alone(name: &str, case: impl FnOnce()) {
    in_looks(name, &["sage", "moss", "night"], case)
}
fn in_looks(name: &str, looks: &[&str], case: impl FnOnce()) {
    if env::var_os("CSR_DUCK_CASE").is_some() {
        return case();
    }
    for look in looks {
        let test = format!("theme::bento::edition::rsi::home_tests::{name}");
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("CSR_DUCK_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_RENDERER", "rune-v3-test")
            .env("CSR_NO_AGY", "1")
            .env_remove("CSR_NO_DREAMING")
            .env_remove("CSR_DUCK_AUTO_REVIEW")
            .env_remove("CSR_GOAL_DELIVERY")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .env_remove("HERDR_PANE_ID")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let failed = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{look}: {said} {failed}"
        );
    }
}

struct Home {
    dir: tempfile::TempDir,
    log: PathBuf,
    rt: Runtime<State>,
}
impl Home {
    /// Three dreams of this session, made `age` seconds ago, and an idle agent beside it.
    fn new(age: f64) -> Self {
        let (dir, paths) = state_home("02-running");
        env::set_var("HOME", dir.path());
        // The fixture keeps goals and dreams from a live herdr; here herdr is a script.
        env::remove_var("CSR_GOAL_DELIVERY");
        let herdr = dir.path().join("herdr");
        std::fs::write(
            &herdr,
            include_str!("duck_herdr.sh").replace("@DIR@", &dir.path().to_string_lossy()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&herdr, std::fs::Permissions::from_mode(0o700)).unwrap();
        env::set_var("HERDR_BIN_PATH", &herdr);
        env::set_var("HERDR_SOCKET_PATH", dir.path().join("herdr.sock"));
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let repo = repo.canonicalize().unwrap();
        let mut git = std::process::Command::new("git");
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        assert!(git
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        scope::set_enabled(&paths.keep, true, "test", &[Provider::Claude]).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        let (room, worktree) = scope::resolve_room_in(&paths.keep, &repo, until).unwrap();
        let now = store::now_secs();
        let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
        let origin = Origin {
            provider: Provider::Claude,
            session: SID.into(),
            worktree,
        };
        store::explicit_join(&db, &room, &origin, None, now).unwrap();
        db.note_presence(SID, Mode::Interactive, true, now - 60.)
            .unwrap();
        let rows: String = (0..3)
            .map(|n| {
                let row = json!({"kind":"dream","session":SID,"repo":repo,"at":now - age - f64::from(n),
                    "id":format!("dream:{n}"),"line":format!("What if fixture {n} were quiet?"),
                    "title":"A quiet fixture","text":"It is loud."});
                format!("{row}\n")
            })
            .collect();
        let log = paths.keep.join("dreams.jsonl");
        std::fs::write(&log, rows).unwrap();
        let mut args = args("main", SID, 44, 38);
        args.repo = repo;
        args.agent = Some("w1:p1".into());
        Self::open(dir, paths, args, log)
    }
    fn open(
        dir: tempfile::TempDir,
        paths: Paths,
        mut args: csr_engine::companion::cli::PaneArgs,
        log: PathBuf,
    ) -> Self {
        let (cols, rows) = grid(W, H);
        (args.cols, args.rows) = (cols, rows);
        args.now = None;
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, None);
        let rt = Runtime::new(state, crate::view, (556., 1500.), Env::new(true, 1.));
        let mut home = Self { dir, log, rt };
        home.rt.frame(0.);
        home
    }
    /// The panel lives for this long, as `pane_mode` runs it.
    fn live(&mut self, seconds: f64) {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            self.rt.update(|s, _| {
                let in_view = s.duck_in_view();
                s.pane.native_duck_seen(in_view);
                s.draw("due");
            });
            self.rt.frame(0.05);
            std::thread::sleep(Duration::from_millis(100));
        }
        for _ in 0..40 {
            self.rt.frame(0.016);
        }
    }
    /// Lives until that is so, at most `most` seconds: on a busy computer a page takes longer.
    /// Under five seconds means that no second look was needed. `CSR_DUCK_PATIENCE=4` allows four
    /// times as long, for a busy computer: then only what happens is tested, and not how soon.
    fn until(&mut self, most: f64, so: impl Fn(&Self) -> bool) -> bool {
        let patience = env::var("CSR_DUCK_PATIENCE").ok();
        let patience: f64 = patience.and_then(|v| v.parse().ok()).unwrap_or(1.);
        // Fifteen seconds never meant how soon: a countdown that a busy computer breaks begins again.
        let most = if most >= 15. { most * 3. } else { most };
        let begun = Instant::now();
        while begun.elapsed().as_secs_f64() < most * patience {
            self.live(0.2);
            if so(self) {
                return true;
            }
        }
        let card = self.label("open-rsi");
        eprintln!("not within {:?}: {card}", begun.elapsed());
        false
    }
    fn counts(&mut self) -> bool {
        self.until(4.5, |home| home.says("Sending to the agent in "))
    }
    fn label(&self, key: &str) -> String {
        let all = self.rt.elements();
        all.iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .and_then(|e| e.label.as_deref().map(str::to_owned))
            .unwrap_or_default()
    }
    fn count(&self, key: &str) -> usize {
        let all = self.rt.elements();
        all.iter()
            .filter(|e| !e.exiting && e.key.as_deref() == Some(key))
            .count()
    }
    fn says(&self, words: &str) -> bool {
        let all = self.rt.elements();
        all.iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
    }
    fn press(&mut self, key: &str) {
        self.rt.update(|_, _| {});
        self.rt.frame(0.);
        let all = self.rt.elements();
        let [x, y, w, h] = all
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no {key}"))
            .rect;
        self.rt.pointer_down(x + w / 2., y + h / 2.);
        self.rt.frame(0.016);
        self.rt.pointer_up(x + w / 2., y + h / 2.);
        self.rt.frame(0.016);
    }
    fn typed(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("typed"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    /// Only the newest dream is there.
    fn one_dream(&self) {
        let log = std::fs::read_to_string(&self.log).unwrap();
        std::fs::write(&self.log, format!("{}\n", log.lines().next().unwrap())).unwrap();
    }

    fn answers(&self) -> Vec<String> {
        let log = std::fs::read_to_string(&self.log).unwrap();
        log.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["kind"] == "answer")
            .filter_map(|v| v["answer"].as_str().map(str::to_owned))
            .collect()
    }
    /// The person sends the agent a prompt of their own.
    fn types(&self) {
        let keep = self.log.parent().unwrap();
        let db = BridgeStore::open(&store::default_path(keep)).unwrap();
        let now = store::now_secs();
        db.note_presence(SID, Mode::Interactive, true, now).unwrap();
    }
    /// Read the one-time note and keep it on.
    fn keep_on(&mut self) {
        let note = "New: dreams go to your agent by themselves";
        assert!(self.until(4.5, |home| home.says(note)));
        assert!(self.count("duck-off") == 1, "the way out is in the note");
        assert_eq!(self.typed(), 0);
        self.press("duck-keep");
    }
}

const SLOW: &str = "Waits until the terminal keeps up";
impl Home {
    /// The countdown ends, and the dream waits with words that say why, and nothing counts again
    /// for `seconds`.
    fn waits_quietly(&mut self, seconds: f64) {
        assert!(self.until(20., |home| home.says(SLOW) || home.typed() > 0));
        assert_eq!(self.typed(), 0, "it went out");
        let from = Instant::now();
        while from.elapsed().as_secs_f64() < seconds {
            self.live(0.2);
            assert!(!self.says("Sending to the agent in "), "it counts again");
            assert!(self.says(SLOW));
        }
        assert_eq!(self.typed(), 0);
    }
    /// It goes out, once, and nothing counted before it.
    fn goes_without_a_count(&mut self) {
        let from = Instant::now();
        while self.typed() == 0 {
            assert!(from.elapsed() < Duration::from_secs(30), "never sent");
            assert!(!self.says("Sending to the agent in "), "it counts again");
            self.live(0.2);
        }
        self.live(2.);
        assert_eq!(self.typed(), 1);
    }
}

/// A key lies in the panel's terminal, and the loop that would read it draws.
#[test]
fn a_key_that_is_not_read_yet_holds_the_dream_back() {
    let name = "a_key_that_is_not_read_yet_holds_the_dream_back";
    in_looks(name, &["sage"], || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        assert!(home.counts());
        let (mut master, mut slave) = (0, 0);
        // SAFETY: a terminal of our own in place of this process's stdin, and one byte through it.
        unsafe {
            let none = std::ptr::null_mut();
            let made = libc::openpty(&mut master, &mut slave, none, none.cast(), none.cast());
            assert_eq!(made, 0);
            let mut mode: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut mode), 0);
            libc::cfmakeraw(&mut mode);
            assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &mode), 0);
            assert_eq!(libc::dup2(slave, libc::STDIN_FILENO), libc::STDIN_FILENO);
            assert_eq!(libc::write(master, b"2".as_ptr().cast(), 1), 1);
        }
        home.waits_quietly(8.);
        let mut key = 0_u8;
        // SAFETY: reads one byte into `key`.
        let read = unsafe { libc::read(libc::STDIN_FILENO, (&raw mut key).cast(), 1) };
        assert_eq!((read, key), (1, b'2'));
        home.goes_without_a_count();
    });
}

/// The Undo gives the dream back, to the person and to the duck, but nothing goes out on its heels.
fn a_rating_taken_back_leaves_the_dream_for_the_next_prompt(name: &str, look: &str) {
    in_looks(name, &[look], || {
        let mut home = Home::new(5.);
        let log = std::fs::read_to_string(&home.log).unwrap();
        std::fs::write(&home.log, format!("{}\n", log.lines().next().unwrap())).unwrap();
        home.keep_on();
        assert!(home.counts());
        home.press("not_relevant");
        home.live(1.);
        assert!(home.says("Marked not relevant"));
        home.press("dream-undo");
        assert_eq!(home.answers(), ["not_relevant", "undone"]);
        assert!(home.until(15., |home| home.says("Waits for your next prompt")));
        home.live(6.);
        assert_eq!(home.typed(), 0);
        // The person types: the dream counts again, whole, and goes once.
        home.types();
        assert!(home.until(20., |home| home.says("Sending to the agent in ")));
        assert!(home.until(15., |home| home.typed() == 1));
        home.live(6.);
        assert_eq!(home.typed(), 1);
    });
}

macro_rules! rating_undo_looks {
    ($(($name:ident, $look:literal)),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                a_rating_taken_back_leaves_the_dream_for_the_next_prompt(stringify!($name), $look);
            }
        )+
        #[test]
        fn rating_undo_looks_cover_the_original_appearances() {
            assert_eq!([$($look),+], ["sage", "moss", "night"]);
        }
    };
}
rating_undo_looks!(
    (rating_undo_sage, "sage"),
    (rating_undo_moss, "moss"),
    (rating_undo_night, "night"),
);

#[test]
fn manual_ask_queues_when_the_prompt_is_unsafe() {
    alone("manual_ask_queues_when_the_prompt_is_unsafe", || {
        for (file, reason) in [
            ("draft", "You have text in the prompt"),
            ("dialog", "Agent needs an answer"),
            ("busy", "Agent is working"),
            ("wrong", "Session changed"),
        ] {
            let mut home = Home::new(7200.);
            let path = home.dir.path().join(file);
            std::fs::write(&path, "my own words\n").unwrap();
            csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
            assert_eq!(home.typed(), 0);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "my own words\n");
            assert_eq!(home.count("duck-cancel"), 1);
            assert!(home.says("Queued"));
            assert!(home
                .label("open-rsi")
                .contains("Queued. Goes with your next message"));
            assert!(home.says(reason), "{file}: {reason}");
            assert!(home.answers().is_empty());
            home.press("duck-cancel");
            let db = BridgeStore::open(&store::default_path(home.log.parent().unwrap())).unwrap();
            assert!(!db.has_pending_addressed(SID, store::now_secs()).unwrap());
        }
        let mut home = Home::new(7200.);
        env::set_var("HERDR_BIN_PATH", "/usr/bin/false");
        csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
        assert_eq!(home.typed(), 0);
        assert!(home.says("Queued"));
        assert!(home.says("No agent window"));
    });
}

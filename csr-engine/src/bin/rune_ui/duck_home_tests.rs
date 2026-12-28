//! The countdown on Home, pressed as a person presses it. A real room and store in a scratch home;
//! herdr is a script that answers for one idle Claude window and writes down what it is told to type.
use super::*;
use crate::native_cases::pane_home::{args, state_home};
use crate::nav::Spot;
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
    /// Whether an element with this key stands on that card.
    fn within(&self, key: &str, card: &str) -> bool {
        let all = self.rt.elements();
        let of = |key: &str| -> Vec<[f32; 4]> {
            let live = all.iter().filter(|e| !e.exiting);
            let with = live.filter(|e| e.key.as_deref() == Some(key));
            with.map(|e| e.rect).collect()
        };
        let [_, top, _, tall] = of(card)[0];
        let mut rects = of(key).into_iter();
        rects.any(|r| r[1] >= top && r[1] + r[3] <= top + tall)
    }
    /// Only the newest dream is there.
    fn one_dream(&self) {
        let log = std::fs::read_to_string(&self.log).unwrap();
        std::fs::write(&self.log, format!("{}\n", log.lines().next().unwrap())).unwrap();
    }
    /// The agent answers the newest dream, as `duck_verdict` keeps it.
    fn verdict(&self) {
        let row = json!({"kind":"verdict","id":"dream:0","session":SID,"by":"claude",
            "verdict":"already_done","reason":"It is quiet.","at":store::now_secs()});
        let log = std::fs::read_to_string(&self.log).unwrap();
        std::fs::write(&self.log, format!("{log}{row}\n")).unwrap();
    }
    fn duck_says(&mut self, words: &str) {
        let so = self.until(15., |home| home.label("open-rsi").contains(words));
        assert!(so, "{words}: {}", self.label("open-rsi"));
    }
    /// What the Dreamer's card says of how many wait. The old looks have no such words.
    fn dreamer_counts(&self, words: &str) {
        let label = self.label("open-1");
        let soft = self.rt.state.look.soft();
        assert!(!soft || label.trim_end().ends_with(words), "{label}");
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

#[test]
fn the_note_s_turn_off_ends_it_before_anything_goes() {
    alone("the_note_s_turn_off_ends_it_before_anything_goes", || {
        let mut home = Home::new(5.);
        assert!(home.counts(), "the countdown runs under the note");
        home.press("duck-off");
        home.live(7.);
        assert_eq!(home.typed(), 0);
        assert!(home.label("open-rsi").contains("you press Ask"));
        assert!(!home.says("New: dreams go"), "and it is not said again");
    });
}

#[test]
fn no_countdown_runs_while_another_page_is_up() {
    alone("no_countdown_runs_while_another_page_is_up", || {
        let mut home = Home::new(5.);
        home.keep_on();
        home.rt.update(|s, _| s.help_open = true);
        home.live(8.);
        assert_eq!(home.typed(), 0);
        home.rt.update(|s, _| s.help_open = false);
        // At once, not when the next look would have been due.
        assert!(home.counts());
    });
}

#[test]
fn both_cards_count_the_same_dreams_when_none_can_be_sent() {
    alone(
        "both_cards_count_the_same_dreams_when_none_can_be_sent",
        || {
            let mut home = Home::new(2. * 3600.);
            let says = "3 dreams waiting. None is ready to send yet";
            home.until(15., |home| home.label("open-rsi").contains(says));
            let duck = home.label("open-rsi");
            assert!(duck.contains(says), "{duck}");
            if home.rt.state.look.soft() {
                let dreamer = home.label("open-1");
                assert!(dreamer.contains(" of 3 waiting"), "{dreamer}");
            }
            assert!(!duck.contains("RSI") && !duck.contains("sourced"));
            assert_eq!((home.count("duck-count"), home.typed()), (0, 0));
        },
    );
}

#[test]
fn a_dream_that_can_be_sent_counts_down_on_its_card_and_cancel_stops_it() {
    let name = "a_dream_that_can_be_sent_counts_down_on_its_card_and_cancel_stops_it";
    alone(name, || {
        let mut home = Home::new(5.);
        home.keep_on();
        assert!(home.counts());
        // Said once, on the dream's own card. The Duck's right under it keeps its name, the switch
        // and its mood.
        let once = |home: &Home| (home.count("duck-count"), home.count("duck-cancel"));
        assert_eq!(once(&home), (1, 1));
        assert!(home.within("duck-cancel", "open-1"));
        let duck = home.label("open-rsi");
        assert!(duck.contains("a dream is about to go"), "{duck}");
        assert!(!duck.contains("Sending"), "{duck}");
        assert_eq!(home.count("duck-switch"), 1);
        assert_eq!(home.count("verdict-loop"), 1, "the duck itself");
        // With that card off the screen, the Duck's says it, with a Cancel of its own.
        home.rt.update(|s, _| s.dream_seen = false);
        home.rt.frame(0.);
        assert_eq!(once(&home), (2, 2));
        assert!(home.within("duck-cancel", "open-rsi"));
        home.rt.update(|s, _| s.dream_seen = true);
        home.rt.frame(0.);
        assert_eq!(once(&home), (1, 1));
        let height = home
            .rt
            .elements()
            .iter()
            .find(|e| e.key.as_deref() == Some("open-rsi"))
            .unwrap()
            .rect[3];
        assert_eq!(height, height_of(&home));
        home.press("duck-cancel");
        home.live(6.);
        assert!(home.says("Not sent. The dream stays open."));
        assert!(home.label("open-rsi").contains("3 dreams waiting"));
        assert!(home.answers().is_empty(), "a cancel is no answer");
        // Nor does the next one start on its heels.
        assert_eq!(home.typed(), 0);
        assert_eq!(home.count("duck-count"), 0);
    });
}
fn height_of(home: &Home) -> f32 {
    height(home.rt.state.look.soft())
}

#[test]
fn the_switch_is_a_setting_and_the_rest_of_the_card_opens_one_page() {
    let name = "the_switch_is_a_setting_and_the_rest_of_the_card_opens_one_page";
    alone(name, || {
        let mut home = Home::new(2. * 3600.);
        let is = |home: &mut Home, words: &str| {
            home.until(15., |home| home.label("duck-switch").starts_with(words))
        };
        assert!(is(&mut home, "Auto is on"));
        home.press("duck-switch");
        assert!(home.rt.state.evidence.is_none(), "it opens nothing");
        assert!(is(&mut home, "Auto is off"));
        assert!(home.label("open-rsi").contains("you press Ask"));
        home.press("duck-switch");
        assert!(is(&mut home, "Auto is on"));
        // One press on the card, and one page.
        home.press("open-rsi");
        assert!(home.rt.state.evidence.is_some());
    });
}

#[test]
fn a_rating_in_the_countdown_stops_the_sending() {
    alone("a_rating_in_the_countdown_stops_the_sending", || {
        let mut home = Home::new(5.);
        // Only one dream, so nothing else can go out.
        let log = std::fs::read_to_string(&home.log).unwrap();
        std::fs::write(&home.log, format!("{}\n", log.lines().next().unwrap())).unwrap();
        home.keep_on();
        assert!(home.counts());
        assert_eq!(home.count("duck-count"), 1);
        home.press("helpful");
        assert_eq!(home.answers(), ["helpful"], "at once");
        home.live(7.);
        assert_eq!(home.answers(), ["helpful"]);
        assert_eq!(home.typed(), 0);
        assert_eq!(home.count("duck-count"), 0);
    });
}

/// The page still shows the dream as open, and it goes out just before the press.
fn a_rating_crosses_the_sending(answered: bool) {
    let mut home = Home::new(2. * 3600.);
    home.one_dream();
    home.live(1.);
    let row = json!({"kind":"duck","id":"dream:0","state":"sent","session":SID,
        "at":store::now_secs()});
    let log = std::fs::read_to_string(&home.log).unwrap();
    std::fs::write(&home.log, format!("{log}{row}\n")).unwrap();
    if answered {
        home.verdict();
    }
    home.press("helpful");
    assert!(!home.says("Question changed"));
    assert_eq!(home.answers(), ["helpful"]);
}
#[test]
fn a_dream_that_was_sent_still_takes_the_rating() {
    alone("a_dream_that_was_sent_still_takes_the_rating", || {
        a_rating_crosses_the_sending(false)
    });
}
#[test]
fn a_dream_the_agent_answered_still_takes_the_rating() {
    alone("a_dream_the_agent_answered_still_takes_the_rating", || {
        a_rating_crosses_the_sending(true)
    });
}

#[test]
fn manual_delivery_states_still_take_a_rating() {
    alone("manual_delivery_states_still_take_a_rating", || {
        for state in ["in_prompt", "draft_cleared", "expired", "unsure"] {
            let mut home = Home::new(7200.);
            home.one_dream();
            let log = std::fs::read_to_string(&home.log).unwrap();
            let row = json!({"kind":"duck","id":"dream:0","state":state,"session":SID,
                "at":store::now_secs()});
            std::fs::write(&home.log, format!("{log}{row}\n")).unwrap();
            home.live(0.5);
            assert_eq!(home.rt.state.pane.native_duck_score().sent, 0, "{state}");
            home.press("helpful");
            assert_eq!(home.answers(), ["helpful"], "{state}");
            assert_eq!(home.typed(), 0);
        }
    });
}

#[test]
fn cleared_and_expired_drafts_offer_ask_again() {
    alone("cleared_and_expired_drafts_offer_ask_again", || {
        for state in ["draft_cleared", "expired"] {
            let mut home = Home::new(7200.);
            home.one_dream();
            let log = std::fs::read_to_string(&home.log).unwrap();
            let row = json!({"kind":"duck","id":"dream:0","state":state,"session":SID,
                "at":store::now_secs()});
            std::fs::write(&home.log, format!("{log}{row}\n")).unwrap();
            home.live(0.5);
            assert_eq!(home.label("ask_claude"), "Ask the agent", "{state}");
            csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
            assert!(home.says("In prompt"), "{state}");
            assert_eq!(home.typed(), 0);
        }
    });
}

#[test]
fn a_prompt_receipt_refreshes_the_duck_score() {
    alone("a_prompt_receipt_refreshes_the_duck_score", || {
        let mut home = Home::new(7200.);
        home.one_dream();
        csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
        home.live(1.);
        assert_eq!(home.rt.state.pane.native_duck_score().sent, 0);
        let log = std::fs::read_to_string(&home.log).unwrap();
        let row = json!({"kind":"duck","id":"dream:0","state":"sent","session":SID,
            "at":store::now_secs()});
        std::fs::write(&home.log, format!("{log}{row}\n")).unwrap();
        assert!(home.until(4.5, |home| {
            home.rt.state.pane.native_duck_score().sent == 1
        }));
        assert_eq!(home.rt.state.pane.native_duck_score().silent, 1);
    });
}

/// The look that would send the dream is on its way, and the store lets the press wait: nothing
/// goes out. The look is held at its last question to herdr until the press has begun.
#[test]
fn a_press_stops_the_look_that_runs_before_the_store_answers() {
    let name = "a_press_stops_the_look_that_runs_before_the_store_answers";
    alone(name, || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        assert!(home.counts());
        let dream = home.rt.state.pane.native_dreams().remove(0);
        let left = |home: &Home| {
            let (pane, now) = (&home.rt.state.pane, store::now_secs());
            match pane.native_duck_step(&dream, now) {
                Some(DuckStep::Counting(left)) => left,
                other => panic!("no countdown: {other:?}"),
            }
        };
        while left(&home) > 1.5 {
            home.live(0.1);
        }
        // Past its end, so that the next look is the one that sends.
        std::thread::sleep(Duration::from_secs_f64(left(&home) + 0.1));
        let dir = home.dir.path().to_owned();
        let (held, asked, slow) = (dir.join("held"), dir.join("asked"), dir.join("slow"));
        for file in [&held, &slow] {
            std::fs::write(file, "").unwrap();
        }
        env::set_var("CSR_DUCK_TEST_SLOW", &slow);
        let begun = Instant::now();
        while !asked.exists() {
            assert!(begun.elapsed() < Duration::from_secs(9), "no look came");
            home.rt.state.pane.native_duck_tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        let typed = dir.join("typed");
        let store = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            std::fs::remove_file(held).unwrap();
            let from = Instant::now();
            while !typed.exists() && from.elapsed() < Duration::from_secs(4) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let went = typed.exists().then(|| from.elapsed());
            std::fs::remove_file(slow).unwrap();
            went
        });
        home.press("helpful");
        let went = store.join().unwrap();
        assert_eq!(went, None, "it went out while the press waited");
        assert_eq!(home.answers(), ["helpful"]);
        home.live(2.);
        assert_eq!(home.typed(), 0);
    });
}

/// The Duck page had other words for the answers than Home, and the ids of the dream and session.
#[test]
fn the_duck_page_has_home_s_answers_and_no_ids() {
    let name = "the_duck_page_has_home_s_answers_and_no_ids";
    in_looks(name, &["sage"], || {
        let mut home = Home::new(2. * 3600.);
        home.live(0.5);
        let answers = ["helpful", "thought_of_it", "not_relevant", "ask_claude"];
        let on_home = answers.map(|key| home.label(key));
        assert!(on_home.iter().all(|name| !name.is_empty()), "{on_home:?}");
        home.press("open-rsi");
        home.live(0.5);
        let on_duck = answers.map(|key| home.label(&format!("duck-dream:0-{key}")));
        assert_eq!(on_duck, on_home);
        for id in ["dream:0", SID, "Already thought"] {
            assert!(!home.says(id), "the page says {id:?}");
        }
        home.press("duck-dream:0-thought_of_it");
        assert_eq!(home.answers(), ["thought_of_it"]);
    });
}

/// What a person has five seconds for is on the first screen: the dream, its answers, the seconds
/// and Cancel, with the Duck's card under them.
#[test]
fn the_countdown_and_its_cancel_are_on_the_first_screen_with_the_dream() {
    let name = "the_countdown_and_its_cancel_are_on_the_first_screen_with_the_dream";
    in_looks(name, &["sage", "moss"], || {
        let mut home = Home::new(5.);
        let keep = home.log.parent().unwrap().to_owned();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let room = db.session_by_id(SID).unwrap().unwrap().room;
        for n in 1..=6 {
            let title = format!("Pillar {n}: the pane stays still while nothing happens");
            let goal = csr_engine::bridge::goals::store::Proposal {
                scope: "project",
                title: &title,
                actor: "Charter",
                origin: "Charter of 10.1.6",
                alias: &title,
                shared: false,
                candidate: true,
                criterion: "",
            };
            db.propose_goal(&room, &goal).unwrap();
        }
        home.keep_on();
        assert!(home.counts());
        // 35x30, 38x30 and 30x40 cells of the owner's panel.
        for size in [(512., 979.), (556., 979.), (390., 1160.)] {
            home.rt.set_viewport(size, 1.);
            assert!(home.counts());
            let all = home.rt.elements();
            let rects = |key: &str| -> Vec<[f32; 4]> {
                let of = all
                    .iter()
                    .filter(|e| !e.exiting && e.key.as_deref() == Some(key));
                of.map(|e| e.rect).collect()
            };
            assert!(!rects("goals-waiting").is_empty(), "six goals wait");
            let bar = rects("pulse-dock")[0][1];
            assert_eq!(rects("duck-cancel").len(), 1, "{size:?}: said once");
            let seen = [
                "dream-question",
                "helpful",
                "ask_claude",
                "duck-cancel",
                "open-rsi",
            ];
            for key in seen {
                for [_, y, _, h] in rects(key) {
                    assert!(y + h <= bar, "{size:?}: {key} ends at {}, bar {bar}", y + h);
                }
            }
        }
    });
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

/// The terminal takes one picture for a long time: a key would stand behind it.
#[test]
fn a_slow_write_holds_the_dream_back_and_it_goes_when_writes_are_quick() {
    let name = "a_slow_write_holds_the_dream_back_and_it_goes_when_writes_are_quick";
    in_looks(name, &["sage"], || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        assert!(home.counts());
        let writing = csr_engine::companion::terminal_pace::Writing::begin();
        home.waits_quietly(20.);
        drop(writing);
        home.goes_without_a_count();
    });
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

/// The person pressed in the last moment, and the key arrives when the five seconds are over.
#[test]
fn a_key_on_its_way_at_the_end_still_stops_it() {
    let name = "a_key_on_its_way_at_the_end_still_stops_it";
    in_looks(name, &["sage"], || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        assert!(home.counts());
        let way = home.dir.path().join("way");
        let stands = way.with_extension("in");
        std::fs::write(&way, "").unwrap();
        env::set_var("CSR_DUCK_TEST_WAY", &way);
        assert!(home.until(20., |home| stands.exists() || home.typed() > 0));
        assert_eq!(home.typed(), 0, "it went out");
        home.press("helpful");
        std::fs::remove_file(&way).unwrap();
        assert_eq!(home.answers(), ["helpful"]);
        home.live(3.);
        assert_eq!(home.typed(), 0);
    });
}

/// A dream counts, and then the compactor does. The dream waits, and the keys that the compact
/// card shows are the card's: they rate no dream. Where the card does not show 1, it rates.
#[test]
fn a_compact_countdown_holds_the_dream_back_and_has_its_keys_to_itself() {
    let name = "a_compact_countdown_holds_the_dream_back_and_has_its_keys_to_itself";
    in_looks(name, &["sage"], || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        assert!(home.counts());
        let keep = home.log.parent().unwrap().to_owned();
        let ends = store::now_secs() + 300.;
        let band = csr_engine::companion::store::Store::at(keep.join("companion.db"));
        let shown = json!({"kind":"countdown","endsAt":ends * 1000.});
        band.set(SID, "compact", &shown).unwrap();
        let plan = keep.join("compact-plan");
        std::fs::create_dir_all(&plan).unwrap();
        let state = json!({"state":"countdown","at":store::now_secs(),"ends_at":ends,
            "ctx":214_000,"text":"x","why":"a commit landed"});
        std::fs::write(plan.join(format!("{SID}.json")), state.to_string()).unwrap();
        let tick = |home: &mut Home| {
            home.rt.update(|s, _| {
                s.compact_tick(true);
            })
        };
        tick(&mut home);
        assert!(home.until(20., |home| home.says("Waits until the compact is done")));
        assert!(home.says("Compacting in "));
        for key in ["1", "0", "1"] {
            home.rt.update(move |s, _| s.key(key));
            home.live(0.5);
            assert!(home.answers().is_empty(), "{key} rated the dream");
        }
        // Another page shows Cancel alone.
        home.rt.update(|s, _| s.go(Spot::Tab(3)));
        tick(&mut home);
        home.live(0.5);
        home.rt.update(|s, _| s.key("0"));
        home.live(0.5);
        assert!(home.answers().is_empty(), "0 rated the dream");
        home.rt.update(|s, _| s.key("1"));
        assert_eq!(home.answers(), ["helpful"]);
        assert_eq!(home.typed(), 0);
    });
}

/// Each of the three ratings, on three dreams one after the other, stops the countdown it falls in.
fn each_rating_stops_its_countdown(page: Spot, by_key: bool) {
    let mut home = Home::new(5.);
    home.keep_on();
    home.rt.update(move |s, _| s.go(page));
    for (key, answer) in [
        ("1", "helpful"),
        ("2", "thought_of_it"),
        ("3", "not_relevant"),
    ] {
        let counts = home.until(20., |home| home.says("Sending to the agent in "));
        assert!(counts, "no countdown before {answer}");
        let before = home.answers().len();
        if by_key {
            home.rt.update(move |s, _| s.key(key));
        } else {
            home.press(answer);
        }
        assert_eq!(home.answers()[before..], [answer], "at once");
        home.live(6.5);
        assert_eq!(home.typed(), 0, "{answer}");
        assert_eq!(home.answers().len(), before + 1, "{answer}: once");
        // The time of the Undo is over, and the person types: the next dream counts.
        home.rt.update(|s, _| assert!(s.settle_rating(true)));
        home.types();
    }
}
#[test]
fn a_press_on_home_stops_the_sending() {
    in_looks("a_press_on_home_stops_the_sending", &["sage"], || {
        each_rating_stops_its_countdown(Spot::Home, false)
    });
}
#[test]
fn a_key_on_home_stops_the_sending() {
    in_looks("a_key_on_home_stops_the_sending", &["sage"], || {
        each_rating_stops_its_countdown(Spot::Home, true)
    });
}
#[test]
fn a_press_on_the_dreams_page_stops_the_sending() {
    let name = "a_press_on_the_dreams_page_stops_the_sending";
    in_looks(name, &["sage"], || {
        each_rating_stops_its_countdown(Spot::Dreamer, false)
    });
}
#[test]
fn a_key_on_the_dreams_page_stops_the_sending() {
    let name = "a_key_on_the_dreams_page_stops_the_sending";
    in_looks(name, &["sage"], || {
        each_rating_stops_its_countdown(Spot::Tab(3), true)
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
fn left_alone_it_goes_out_once_and_the_card_says_so() {
    alone("left_alone_it_goes_out_once_and_the_card_says_so", || {
        let mut home = Home::new(5.);
        home.keep_on();
        // One countdown and not two, told by its end: a busy computer may be late with it.
        let dream = home.rt.state.pane.native_dreams().remove(0);
        let (begun, mut ends) = (Instant::now(), Vec::new());
        while home.typed() == 0 {
            assert!(begun.elapsed() < Duration::from_secs(30), "never sent");
            home.live(0.2);
            let (pane, now) = (&home.rt.state.pane, store::now_secs());
            match pane.native_duck_step(&dream, now) {
                Some(DuckStep::Counting(left)) if left > 0. => ends.push(now + left),
                _ => {}
            }
        }
        assert_eq!(home.typed(), 1);
        assert!(
            ends.iter().all(|end| (end - ends[0]).abs() < 1.),
            "{ends:?}"
        );
        assert!(home.until(15., |home| home.says("Sent to the agent")));
        let rows = std::fs::read_to_string(&home.log).unwrap();
        assert_eq!(rows.matches("\"kind\":\"duck\"").count(), 1);
        // One of the three; the others wait for the person's next prompt.
        home.live(7.);
        assert_eq!(home.typed(), 1);
        home.duck_says("2 dreams waiting");
        home.dreamer_counts("2 more waiting");
    });
}

#[test]
fn a_dream_the_agent_has_is_not_called_waiting() {
    alone("a_dream_the_agent_has_is_not_called_waiting", || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        home.duck_says("Dream sent. No answer yet.");
        home.dreamer_counts("were quiet?");
        home.verdict();
        home.duck_says("Your agent answered. Already done.");
        home.dreamer_counts("were quiet?");
        assert!(home.says("Your agent: already done. It is quiet."));
        assert!(!home.says("waiting"));
    });
}

/// The title said "1 waits for you" and the Bridge card "Claude asks: Not the person's words" when
/// the Duck had sent a dream to the agent. A question that does wait for the person still says so.
#[test]
fn a_sent_dream_waits_for_the_agent_and_a_question_for_the_person() {
    const NAME: &str = "a_sent_dream_waits_for_the_agent_and_a_question_for_the_person";
    // The other looks have neither the title nor the rows on Home.
    in_looks(NAME, &["sage", "moss"], || {
        let mut home = Home::new(5.);
        home.one_dream();
        home.keep_on();
        home.duck_says("Dream sent. No answer yet.");
        assert!(home.until(15., |home| home.count("home-note") == 1));
        let nothing_waits = |home: &Home| {
            for words in ["for you", "person's words", "Pull this item", " asks"] {
                assert!(!home.says(words), "{words:?} is on the page");
            }
        };
        nothing_waits(&home);
        let note = home.label("home-note");
        assert!(
            note.starts_with("Dream sent What if fixture 0 were quiet?"),
            "{note}"
        );
        home.rt.update(|s, _| s.key("g"));
        let sent = "Duck sent Claude a dream: What if fixture";
        assert!(home.until(15., |home| home.says(sent)));
        nothing_waits(&home);
        assert_eq!(home.rt.state.pane.edition.map.room.count.waiting, 0);

        // A session of the room asks this one.
        let keep = home.log.parent().unwrap();
        let db = BridgeStore::open(&store::default_path(keep)).unwrap();
        let me = db.session_by_id(SID).unwrap().unwrap();
        let peer = Origin {
            provider: Provider::Codex,
            session: "c0de-review".into(),
            worktree: me.worktree,
        };
        let now = store::now_secs();
        store::explicit_join(&db, &me.room, &peer, None, now).unwrap();
        db.publish(
            store::PublishRequest {
                room: me.room,
                origin: peer,
                kind: csr_engine::bridge::item::ItemKind::Ask,
                summary: "Do we keep the old order?".into(),
                data: json!({}),
                to: Some(SID.into()),
                body: None,
                enforce_body_cap: true,
                trust: csr_engine::bridge::item::Trust::AgentReported,
                event_key: "question".into(),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            },
            Some(keep),
        )
        .unwrap();
        assert!(home.until(15., |home| home.says("1 waits for you")));
        assert!(home.says("Do we keep the old order?"));
        assert!(!home.says("person's words"));
    });
}

#[test]
fn a_cancel_that_came_too_late_says_so() {
    alone("a_cancel_that_came_too_late_says_so", || {
        let mut home = Home::new(5.);
        home.one_dream();
        std::fs::write(home.dir.path().join("focused"), "").unwrap();
        home.keep_on();
        assert!(home.until(15., |home| home.says("Goes with your next message")));
        // The hook has written its words and not marked them yet: that is when Cancel comes.
        let keep = home.log.parent().unwrap();
        let db = BridgeStore::open(&store::default_path(keep)).unwrap();
        let now = store::now_secs();
        let (_, ids) = db.prepare_push(SID, now).unwrap().unwrap();
        home.press("duck-cancel");
        assert!(home.until(4.5, |home| home.says("Not sent. The dream stays open.")));
        db.mark_pushed(SID, &ids, now).unwrap();
        assert!(home.until(15., |home| home.says("It had already gone")));
        assert!(!home.says("Not sent"));
        home.duck_says("Dream sent. It had already gone.");
        home.verdict();
        home.duck_says("Your agent answered. Already done.");
        assert!(home.says("Your agent: already done. It is quiet."));
        assert_eq!(home.typed(), 0);
    });
}

#[test]
fn ask_fills_the_prompt_without_submitting() {
    alone("ask_fills_the_prompt_without_submitting", || {
        let mut home = Home::new(7200.);
        csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
        let db = BridgeStore::open(&store::default_path(home.log.parent().unwrap())).unwrap();
        assert_eq!(home.typed(), 0);
        assert!(home.answers().is_empty());
        assert!(
            !db.has_pending_addressed(SID, store::now_secs()).unwrap(),
            "Ask queued an item while the button says {:?}",
            home.label("ask_claude")
        );
        assert!(home.says("In prompt"));
        let draft = std::fs::read_to_string(home.dir.path().join("draft")).unwrap();
        assert!(draft.contains("What if fixture 0 were quiet?"));
        assert_eq!(draft.lines().count(), 1);
        assert!(home.dir.path().join("focus").exists());
        csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
        assert_eq!(
            std::fs::read_to_string(home.dir.path().join("draft")).unwrap(),
            draft
        );
        assert_eq!(home.typed(), 0);
    });
}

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

#[test]
#[ignore = "exports the real panel's settled pictures into CSR_DREAM_ASK_PICTURES"]
fn export_manual_ask_states() {
    use rune::{
        render::{Offscreen, Renderer, OFFSCREEN_FORMAT},
        AppSpec, Gpu,
    };
    let folder = PathBuf::from(env::var_os("CSR_DREAM_ASK_PICTURES").unwrap());
    let look = env::var("CSR_RUNE_THEME").unwrap();
    let gpu = Gpu::headless();
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    for (cols, rows, size) in [(35, 30, (512., 979.)), (30, 40, (390., 1160.))] {
        for status in [
            "ask",
            "in-prompt",
            "queued",
            "sent",
            "answered",
            "draft-cleared",
            "expired",
            "unsure",
        ] {
            let mut home = Home::new(7200.);
            home.one_dream();
            home.live(0.3);
            match status {
                "in-prompt" => csr_engine::companion::send::with_drafts(Some("w1:p1"), || {
                    home.press("ask_claude")
                }),
                "queued" => {
                    std::fs::write(home.dir.path().join("busy"), "").unwrap();
                    csr_engine::companion::send::with_drafts(Some("w1:p1"), || {
                        home.press("ask_claude")
                    });
                }
                "sent" | "answered" | "draft-cleared" | "expired" | "unsure" => {
                    let log = std::fs::read_to_string(&home.log).unwrap();
                    let state = match status {
                        "answered" => "sent",
                        "draft-cleared" => "draft_cleared",
                        _ => status,
                    };
                    let row = json!({"kind":"duck","id":"dream:0","state":state,"session":SID,"at":store::now_secs()});
                    std::fs::write(&home.log, format!("{log}{row}\n")).unwrap();
                    if status == "answered" {
                        home.verdict();
                    }
                    home.live(0.3);
                }
                _ => {}
            }
            let (fonts, families) = crate::letters::faces();
            let mut rt = AppSpec {
                fonts,
                families,
                ..AppSpec::without_init("Self-Reflect", size, crate::view)
            }
            .with_state(home.rt.state)
            .headless_runtime(size, Env::new(true, 2.));
            let (w, h) = ((size.0 * 2.) as u32, (size.1 * 2.) as u32);
            let target = Offscreen::new(&gpu.device, w, h);
            for page in ["home", "dream"] {
                if page == "dream" {
                    rt.update(|s, _| s.go(Spot::Tab(3)));
                }
                for _ in 0..60 {
                    rt.frame(0.016);
                }
                for _ in 0..30 {
                    let all = rt.elements();
                    let action = all
                        .iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some("ask_claude"));
                    if action
                        .is_some_and(|e| e.rect[1] >= 55. && e.rect[1] + e.rect[3] < size.1 - 135.)
                    {
                        break;
                    }
                    rt.wheel_xy(size.0 / 2., size.1 / 2., 0., -40.);
                    for _ in 0..15 {
                        rt.frame(0.016);
                    }
                }
                renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
                image::save_buffer(
                    folder.join(format!("{cols}x{rows}-{look}-{page}-{status}.png")),
                    &target.read(&gpu.device),
                    w,
                    h,
                    image::ExtendedColorType::Rgba8,
                )
                .unwrap();
            }
        }
    }
}

#[test]
fn ask_goes_the_same_way_and_the_answer_is_counted() {
    alone("ask_goes_the_same_way_and_the_answer_is_counted", || {
        let mut home = Home::new(2. * 3600.);
        home.one_dream();
        assert!(home.until(15., |home| home.label("duck-switch").contains("on:")));
        home.press("duck-switch");
        home.duck_says("1 dream waiting. Press Ask to send one.");
        csr_engine::companion::send::with_drafts(Some("w1:p1"), || home.press("ask_claude"));
        assert_eq!(home.typed(), 0, "the draft stays in the prompt");
        assert!(home.says("In prompt"));
        assert!(home.answers().is_empty(), "asking is no rating");
        home.verdict();
        home.duck_says("Your agent answered. Already done.");
        let counted = home.until(15., |home| {
            let score = home.rt.state.pane.native_duck_score();
            score.agent == [0, 1, 0, 0]
        });
        assert!(counted, "in the gauge");
        // And the dream still takes the person's own answer.
        home.press("helpful");
        assert_eq!(home.answers(), ["helpful"]);
    });
}

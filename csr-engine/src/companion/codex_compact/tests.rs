//! The compactor on a made thread: a rollout file, and a server that answers as Codex 0.180.0 did.

use super::{
    note::{self, Goal},
    plan,
    rollout::{self, Facts},
    runner::{self, By, Timing},
    server::{self, Look, Sent, Server, Socket, Status, Turn},
    *,
};
use std::{
    cell::RefCell,
    io::{Read, Write},
    os::unix::net::UnixListener,
    rc::Rc,
};

const THREAD: &str = "01a2ae3a-c318-79f3-bfc5-b760e8094fbe";
const WINDOW: f64 = 258_400.;

fn stamp(at: f64) -> String {
    chrono::DateTime::from_timestamp_millis((at * 1000.) as i64)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A thread on disk.
struct Thread {
    _dir: tempfile::TempDir,
    paths: Paths,
    files: Files,
    home: PathBuf,
    rollout: PathBuf,
}

impl Thread {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        let home = dir.path().join("codex");
        let day = home.join("sessions/2026/12/25");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(&paths.keep).unwrap();
        let rollout = day.join(format!("rollout-2026-12-25T09-23-36-{THREAD}.jsonl"));
        std::fs::write(&rollout, "").unwrap();
        let files = Files::new(&paths, THREAD).unwrap();
        let this = Self {
            _dir: dir,
            paths,
            files,
            home,
            rollout,
        };
        this.line("session_meta", json!({"id": THREAD, "cwd": "/w/demo"}));
        this.files
            .update(|s| {
                s["rollout"] = json!(this.rollout);
                s["codex_home"] = json!(this.home);
                s["stop_at"] = json!(1.);
            })
            .unwrap();
        this
    }
    fn line_at(&self, at: f64, kind: &str, payload: Value) {
        // Codex's own order: the reader judges a huge record by its first bytes.
        let line = format!(
            r#"{{"timestamp":"{}","type":"{kind}","payload":{payload}}}"#,
            stamp(at)
        );
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.rollout)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }
    fn line(&self, kind: &str, payload: Value) {
        self.line_at(paths::now(), kind, payload);
    }
    fn tokens(&self, used: f64) {
        self.line(
            "event_msg",
            json!({"type": "token_count", "info": {"last_token_usage": {"total_tokens": used},
                "model_context_window": WINDOW}}),
        );
    }
    /// A person's turn of three requests that ended with `used` tokens in context.
    fn turn(&self, id: &str, asked: &str, answer: &str, used: f64) {
        self.line(
            "event_msg",
            json!({"type": "task_started", "turn_id": id, "model_context_window": WINDOW}),
        );
        self.line(
            "event_msg",
            json!({"type": "item_completed", "turn_id": id,
                "item": {"type": "UserMessage", "content": [{"type": "text", "text": asked}]}}),
        );
        for part in [0.98, 0.99, 1.] {
            self.tokens(used * part);
        }
        self.line(
            "event_msg",
            json!({"type": "task_complete", "turn_id": id, "last_agent_message": answer}),
        );
    }
    fn compaction(&self, turn: &str, after: f64) {
        self.line(
            "event_msg",
            json!({"type": "task_started", "turn_id": turn, "model_context_window": WINDOW}),
        );
        self.line("compacted", json!({"message": "", "window_number": 1}));
        self.tokens(after);
    }
    fn choose(&self, setting: Setting) {
        choose(&self.paths, Some(setting)).unwrap();
    }
    fn companion(&self) {
        let pid = json!({"pid": std::process::id()});
        let file = self
            .paths
            .kept_file("panes", &format!("codex:{THREAD}"))
            .unwrap();
        private::write_atomic(&file, &pid.to_string(), &self.paths.keep).unwrap();
    }
    fn view(&self) -> Value {
        view(&self.paths, self.files.sid(), paths::now())
    }
    fn records(&self) -> Vec<Value> {
        std::fs::read_to_string(self.paths.keep.join("dreams.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    fn events(&self) -> Vec<String> {
        self.records()
            .iter()
            .map(|r| r["event"].as_str().unwrap().to_owned())
            .collect()
    }
    fn hook(&self, name: &str, trigger: Option<&str>, source: Option<&str>) -> Hooked {
        let mut hooked = Hooked::default();
        on_hook(
            &self.paths,
            &Event {
                name,
                thread: THREAD,
                turn: Some("t2"),
                trigger,
                source,
                rollout: &self.rollout,
            },
            paths::now(),
            &mut |_, turn| hooked.started.push(turn.to_owned()),
            &mut |text| {
                hooked.given.push(text.to_owned());
                true
            },
        )
        .unwrap();
        hooked
    }
}

#[derive(Default)]
struct Hooked {
    started: Vec<String>,
    given: Vec<String>,
}

type Script = Box<dyn FnMut(&mut Fake)>;

/// The server's side of the thread.
struct Fake {
    look: Look,
    turns: Vec<Turn>,
    limit: Option<f64>,
    looks: usize,
    asked: usize,
    /// Runs at every look, for what happens in between.
    each: Option<Script>,
    /// Runs after the first check, before the server's own.
    gap: Option<Script>,
    /// Runs when the thread is asked to compact.
    compact: Option<Script>,
}

struct Shared(Rc<RefCell<Fake>>);

impl Fake {
    fn run(&mut self, which: fn(&mut Self) -> &mut Option<Script>) {
        if let Some(mut script) = which(self).take() {
            script(self);
            *which(self) = Some(script);
        }
    }
}

impl Server for Shared {
    fn look(&mut self, _: &str) -> Result<Look> {
        let mut fake = self.0.borrow_mut();
        fake.looks += 1;
        fake.run(|f| &mut f.each);
        Ok(fake.look.clone())
    }
    fn compact_if_idle(
        &mut self,
        _: &str,
        turn: Option<&str>,
        compacted: &dyn Fn() -> bool,
    ) -> Result<Sent> {
        let mut fake = self.0.borrow_mut();
        fake.run(|f| &mut f.gap);
        if compacted() {
            return Ok(Sent::Refused("Codex compacted first"));
        }
        if fake.look.status != Status::Idle || fake.look.turn.as_deref() != turn {
            return Ok(Sent::Refused("a turn started"));
        }
        fake.asked += 1;
        fake.run(|f| &mut f.compact);
        Ok(Sent::Started)
    }
    fn turns(&mut self, _: &str, _: usize) -> Result<Vec<Turn>> {
        Ok(self.0.borrow().turns.clone())
    }
    fn limit(&mut self, _: &str) -> Result<Option<f64>> {
        Ok(self.0.borrow().limit)
    }
    fn untrusted(&mut self, _: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
}

fn idle(turn: &str) -> Look {
    Look {
        status: Status::Idle,
        turn: Some(turn.into()),
        children: 0,
        background: 0,
        queued: 0,
    }
}

fn turn(id: &str, interrupted: bool) -> Turn {
    Turn {
        id: id.into(),
        interrupted,
    }
}

fn quick() -> Timing {
    Timing {
        tick: Duration::from_millis(5),
        poll: Duration::from_millis(5),
        gap: Duration::from_millis(1),
        // Room for three looks on a busy machine: at 80 ms, three tests failed at a load of 25.
        countdown: Duration::from_millis(400),
        settle: Duration::from_millis(100),
        finish: Duration::from_millis(400),
        absent: Duration::from_millis(100),
    }
}

/// A thread at 190k of 258k after turn `t2`, Ask, with a Companion, and its server.
fn ready() -> (Rc<Thread>, Rc<RefCell<Fake>>) {
    let thread = Rc::new(Thread::new());
    thread.turn("t1", "Build the parser", "Done.", 150_000.);
    thread.turn("t2", "Now the tests", "All tests passed.", 190_000.);
    thread.choose(Setting::Suggest);
    thread.companion();
    let on_disk = thread.clone();
    let fake = Fake {
        look: idle("t2"),
        turns: vec![turn("t2", false), turn("t1", false)],
        limit: None,
        looks: 0,
        asked: 0,
        each: None,
        gap: None,
        compact: Some(Box::new(move |fake| {
            on_disk.compaction("c1", 52_000.);
            fake.look.turn = Some("c1".into());
            fake.turns.insert(0, turn("c1", false));
        })),
    };
    (thread, Rc::new(RefCell::new(fake)))
}

fn go(thread: &Thread, fake: &Rc<RefCell<Fake>>, by: By) {
    go_in(&quick(), thread, fake, by)
}
fn go_in(timing: &Timing, thread: &Thread, fake: &Rc<RefCell<Fake>>, by: By) {
    let fake = fake.clone();
    let turn = (by == By::Stop).then_some("t2");
    runner::run(&thread.files, by, turn, timing, &mut |_| {
        Ok(Box::new(Shared(fake.clone())))
    })
    .unwrap();
}

// ---------------------------------------------------------------- the plan

#[test]
fn the_lines_follow_the_window_and_keep_claudes_numbers_where_they_fit() {
    use crate::companion::app::compactor::rules::Edges;
    let codex = plan::edges(WINDOW, None);
    assert_eq!(codex.low, 180_589., "Claude's own low line fits");
    assert_eq!(codex.force, 212_560.);
    assert!(codex.force < Edges::claude(Some(300_000.)).force);
    let small = plan::edges(WINDOW, Some(60_000.));
    assert_eq!(
        (small.low, small.force, small.rearm),
        (45_000., 54_000., 6_000.)
    );
    let wide = plan::edges(475_000., None);
    assert_eq!((wide.low, wide.force), (180_589., 269_178.));
}

fn facts(ctx: f64, answer: &str) -> Facts {
    Facts {
        ctx: Some(ctx),
        window: Some(WINDOW),
        requests: [4, 4].into(),
        said_at: Some(1_000.),
        answer: answer.into(),
        ..Facts::default()
    }
}

fn at(facts: &Facts, setting: Setting, now: f64) -> plan::Planned {
    plan::plan(&plan::Now {
        setting,
        limit: None,
        cancelled_at: None,
        children: 0,
        background: 0,
        now,
        facts,
    })
    .unwrap()
}

#[test]
fn the_rules_are_claudes() {
    use crate::companion::app::compactor::rules::Act;
    let act = |f: &Facts, s, now| at(f, s, now).verdict.act;
    let full = facts(190_000., "All tests passed.");
    assert_eq!(act(&full, Setting::Auto, 1_010.), Act::Countdown);
    assert_eq!(act(&full, Setting::Suggest, 1_010.), Act::Offer);
    assert_eq!(act(&full, Setting::Off, 1_010.), Act::None);
    assert_eq!(
        act(&full, Setting::Auto, 1_700.),
        Act::Compact,
        "nobody typed for 10 minutes"
    );
    let low = facts(120_000., "All tests passed.");
    assert_eq!(act(&low, Setting::Auto, 1_010.), Act::None);
    let asks = facts(190_000., "Which one do you want?");
    let planned = at(&asks, Setting::Auto, 1_010.);
    assert_eq!(planned.verdict.act, Act::Plan);
    assert_eq!(planned.verdict.wait.as_deref(), Some("your answer"));
}

#[test]
fn the_setting_is_claudes_until_codex_has_its_own() {
    let t = Thread::new();
    assert_eq!(setting(&t.paths), (Setting::Suggest, "default"));
    let claude = t.paths.home.join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    let config = json!({"pluginConfigs": {"csr-companion@x": {"options": {"autoCompact": "auto"}},
        "other": {"options": {"autoCompact": "off"}}}});
    std::fs::write(claude.join("settings.json"), config.to_string()).unwrap();
    let claudes = (Setting::Auto, "claude");
    assert_eq!(setting(&t.paths), claudes, "Auto follows Claude");
    choose(&t.paths, Some(Setting::Auto)).unwrap();
    assert_eq!(setting(&t.paths), (Setting::Auto, "codex"));
    choose(&t.paths, None).unwrap();
    assert_eq!(setting(&t.paths), claudes);
    let off = config.to_string().replace("\"auto\"", "\"off\"");
    std::fs::write(claude.join("settings.json"), off).unwrap();
    assert_eq!(setting(&t.paths), (Setting::Off, "claude"));
}

// ---------------------------------------------------------------- a run

#[test]
fn native_auto_never_starts_or_requests_an_unattended_compaction() {
    let (thread, fake) = ready();
    thread.choose(Setting::Auto);
    assert!(thread.hook("stop", None, None).started.is_empty());
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
    assert_ne!(thread.view()["state"], "countdown");
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 1);
}

#[test]
fn native_auto_manual_press_compacts_once() {
    let (thread, fake) = ready();
    thread.choose(Setting::Auto);
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 1);
    assert_eq!(thread.events(), ["compact"]);
    let shown = thread.view();
    assert_eq!(shown["state"], "done");
    assert_eq!(shown["line"], "CSR compacted at 190k → 52k");
    assert_eq!(shown["last"]["by"], "csr");
    assert_eq!(shown["fault"], Value::Null);
    // The next turn end is under the line: nothing starts again.
    let mut look = fake.borrow_mut();
    look.look.turn = Some("t2".into());
    drop(look);
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 1);
}

#[test]
fn a_floor_over_the_line_does_not_compact_again() {
    let (thread, fake) = ready();
    thread.compaction("c0", 185_000.);
    thread.turn("t2", "More", "All tests passed.", 192_000.);
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
    assert_eq!(thread.view()["state"], "idle");
}

#[test]
fn cancel_puts_an_offer_away_until_more_context() {
    let (thread, fake) = ready();
    go(&thread, &fake, By::Stop);
    assert_eq!(thread.view()["state"], "offer");
    assert_eq!(
        press(&thread.paths, thread.files.sid(), "cancel").unwrap(),
        Did::Cancelled
    );
    assert_eq!(fake.borrow().asked, 0);
    assert_eq!(thread.view()["state"], "cancelled");
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
    let line = thread.view()["line"].as_str().unwrap().to_owned();
    assert_eq!(
        line,
        "Compact planned · 190k of 258k · cancelled · waits for 210k"
    );
}

/// A person's compact request is being checked but is not out: cancel wins.
#[test]
fn a_cancel_before_the_request_wins() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    let did = Rc::new(RefCell::new(None));
    let heard = did.clone();
    fake.borrow_mut().gap = Some(Box::new(move |_| {
        let view = on_disk.view();
        assert_eq!(view["state"], "compacting");
        assert_eq!(
            view["actions"][0]["id"], "cancel",
            "it can still be pressed"
        );
        *heard.borrow_mut() = press(&on_disk.paths, on_disk.files.sid(), "cancel").ok();
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(*did.borrow(), Some(Did::Cancelled));
    assert_eq!(fake.borrow().asked, 0);
    assert_eq!(thread.events(), ["cancel"]);
    let shown = thread.view();
    assert_eq!(
        (&shown["state"], &shown["by"]),
        (&json!("cancelled"), &Value::Null)
    );
    // The next run has nothing to do with that press.
    fake.borrow_mut().gap = None;
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 1);
}

#[test]
fn a_cancel_after_the_request_is_told_it_is_late() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    let did = Rc::new(RefCell::new(None));
    let heard = did.clone();
    let compacts = fake.borrow_mut().compact.take();
    let mut compacts = compacts.unwrap();
    fake.borrow_mut().compact = Some(Box::new(move |fake| {
        assert_eq!(on_disk.view()["asked"], true);
        *heard.borrow_mut() = press(&on_disk.paths, on_disk.files.sid(), "cancel").ok();
        compacts(fake);
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(*did.borrow(), Some(Did::Late));
    assert_eq!(fake.borrow().asked, 1);
    assert_eq!(thread.view()["state"], "done", "it was not cancelled");
    let late = act(&thread.paths, thread.files.sid(), "cancel").unwrap();
    assert_eq!(late, "Too late: the compact has started");
}

/// A cancel and a start in the same moment, on two threads, 400 times.
#[test]
fn a_cancel_and_a_start_have_one_winner() {
    let t = Thread::new();
    let mut wins = [0, 0];
    for _ in 0..400 {
        t.files.unclaim().unwrap();
        let line = std::sync::Barrier::new(2);
        let won = std::thread::scope(|scope| {
            let hands = ["start", "cancel"].map(|who| {
                let (files, line) = (&t.files, &line);
                scope.spawn(move || {
                    line.wait();
                    files.claim(who).unwrap()
                })
            });
            hands.map(|hand| hand.join().unwrap())
        });
        assert!(won[0] != won[1], "{won:?}");
        wins[usize::from(won[1])] += 1;
    }
    println!("start {}, cancel {}", wins[0], wins[1]);
}

#[test]
fn native_auto_hides_a_previous_countdown_and_shows_the_threshold() {
    let (thread, _) = ready();
    thread.choose(Setting::Auto);
    std::fs::write(
        thread.home.join("config.toml"),
        "model_post_turn_compact_threshold_percent = 70\n",
    )
    .unwrap();
    thread
        .files
        .update(|s| {
            s["state"] = json!("countdown");
            s["ends_at"] = json!(paths::now() + 20.);
        })
        .unwrap();
    let shown = thread.view();
    assert_eq!(shown["state"], "idle");
    assert_eq!(shown["seconds_left"], Value::Null);
    assert!(string(&shown["line"]).contains("Codex compacts at 70%"));
}

#[test]
fn native_auto_hides_an_old_ask_failure_after_a_manual_press() {
    let (thread, _) = ready();
    let mut missing = |_: &Path| bail!("no socket");
    runner::run(&thread.files, By::Press, None, &quick(), &mut missing).unwrap();
    assert_eq!(thread.view()["state"], "manual_only");
    runner::run(&thread.files, By::Stop, Some("t2"), &quick(), &mut missing).unwrap();
    assert_eq!(thread.view()["state"], "manual_only");
    thread.choose(Setting::Auto);
    assert_eq!(thread.view()["state"], "idle");
}

/// Each thing that must stop a manual request, and the words that say so.
#[test]
fn a_manual_request_stops_for_anything_at_work() {
    type Change = fn(&mut Look);
    let busy: [(&str, Change); 6] = [
        ("a turn started", |l| l.status = Status::Working),
        ("a turn started", |l| l.turn = Some("t3".into())),
        ("Codex waits for your answer", |l| l.status = Status::Asking),
        ("an agent is running", |l| l.children = 1),
        ("a command is running in the background", |l| {
            l.background = 1
        }),
        ("a message is in the queue", |l| l.queued = 1),
    ];
    for (why, change) in busy {
        let (thread, fake) = ready();
        fake.borrow_mut().each = Some(Box::new(move |fake| {
            if fake.looks == 2 {
                change(&mut fake.look);
            }
        }));
        go(&thread, &fake, By::Press);
        assert_eq!(fake.borrow().asked, 0, "{why}");
        assert_eq!(thread.view()["state"], "skipped", "{why}");
        assert_eq!(thread.records().last().unwrap()["reason"], why);
    }
}

#[test]
fn a_turn_between_the_two_checks_is_not_stopped() {
    let (thread, fake) = ready();
    fake.borrow_mut().gap = Some(Box::new(|fake| fake.look.status = Status::Working));
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 0);
    assert_eq!(thread.records().last().unwrap()["reason"], "a turn started");
}

#[test]
fn a_stopped_turn_is_a_fault_and_never_a_success() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    fake.borrow_mut().compact = Some(Box::new(move |fake| {
        on_disk.turn("t3", "And the changelog", "", 190_000.);
        on_disk.compaction("c1", 52_000.);
        fake.look.turn = Some("c1".into());
        fake.turns
            .splice(0..0, [turn("c1", false), turn("t3", true)]);
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(thread.events(), ["fault"]);
    let line = "Not answered: “And the changelog”. CSR's compact stopped it. Send it again.";
    let shown = thread.view();
    assert_eq!(shown["state"], "fault");
    assert_eq!(shown["line"], line);
    assert_eq!(shown["sev"], "red");
    // It stays in view after the state moves on, until the message went out again.
    thread.turn("t4", "Something else", "ok", 60_000.);
    fake.borrow_mut().look.turn = Some("t2".into());
    go(&thread, &fake, By::Stop);
    assert_eq!(thread.view()["state"], "idle");
    assert_eq!(thread.view()["fault"]["line"], line);
    thread.turn("t5", "And the changelog", "Written.", 61_000.);
    go(&thread, &fake, By::Stop);
    assert_eq!(thread.view()["fault"], Value::Null);
}

#[test]
fn a_later_turn_the_person_stopped_is_no_fault() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    fake.borrow_mut().compact = Some(Box::new(move |fake| {
        on_disk.compaction("c1", 52_000.);
        fake.turns
            .splice(0..0, [turn("t3", true), turn("c1", false)]);
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(thread.events(), ["compact"]);
}

#[test]
fn codex_compacting_first_is_not_doubled() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    fake.borrow_mut().each = Some(Box::new(move |fake| {
        // The second look is there on any host: a look of the countdown, or the last check.
        if fake.looks == 2 {
            on_disk.compaction("native", 50_000.);
        }
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 0);
    assert_eq!(
        thread.records().last().unwrap()["reason"],
        "Codex compacted first"
    );
}

/// Codex's own compaction between the first check and the request: one compaction, and the note
/// is for that one.
#[test]
fn codex_compacting_in_the_gap_is_not_doubled_and_the_note_is_fresh() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    fake.borrow_mut().gap = Some(Box::new(move |fake| {
        on_disk.hook("pre-compact", Some("auto"), None);
        on_disk.turn("t3", "Also fix the docs", "ok", 200_000.);
        on_disk.compaction("t3", 50_000.);
        on_disk.hook("post-compact", Some("auto"), None);
        fake.look.turn = Some("t3".into());
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 0);
    let on_disk = std::fs::read_to_string(&thread.rollout).unwrap();
    assert_eq!(on_disk.matches(r#""type":"compacted""#).count(), 1);
    let given = thread.hook("session-start", None, Some("compact")).given;
    assert_eq!(given.len(), 1);
    assert!(given[0].contains("Latest request: Also fix the docs"));
    assert!(thread
        .hook("session-start", None, Some("compact"))
        .given
        .is_empty());
    assert_eq!(thread.view()["last"]["by"], "codex");
}

/// Codex's own compaction right after the request went out: the thread was compacted by CSR and
/// by Codex, and still gets one note, for the newest.
#[test]
fn codex_compacting_at_dispatch_still_gives_one_note() {
    let (thread, fake) = ready();
    let on_disk = thread.clone();
    fake.borrow_mut().compact = Some(Box::new(move |fake| {
        on_disk.compaction("c1", 52_000.);
        std::thread::sleep(Duration::from_millis(5));
        on_disk.compaction("c2", 51_000.);
        fake.turns
            .splice(0..0, [turn("c2", false), turn("c1", false)]);
    }));
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 1);
    let given: usize = (0..2)
        .map(|_| {
            thread
                .hook("session-start", None, Some("compact"))
                .given
                .len()
        })
        .sum();
    assert_eq!(given, 1);
}

#[test]
fn only_new_bytes_are_read_in_the_last_moment() {
    let t = Thread::new();
    t.compaction("c0", 50_000.);
    let end = rollout::read(&t.rollout).unwrap().end;
    assert!(!rollout::compacted_since(&t.rollout, end));
    t.tokens(51_000.);
    assert!(!rollout::compacted_since(&t.rollout, end));
    t.compaction("c1", 40_000.);
    assert!(rollout::compacted_since(&t.rollout, end));
    assert!(rollout::compacted_since(&t.rollout, end + 1_000_000));
    assert!(rollout::compacted_since(Path::new("/no/such"), 0));
}

#[test]
fn a_compaction_that_never_came_is_not_a_success() {
    let (thread, fake) = ready();
    fake.borrow_mut().compact = None;
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 1);
    assert_eq!(thread.events(), ["skip"]);
    assert_eq!(thread.view()["state"], "skipped");
}

#[test]
fn ask_offers_and_a_press_compacts() {
    let (thread, fake) = ready();
    thread.choose(Setting::Suggest);
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
    let shown = thread.view();
    assert_eq!(shown["state"], "offer");
    assert_eq!(shown["actions"][0]["id"], "now");
    go(&thread, &fake, By::Press);
    assert_eq!(fake.borrow().asked, 1);
}

#[test]
fn off_and_native_auto_start_nothing_ask_can_plan() {
    let (thread, fake) = ready();
    thread.choose(Setting::Off);
    assert!(thread.hook("stop", None, None).started.is_empty());
    assert_eq!(
        thread.view()["line"],
        "Auto-compact by CSR is off. Codex's own stays on."
    );
    thread.choose(Setting::Auto);
    assert!(thread.hook("stop", None, None).started.is_empty());
    go(&thread, &fake, By::Stop);
    thread.choose(Setting::Suggest);
    assert_eq!(thread.hook("stop", None, None).started, ["t2"]);
    let paths = thread.paths.clone();
    fake.borrow_mut().each = Some(Box::new(move |fake| {
        if fake.looks == 1 {
            choose(&paths, Some(Setting::Off)).unwrap();
        }
    }));
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
}

#[test]
fn native_auto_needs_no_companion_and_never_sends_a_request() {
    let (thread, fake) = ready();
    let pane = thread
        .paths
        .kept_file("panes", &format!("codex:{THREAD}"))
        .unwrap();
    std::fs::remove_file(pane).unwrap();
    thread.choose(Setting::Auto);
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
    assert_eq!(thread.view()["state"], "idle");
}

#[test]
fn no_server_or_not_its_thread_is_manual_only() {
    let (thread, fake) = ready();
    runner::run(&thread.files, By::Stop, Some("t2"), &quick(), &mut |_| {
        bail!("no socket")
    })
    .unwrap();
    let shown = thread.view();
    assert_eq!(shown["state"], "manual_only");
    assert!(notice(&shown, 1.)["line"].is_string(), "{shown}");
    fake.borrow_mut().look.status = Status::Away;
    go(&thread, &fake, By::Stop);
    assert_eq!(thread.view()["state"], "manual_only");
    assert_eq!(fake.borrow().asked, 0);
}

#[test]
fn one_run_a_thread_and_a_dead_one_leaves_no_lock() {
    let (thread, _) = ready();
    let held = thread.files.hold(Duration::ZERO).unwrap();
    assert!(thread.files.hold(Duration::from_millis(30)).is_none());
    drop(held);
    // Not at once: a program that another test starts at this moment holds a copy of the open file
    // until it runs.
    assert!(thread.files.hold(Duration::from_secs(5)).is_some());
    // What a killed run left behind reads as nothing under way.
    let past = paths::now() - 60.;
    thread
        .files
        .update(|s| {
            s["state"] = json!("countdown");
            s["at"] = json!(past);
            s["ends_at"] = json!(past + 20.);
        })
        .unwrap();
    assert_eq!(thread.view()["state"], "idle");
}

#[test]
fn an_older_turn_leaves_the_thread_to_the_newer_one() {
    let (thread, fake) = ready();
    fake.borrow_mut().look.turn = Some("t3".into());
    go(&thread, &fake, By::Stop);
    assert_eq!(fake.borrow().asked, 0);
    assert!(thread.events().is_empty());
}

// ---------------------------------------------------------------- the note

#[test]
fn the_note_comes_back_once_for_each_compaction() {
    let (thread, _) = ready();
    thread.choose(Setting::Auto);
    thread.hook("pre-compact", Some("auto"), None);
    thread.compaction("c1", 52_000.);
    thread.hook("post-compact", Some("auto"), None);
    assert_eq!(thread.view()["restore"]["state"], "waiting");
    assert!(thread
        .hook("session-start", None, Some("startup"))
        .given
        .is_empty());
    let given = thread.hook("session-start", None, Some("compact")).given;
    assert_eq!(given.len(), 1);
    assert!(given[0].starts_with("CSR COMPACT KEEP —"), "{}", given[0]);
    assert!(given[0].contains("Latest request: Now the tests"));
    // Codex runs the hook once for every compaction since the last request.
    for _ in 0..2 {
        assert!(thread
            .hook("session-start", None, Some("compact"))
            .given
            .is_empty());
    }
    assert_eq!(thread.view()["restore"]["state"], "restored");
    thread.compaction("c2", 53_000.);
    let again = thread.hook("session-start", None, Some("compact")).given;
    assert_eq!(
        again.len(),
        1,
        "a new compaction, no PreCompact hook: from the rollout"
    );
}

#[test]
fn a_note_that_was_not_asked_for_is_missed_not_restored() {
    let (thread, _) = ready();
    thread.hook("post-compact", Some("auto"), None);
    thread.hook("stop", None, None);
    assert_eq!(thread.view()["restore"]["state"], "missed");
}

#[test]
fn who_compacted_is_told_apart() {
    for (trigger, by, line) in [
        ("auto", "codex", "Codex compacted at 190k → 52k"),
        ("manual", "you", "You compacted at 190k → 52k"),
    ] {
        let (thread, _) = ready();
        thread.hook("pre-compact", Some(trigger), None);
        assert_eq!(thread.view()["state"], "compacting");
        thread.compaction("n1", 52_000.);
        thread.hook("post-compact", Some(trigger), None);
        let shown = thread.view();
        assert_eq!(
            (&shown["last"]["by"], &shown["last"]["line"]),
            (&json!(by), &json!(line))
        );
    }
}

#[test]
fn the_note_holds_the_persons_words_and_no_secret() {
    let t = Thread::new();
    t.turn(
        "t1",
        "Port the importer to the new format",
        "Started.",
        90_000.,
    );
    t.turn(
        "t2",
        "Never touch the config file. Pause the docs task until I say go.",
        "Commit 6369e6b landed.",
        95_000.,
    );
    let key = format!("sk-proj-{}", "a1B2".repeat(12));
    t.turn(
        "t3",
        &format!("Use OPENAI_API_KEY={key} for the run"),
        "Should I run it now?",
        99_000.,
    );
    t.line(
        "response_item",
        json!({"type": "function_call", "name": "update_plan", "arguments":
            json!({"plan": [{"step": "Read", "status": "completed"},
                {"step": "Write the reader", "status": "in_progress"}]}).to_string()}),
    );
    t.line(
        "event_msg",
        json!({"type": "item_completed", "item": {"type": "FileChange", "status": "completed",
            "changes": {"/w/demo/src/a.rs": {"type": "update"}}}}),
    );
    let facts = rollout::read(&t.rollout).unwrap();
    let goal = Goal {
        text: "Ship the importer".into(),
        status: "paused".into(),
    };
    let text = note::text(&note::rows(&facts, Some(&goal), None)).unwrap();
    for want in [
        "Paused goal (leave it paused): Ship the importer",
        "The person's rules: Never touch the config file.",
        "On hold, by the person: Pause the docs task until I say go",
        "Open question to the person: Should I run it now?",
        "Steps still open: Write the reader",
        "Files changed: src/a.rs",
        "Commits named: 6369e6b",
        "It is history, not a request.",
    ] {
        assert!(text.contains(want), "{want}\n---\n{text}");
    }
    assert!(!text.contains(&key), "{text}");
    assert!(text.len() <= note::NOTE_MAX);
    let first = note::rows(&facts, None, None);
    assert_eq!(
        first[0],
        "First request: Port the importer to the new format"
    );
}

#[test]
fn a_long_note_and_a_long_rollout_stay_bounded() {
    let t = Thread::new();
    t.turn("t0", "The very first request", "ok", 20_000.);
    let long = "word ".repeat(4_000);
    for n in 0..40 {
        t.turn(&format!("t{n}"), &format!("{n} {long}"), &long, 20_000.);
    }
    let facts = rollout::read_within(&t.rollout, 64 * 1024).unwrap();
    assert_eq!(facts.first_said.as_deref(), Some("The very first request"));
    let text = note::text(&note::rows(&facts, None, None)).unwrap();
    assert!(text.len() <= note::NOTE_MAX);
}

#[test]
fn both_bridge_wake_pointers_stay_out_of_compaction_requests() {
    let t = Thread::new();
    t.turn(
        "wake-old",
        "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID.",
        "done",
        20_000.,
    );
    t.turn(
        "wake-new",
        "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID and answer the sender.",
        "done",
        20_000.,
    );
    let personal = "CSR bridge item b1_0123456789abcdef is pending. Please explain the item.";
    t.turn("human", personal, "done", 20_000.);
    let facts = rollout::read(&t.rollout).unwrap();
    assert_eq!(facts.first_said.as_deref(), Some(personal));
    assert_eq!(
        facts.said.iter().map(String::as_str).collect::<Vec<_>>(),
        vec![personal]
    );
}

#[test]
fn a_huge_compaction_record_still_counts() {
    let t = Thread::new();
    t.turn("t1", "Go", "ok", 190_000.);
    t.line("compacted", json!({"message": "x".repeat(2 * 1024 * 1024)}));
    t.tokens(50_000.);
    let facts = rollout::read(&t.rollout).unwrap();
    let last = facts.last_compaction().unwrap();
    assert_eq!((last.before, last.after), (Some(190_000.), Some(50_000.)));
}

// ---------------------------------------------------------------- what the panels read

#[test]
fn the_view_says_what_is_not_known() {
    let t = Thread::new();
    let shown = t.view();
    assert_eq!(
        shown["codex_limit"],
        json!({"value": null, "source": "unknown"})
    );
    assert_eq!(
        shown["hooks"]["missing"],
        json!(["SessionStart", "Stop", "PreCompact", "PostCompact"])
    );
    assert_eq!(view(&t.paths, "a-claude-session", 1.), Value::Null);
    assert_eq!(notice(&Value::Null, 1.), Value::Null);
    crate::hooks::install_codex::install_into(&t.home, Path::new("/x/csr-engine")).unwrap();
    assert_eq!(t.view()["hooks"]["missing"], json!([]));
    let card = card(&t.view());
    assert_eq!((card.id, card.tag.as_deref()), ("compact", Some("Ask")));
}

#[test]
fn a_press_on_the_setting_goes_round() {
    let t = Thread::new();
    let sid = t.files.sid().to_owned();
    let mut seen = vec![];
    for _ in 0..3 {
        seen.push(act(&t.paths, &sid, "setting").unwrap());
    }
    assert!(seen[0].contains("new threads"));
    assert_eq!(
        &seen[1..],
        ["Codex auto-compact: Off", "Codex auto-compact: Ask"]
    );
    assert!(act(&t.paths, &sid, "rm").is_err());
}

/// A program that starts holds a copy of the lock until it runs. The press then waits: it was lost.
#[test]
fn a_press_waits_for_a_lock_that_is_held_for_a_moment() {
    let t = Thread::new();
    let sid = t.files.sid().to_owned();
    act(&t.paths, &sid, "setting").unwrap();
    let path = t.paths.keep.join(FOLDER).join("choice.lock");
    let held = File::open(path).unwrap();
    FileExt::lock_exclusive(&held).unwrap();
    let other = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        drop(held);
    });
    let said = act(&t.paths, &sid, "setting").unwrap();
    assert_eq!(said, "Codex auto-compact: Off");
    other.join().unwrap();
}

// ---------------------------------------------------------------- the socket

#[test]
fn states_and_trust_are_read_from_the_servers_words() {
    let thread = |status: Value| json!({ "status": status });
    let active = |flags: Value| thread(json!({"type": "active", "activeFlags": flags}));
    assert_eq!(
        server::status_of(&thread(json!({"type": "idle"}))),
        Status::Idle
    );
    assert_eq!(server::status_of(&active(json!([]))), Status::Working);
    assert_eq!(
        server::status_of(&active(json!(["waitingOnApproval"]))),
        Status::Asking
    );
    assert_eq!(
        server::status_of(&thread(json!({"type": "notLoaded"}))),
        Status::Away
    );
    assert_eq!(server::status_of(&Value::Null), Status::Away);
    let hook = |event: &str, command: &str, trust: &str| {
        json!({"eventName": event,
        "command": command, "trustStatus": trust, "enabled": true})
    };
    let said = json!({"data": [{"hooks": [
        hook("preCompact", "/x/csr-engine companion bridge hook codex pre-compact", "untrusted"),
        hook("postCompact", "/x/csr-engine companion bridge hook codex post-compact", "trusted"),
        hook("preCompact", "/x/other", "untrusted"),
    ]}]});
    assert_eq!(server::untrusted_of(&said), ["preCompact"]);
}

/// Read one masked client frame.
fn client_frame(stream: &mut impl Read) -> Value {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head[1] & 0x80, 0x80, "a client masks");
    let len = match head[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            stream.read_exact(&mut b).unwrap();
            usize::from(u16::from_be_bytes(b))
        }
        n => usize::from(n),
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask).unwrap();
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).unwrap();
    for (i, b) in body.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    serde_json::from_slice(&body).unwrap_or(Value::Null)
}

/// `body` as server frames, cut in two when it can be.
fn server_frames(body: &str) -> Vec<u8> {
    let bytes = body.as_bytes();
    let (a, b) = bytes.split_at(bytes.len() / 2);
    let mut out = vec![0x89, 0]; // a ping first: it must not stand in the way
    for (first, part) in [(0x01u8, a), (0x80, b)] {
        out.push(first);
        if part.len() < 126 {
            out.push(part.len() as u8);
        } else {
            out.push(126);
            out.extend((part.len() as u16).to_be_bytes());
        }
        out.extend(part);
    }
    out
}

#[test]
fn the_socket_speaks_to_the_owning_server_and_asks_state_last() {
    // A short path: a Unix socket's name holds about 100 bytes.
    let dir = tempfile::Builder::new()
        .prefix("cc")
        .tempdir_in("/tmp")
        .unwrap();
    let home = dir.path().to_path_buf();
    std::fs::create_dir_all(home.join("app-server-control")).unwrap();
    let real = home.join("s");
    let listener = UnixListener::bind(&real).unwrap();
    std::os::unix::fs::symlink(
        &real,
        home.join("app-server-control/app-server-control.sock"),
    )
    .unwrap();
    let served = home.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut hello = vec![];
        while !hello.ends_with(b"\r\n\r\n") {
            let mut b = [0u8; 1];
            stream.read_exact(&mut b).unwrap();
            hello.push(b[0]);
        }
        stream
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .unwrap();
        let mut asked = vec![];
        while asked.last().map(String::as_str) != Some("thread/compact/start") {
            let request = client_frame(&mut stream);
            let Some(method) = request["method"].as_str() else {
                continue; // the pong
            };
            asked.push(method.to_owned());
            let result = match method {
                "initialize" => json!({ "codexHome": served }),
                "thread/turns/list"
                    if request["params"]["threadId"] == "stopped-loaded"
                        || request["params"]["threadId"] == "stopped-unloaded" =>
                {
                    assert_eq!(request["params"]["limit"], 1);
                    json!({"data": [{"id": "t-stop", "status": "interrupted"}]})
                }
                "thread/turns/list" if request["params"]["threadId"] == "in-progress" => {
                    assert_eq!(request["params"]["limit"], 1);
                    json!({"data": [{"id": "t-running", "status": "inProgress"}]})
                }
                "thread/turns/list" => json!({"data": [{"id": "t2", "status": "completed"}]}),
                "thread/loaded/list" => {
                    json!({"data": [THREAD, "busy", "just-unloaded", "stopped-loaded", "in-progress", "turn-list-fails"]})
                }
                "thread/read" if request["params"]["threadId"] == "busy" => {
                    json!({"thread": {"status": {"type": "active"}}})
                }
                "thread/read" if request["params"]["threadId"] == "just-unloaded" => {
                    json!({"thread": {"status": {"type": "notLoaded"}}})
                }
                "thread/read" => json!({"thread": {"status": {"type": "idle"}}}),
                _ => json!({}),
            };
            if request["id"].is_number() {
                let noise = json!({"method": "thread/status/changed", "params": {}}).to_string();
                stream.write_all(&server_frames(&noise)).unwrap();
                let said = if method == "thread/turns/list" && request["params"]["threadId"] == "turn-list-fails" {
                    json!({"id": request["id"], "error": {"code": -32603, "message": "turn list failed"}})
                } else {
                    json!({"id": request["id"], "result": result})
                }.to_string();
                stream.write_all(&server_frames(&said)).unwrap();
            }
        }
        asked
    });
    let mut socket = Socket::open(&home).unwrap();
    assert!(!socket.wakeable_thread("closed").unwrap());
    assert!(!socket.wakeable_thread("busy").unwrap());
    assert!(socket.wakeable_thread(THREAD).unwrap());
    assert_eq!(socket.wake_thread_status("closed").unwrap(), None);
    assert_eq!(socket.wake_thread_status("just-unloaded").unwrap(), None);
    assert_eq!(
        socket.wake_thread_status("busy").unwrap(),
        Some(Status::Working)
    );
    assert_eq!(
        socket.wake_thread_status(THREAD).unwrap(),
        Some(Status::Idle)
    );
    assert_eq!(
        socket.wake_thread_state("stopped-loaded").unwrap(),
        (Some(Status::Idle), true)
    );
    assert_eq!(
        socket.wake_thread_state("stopped-unloaded").unwrap(),
        (None, true)
    );
    assert_eq!(
        socket.wake_thread_state("in-progress").unwrap(),
        (Some(Status::Idle), false)
    );
    assert_eq!(
        socket.wake_thread_state("turn-list-fails").unwrap(),
        (Some(Status::Idle), false)
    );
    assert_eq!(
        socket.wake_thread_state(THREAD).unwrap(),
        (Some(Status::Idle), false)
    );
    assert_eq!(
        socket
            .compact_if_idle(THREAD, Some("t1"), &|| false)
            .unwrap(),
        Sent::Refused("a turn started")
    );
    assert_eq!(
        socket
            .compact_if_idle(THREAD, Some("t2"), &|| true)
            .unwrap(),
        Sent::Refused("Codex compacted first")
    );
    assert_eq!(
        socket
            .compact_if_idle(THREAD, Some("t2"), &|| false)
            .unwrap(),
        Sent::Started
    );
    let asked = server.join().unwrap();
    assert_eq!(
        asked
            .iter()
            .filter(|method| *method == "initialize")
            .count(),
        1
    );
    assert!(asked
        .windows(3)
        .any(|calls| calls == ["thread/loaded/list", "thread/read", "thread/turns/list"]));
    assert!(asked
        .windows(2)
        .any(|calls| calls == ["thread/loaded/list", "thread/turns/list"]));
    assert_eq!(
        asked[asked.len() - 3..],
        ["thread/turns/list", "thread/read", "thread/compact/start"]
    );
    assert_eq!(
        asked
            .iter()
            .filter(|m| *m == "thread/compact/start")
            .count(),
        1
    );
}

#[test]
fn no_socket_is_an_error_and_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Socket::open(dir.path()).is_err());
    let control = dir.path().join("app-server-control");
    std::fs::create_dir_all(&control).unwrap();
    std::fs::write(control.join("app-server-control.sock"), "").unwrap();
    assert!(
        Socket::open(dir.path()).is_err(),
        "a plain file is not a socket"
    );
}

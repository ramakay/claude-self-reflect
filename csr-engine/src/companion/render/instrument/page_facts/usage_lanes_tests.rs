//! The data rules of the usage picture: an old number keeps its age and gets no forecast, the pace
//! is the old page's, and the advice is what the load balancer does with the same readings.
use super::*;
use crate::bridge::item::Provider;
use crate::bridge::{routing, schema::Config, store};
use serde_json::json;

const NOW: f64 = 1_792_320_000.;
const HOUR: f64 = 3600.;

fn read(c: &Composition, keep: &Path) -> Lanes {
    super::read(c, keep, super::super::limits::reads(c, keep))
}

/// A home with readings of each plan's week (and the 5 hours of Antigravity's), written the way the
/// panel, the daemon and Claude Code write them.
struct Home {
    dir: tempfile::TempDir,
    claude: Value,
    agy: Vec<Value>,
    agy_at: f64,
}
impl Home {
    fn new() -> Self {
        Home {
            dir: tempfile::tempdir().unwrap(),
            claude: json!({}),
            agy: vec![],
            agy_at: NOW - 120.,
        }
    }
    fn keep(&self) -> &Path {
        self.dir.path()
    }
    /// A line of the shared history.
    fn past(self, kind: &str, used: f64, at: f64, resets: f64) -> Self {
        forecast::record_one(self.keep(), at, kind, used, resets);
        self
    }
    /// Two readings of the week, the last one `age` ago, `left` before its reset.
    fn week(self, kind: &str, used: f64, age: f64, left: f64) -> Self {
        let resets = NOW + left;
        self.past(kind, used / 2., NOW - age - 9. * HOUR, resets)
            .past(kind, used, NOW - age, resets)
    }
    /// This session's own Claude window.
    fn session(mut self, kind: &str, used: f64, left: f64) -> Self {
        self.claude[kind] = json!({"used_percentage": used, "resets_at": NOW + left});
        self
    }
    fn agy(mut self, group: &str, window: &str, used: f64, resets: Option<f64>) -> Self {
        let bucket = json!({"window": window, "left": 1. - used / 100.,
            "resets": resets.map(|left| NOW + left)});
        match self.agy.iter_mut().find(|g| g["name"] == group) {
            Some(g) => g["buckets"].as_array_mut().unwrap().push(bucket),
            None => self.agy.push(json!({"name": group, "buckets": [bucket]})),
        }
        self
    }
    /// The frame as the panel builds it from those files.
    fn frame(&self) -> Composition {
        let keep = self.keep();
        let agy = json!({"at": self.agy_at, "groups": self.agy});
        if !self.agy.is_empty() {
            std::fs::write(keep.join(agy::FILE), agy.to_string()).unwrap();
            crate::companion::vendor_meter::record_agy(keep, &agy);
        }
        // The frame leaves an old report of the Antigravity CLI out (`agy::with`).
        let shown = if NOW - self.agy_at < HOUR && !self.agy.is_empty() {
            agy
        } else {
            Value::Null
        };
        let out = forecast::outlook_with_for(
            keep,
            &self.claude,
            &json!({"agy": shown}),
            NOW,
            Provider::Claude,
        );
        let quota = |code: &str, kind: &str| {
            crate::companion::masthead::quota_slot(code, &self.claude[kind], NOW)
        };
        let mut c = Composition::build(&Value::Null, &json!({"id": "s"}), NOW);
        c.figure = json!({
            "at": NOW - 60.,
            "quotas": [quota("5H", "five_hour"), quota("7D", "seven_day")],
            "outlook": out,
            "vendors": out["vendors"],
            "series": out["series"],
            "agy": shown,
        });
        c
    }
    fn lanes(&self) -> Lanes {
        read(&self.frame(), self.keep())
    }
}
fn lane<'a>(all: &'a Lanes, key: &str) -> &'a Lane {
    let mut every = all.week.iter().chain(&all.hours);
    every
        .find(|l| l.key == key)
        .unwrap_or_else(|| panic!("no lane {key}"))
}
fn clock(left: f64) -> String {
    forecast::clock(NOW + left, NOW)
}
const CLAUDE: &str = "seven_day";
const GEMINI_WEEK: &str = "agy:Gemini Models:weekly";
const AGY_WEEK: &str = "agy:Claude and GPT models:weekly";

#[test]
fn reset_coverage_over_the_next_week() {
    let now = 1_798_307_760.;
    let window = |plan: Plan, used: f64, resets: f64| {
        let mut lane = Lane {
            key: plan.name().into(),
            plan,
            name: plan.name().into(),
            subject: plan.name().into(),
            len: WEEK,
            ..Lane::default()
        };
        fill(
            &mut lane,
            Some(Seen {
                used,
                at: Some(now),
                resets: Some(resets),
                source: Source::History,
            }),
            &[],
            "7D",
            now,
        );
        lane
    };
    let mock = vec![
        window(Plan::Gemini, 55.8, 1_798_323_469.),
        window(Plan::Claude, 72., 1_798_380_000.),
        window(Plan::Antigravity, 87.9, 1_798_353_550.),
        window(Plan::Codex, 22., 1_798_844_075.),
    ];
    let read = |week: Vec<Lane>| {
        headline(&Lanes {
            now,
            week,
            ..Lanes::default()
        })
    };
    assert_eq!(read(mock.clone()).text, "You're fine this week.");
    let codex = &mock[3];
    let c = |at| forecast::clock(at, now);
    let single = read(vec![codex.clone()]);
    assert_eq!(
        single.text,
        format!(
            "At this pace Codex runs out {}, full again {}.",
            c(codex.out.unwrap()),
            c(codex.resets.unwrap())
        )
    );
    assert!(single.warns);
    let mut second = codex.clone();
    second.plan = Plan::Claude;
    second.subject = "Claude".into();
    second.out = codex.out.map(|t| t + HOUR);
    let overlap = read(vec![codex.clone(), second]);
    assert_eq!(
        overlap.text,
        format!(
            "No plan has quota {} to {}.",
            c(codex.out.unwrap() + HOUR),
            c(codex.resets.unwrap())
        )
    );
    assert!(overlap.warns);
    let mut early = mock[0].clone();
    early.state = State::Early;
    early.at_reset = None;
    assert_eq!(
        read(vec![early.clone()]).text,
        "Too early to say when a plan runs out."
    );
    early.state = State::Old;
    assert!(read(vec![early]).text.starts_with("Every reading is old."));
    let mut empty = codex.clone();
    empty.state = State::Empty;
    empty.used = Some(100.);
    empty.low = true;
    empty.out = None;
    assert_eq!(
        read(vec![empty, mock[0].clone()]).text,
        format!(
            "Codex is empty until {}. Gemini has room.",
            c(codex.resets.unwrap())
        )
    );
    // A fast plan can refill, then run out again before the seven-day horizon.
    let mut fast = window(Plan::Claude, 30., now + 2. * HOUR);
    fast.at_reset = Some(130.);
    fast.out = Some(now + 1.4 * HOUR);
    fast.state = State::RunsOut;
    let mut cover = window(Plan::Gemini, 20., now + WEEK - 3. * HOUR);
    cover.out = Some(now + 4. * HOUR);
    cover.state = State::RunsOut;
    cover.at_reset = Some(20. + 80. * (WEEK - 3. * HOUR) / (4. * HOUR));
    let again = read(vec![fast, cover]);
    assert_eq!(
        again.text,
        format!(
            "No plan has quota {} to {}.",
            c(now + 4. * HOUR),
            c(now + WEEK - 3. * HOUR)
        )
    );
}

/// The owner's Sunday: Codex and Gemini run out, Claude reset this morning, Antigravity lasts.
/// The page said "No plan has quota Fri 3:38 am to Sat 2:17 pm." over three full bars.
#[test]
fn a_gap_is_named_only_when_every_plan_is_known_to_have_one() {
    let now = 1_798_403_300.;
    let lane = |plan: Plan, state, used: f64, resets: f64, out: Option<f64>| Lane {
        key: plan.name().into(),
        plan,
        name: plan.name().into(),
        subject: plan.name().into(),
        len: WEEK,
        state,
        used: Some(used),
        at: Some(now),
        resets: Some(resets),
        out,
        at_reset: match state {
            State::RunsOut => Some(used + (100. - used) * (resets - now) / (out.unwrap() - now)),
            State::Lasts => Some(used + 20.),
            _ => None,
        },
        ..Lane::default()
    };
    let c = |at| forecast::clock(at, now);
    let (codex_out, gemini_out) = (now + 48. * HOUR, now + 111. * HOUR);
    let (codex_back, gemini_back) = (1_798_929_224., 1_798_928_269.);
    let runs_out = |plan, used, back, out| lane(plan, State::RunsOut, used, back, Some(out));
    let short = [
        runs_out(Plan::Codex, 31., codex_back, codex_out),
        runs_out(Plan::Gemini, 33., gemini_back, gemini_out),
    ];
    let page = |more: &[Lane], hours: &[Lane]| {
        let all = Lanes {
            now,
            week: short.iter().chain(more).cloned().collect(),
            hours: hours.to_vec(),
            ..Lanes::default()
        };
        (headline(&all), coverage(&all).map(|(_, gaps)| gaps))
    };
    let gap = format!("No plan has quota {} to {}.", c(gemini_out), c(gemini_back));
    assert_eq!(page(&[], &[]).0.text, gap);

    // Claude has no pace yet, or its reading is old: the two that run out are named, no more.
    let named = format!(
        "At this pace Codex runs out {}, Gemini {}.",
        c(codex_out),
        c(gemini_out)
    );
    for state in [State::Early, State::Old, State::Anew] {
        let claude = lane(Plan::Claude, state, 2., 1_798_984_800., None);
        let (head, gaps) = page(&[claude], &[]);
        assert_eq!(head.text, named, "{state:?}");
        assert_eq!((head.warns, gaps), (false, None), "{state:?}");
    }
    // A plan that cannot be used covers nothing.
    for state in [State::Never, State::SignedOut] {
        let away = lane(Plan::Claude, state, 2., 1_798_984_800., None);
        assert_eq!(page(&[away], &[]).0.text, gap, "{state:?}");
    }

    // Antigravity lasts. What its 5-hour limit says, or said in November, closes no week.
    let lasts = lane(Plan::Antigravity, State::Lasts, 27., 1_798_961_218., None);
    let five = |state, resets: f64, out| Lane {
        len: FIVE_HOURS,
        ..lane(Plan::Antigravity, state, 14., resets, out)
    };
    for state in [State::Early, State::Old, State::Anew, State::Lasts] {
        let hour = five(state, now + 2. * HOUR, None);
        let (head, gaps) = page(std::slice::from_ref(&lasts), &[hour]);
        assert_eq!(head.text, "You're fine this week.", "{state:?}");
        assert_eq!(gaps, Some(vec![]), "{state:?}");
    }
    // One that runs out closes the plan until its own reset, not once in every five hours.
    let hour = five(State::RunsOut, now + 2. * HOUR, Some(now + HOUR));
    let all = Lanes {
        now,
        week: vec![lasts.clone()],
        hours: vec![hour],
        ..Lanes::default()
    };
    let gaps = coverage(&all).unwrap().1;
    assert_eq!(gaps, vec![(now + HOUR, now + 2. * HOUR)]);

    // An empty plan has quota again from its reset, so the gap ends there.
    let empty = lane(Plan::Claude, State::Empty, 100., now + 120. * HOUR, None);
    let gaps = page(&[empty], &[]).1.unwrap();
    assert_eq!(gaps, vec![(gemini_out, now + 120. * HOUR)]);
}

/// The four weeks: Claude and Gemini calm, Codex and Antigravity's Claude as given.
fn four(codex: f64, claude_agy: f64) -> Home {
    Home::new()
        .session(CLAUDE, 40., 43. * HOUR)
        .week(CLAUDE, 40., 60., 43. * HOUR)
        .week(CODEX_KIND, codex, 240., 102. * HOUR)
        .agy(AGY_GEMINI, "5h", 4., Some(2.8 * HOUR))
        .agy(AGY_GEMINI, "weekly", 27., Some(28. * HOUR))
        .agy(AGY_CLAUDE, "5h", 0., None)
        .agy(AGY_CLAUDE, "weekly", claude_agy, Some(36. * HOUR))
}

#[test]
fn an_old_reading_keeps_its_number_and_gets_no_forecast_and_no_work() {
    // The owner's morning: Codex was read at 9:11, 75% used, and it is 10:21.
    let all = Home::new()
        .session(CLAUDE, 40., 43. * HOUR)
        .week(CODEX_KIND, 75., 70. * 60., 102. * HOUR)
        .lanes();
    let codex = lane(&all, CODEX_KIND);
    assert_eq!((codex.state, codex.used), (State::Old, Some(75.)));
    assert_eq!(codex.age, "1h 10m ago");
    assert_eq!((codex.out, codex.at_reset), (None, None));
    assert_eq!(
        codex.said,
        format!("Too old for a forecast. Starts anew {}", clock(102. * HOUR))
    );
    // One idle plan takes nothing from the others, and nobody is sent to it.
    let claude = lane(&all, CLAUDE);
    assert_eq!((claude.state, claude.used), (State::Lasts, Some(40.)));
    assert!(
        !all.headline.text.contains("Codex"),
        "{}",
        all.headline.text
    );
    assert!(!all.headline.text.starts_with("All plans"));
    assert_eq!(all.advice.short, "Big jobs: Claude.");
}

#[test]
fn a_reading_under_an_hour_says_its_age_and_keeps_its_forecast() {
    let all = Home::new()
        .week(CODEX_KIND, 40., 25. * 60., 102. * HOUR)
        .lanes();
    let codex = lane(&all, CODEX_KIND);
    assert_eq!((codex.used, &*codex.age), (Some(40.), "25 min ago"));
    assert_eq!(codex.state, State::RunsOut);
    // A reading of now needs no age.
    let all = Home::new().week(CODEX_KIND, 40., 240., 102. * HOUR).lanes();
    assert_eq!(lane(&all, CODEX_KIND).age, "");
}

#[test]
fn a_session_with_no_windows_shows_the_shared_number_and_says_so() {
    // "plan 60" and Weekly "?" at once: another session wrote the week, this one has none.
    let all = Home::new().week(CLAUDE, 40., 180., 43. * HOUR).lanes();
    let claude = lane(&all, CLAUDE);
    assert_eq!((claude.used, claude.state), (Some(40.), State::Lasts));
    assert!(claude.shared);
    assert_eq!(claude.age, "3 min ago, from the shared history");
    assert_eq!(
        capacity::read(None, tempfile::tempdir().unwrap().path(), NOW)
            .plan
            .left,
        None
    );
}

#[test]
fn a_window_that_started_anew_has_no_number_and_one_never_read_says_so() {
    let all = Home::new()
        .week(CODEX_KIND, 90., 30. * HOUR, -2. * HOUR)
        .lanes();
    let codex = lane(&all, CODEX_KIND);
    assert_eq!((codex.state, codex.used), (State::Anew, None));
    assert_eq!(
        codex.said,
        format!("Started anew {}, not read since", clock(-2. * HOUR))
    );
    assert_eq!(lane(&all, CLAUDE).said, "No reading yet");
    assert_eq!(
        all.headline.text,
        "Your plans started anew and were not read since."
    );
    // The Antigravity CLI's own report of a bucket that is over is not a 0 either.
    let mut home = Home::new().agy(AGY_GEMINI, "weekly", 90., Some(-60.));
    home.agy_at = NOW - 600.;
    assert_eq!(lane(&home.lanes(), GEMINI_WEEK).state, State::Anew);

    let none = Home::new().lanes();
    assert_eq!(none.week.len(), 4);
    assert_eq!(none.hours.len(), 3);
    let mut every = none.week.iter().chain(&none.hours);
    assert!(every.all(|l| l.said == "No reading yet"));
    assert_eq!(none.headline.text, "No plan was read yet.");
    assert_eq!(none.advice.short, "No advice without a fresh reading.");
    assert!(none.advice.rows.is_empty());
}

#[test]
fn the_pace_is_the_old_forecasts() {
    let home = four(75., 88.);
    let (frame, all) = (home.frame(), home.lanes());
    let old = &frame.figure["outlook"];
    let mut seen = 0;
    for (code, key) in [
        ("CX", CODEX_KIND),
        ("AGY-GEMINI-7D", GEMINI_WEEK),
        ("AGY-CLAUDE/GPT-7D", AGY_WEEK),
        ("AGY-GEMINI-5H", "agy:Gemini Models:5h"),
    ] {
        let was = array(&old["vendors"]).iter().find(|v| v["code"] == code);
        let was = was.unwrap_or_else(|| panic!("no {code}"));
        let now = lane(&all, key);
        assert_eq!(now.at_reset, was["at_reset"].as_f64(), "{code}");
        assert_eq!(now.out, was["runs_out"].as_f64(), "{code}");
        assert_eq!(now.used, was["used"].as_f64(), "{code}");
        seen += usize::from(now.out.is_some());
    }
    assert_eq!(seen, 2, "Codex and Antigravity's Claude run out");
    let week = array(&old["windows"]).iter().find(|w| w["code"] == "7D");
    assert_eq!(
        lane(&all, CLAUDE).at_reset.map(f64::round),
        week.unwrap()["tick"].as_f64()
    );
}

#[test]
fn the_headline_names_two_plans_at_most_and_an_empty_one_first() {
    let all = four(75., 88.).lanes();
    assert_eq!(all.headline.text, "You're fine this week.");
    // On course to run out is not low now.
    assert!(!all.headline.warns);
    let all = four(100., 20.).lanes();
    assert!(all.headline.warns);
    assert_eq!(
        all.headline.text,
        format!(
            "Codex is empty until {}. Gemini has room.",
            clock(102. * HOUR)
        )
    );
    let codex = lane(&all, CODEX_KIND);
    assert_eq!(codex.state, State::Empty);
    assert_eq!(codex.said, format!("Empty until {}", clock(102. * HOUR)));
    // One is empty, one runs out: both are whole sentences.
    let all = four(100., 88.).lanes();
    assert!(all.headline.text.contains(". Antigravity runs out "));
    assert!(all.headline.shorter[0].contains(". Antigravity runs out "));
    assert_eq!(
        all.headline.shorter[1],
        format!("Codex is empty until {}.", clock(102. * HOUR))
    );
    // Nothing warns. A 5-hour window that has not begun has no reset, and takes no word away.
    let all = Home::new()
        .session(CLAUDE, 40., 43. * HOUR)
        .week(CODEX_KIND, 20., 240., 102. * HOUR)
        .agy(AGY_GEMINI, "weekly", 27., Some(28. * HOUR))
        .agy(AGY_CLAUDE, "weekly", 20., Some(36. * HOUR))
        .lanes();
    assert_eq!(all.headline.text, "You're fine this week.");
    assert!(!all.headline.warns);
}

#[test]
fn a_models_own_limit_is_a_lane_under_claude() {
    let home = Home::new().session(CLAUDE, 40., 43. * HOUR);
    let keep = home.keep();
    let read = |at: f64| {
        json!({"at": at, "scoped": [{"model": "Fable", "used": 5., "resets": NOW + 43. * HOUR,
            "of_week": 3., "allowance": 50.}]})
        .to_string()
    };
    std::fs::write(keep.join(claude_quota::FILE), read(NOW - 60.)).unwrap();
    // Off until the person turns the fetch on.
    assert!(home.lanes().week.iter().all(|l| l.name != "Fable"));
    std::fs::write(keep.join(claude_quota::SWITCH), r#"{"on": true}"#).unwrap();
    home_changed();
    let all = home.lanes();
    assert_eq!(
        (&*all.week[0].name, &*all.week[1].name),
        ("Claude", "Fable")
    );
    assert_eq!(
        (all.week[1].used, all.week[1].state),
        (Some(5.), State::Lasts)
    );
    std::fs::write(keep.join(claude_quota::FILE), read(NOW - 3. * HOUR)).unwrap();
    home_changed();
    let all = home.lanes();
    assert_eq!(
        (all.week[1].used, all.week[1].state),
        (Some(5.), State::Old)
    );
    assert_eq!(all.week[1].age, "3h 00m ago");
}
/// A minute passed: the small files are read again.
fn home_changed() {
    KEPT.with(|k| *k.borrow_mut() = None);
}

/// The lanes of a bridge.toml, one for each vendor's meter, with the owner's floors.
const BRIDGE: &str = r#"
schema = 1
[defaults]
timezone = "Etc/UTC"
watch_poll_secs = 30
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 9
[gates.claude]
kind = "reading"
group = "Claude"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600
[gates.codex]
kind = "reading"
group = "Codex"
window = "weekly"
min_left_pct = 10
max_age_secs = 3600
[gates.gemini]
kind = "reading"
group = "Gemini Models"
window = "weekly"
min_left_pct = 25
max_age_secs = 3600
[gates.other]
kind = "reading"
group = "Claude and GPT models"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600
"#;
fn lane_of(name: &str, provider: &str, gate: &str) -> String {
    let model = match name {
        "sol" => "gpt-6-sol",
        "neon" => "gemini-4-neon-high",
        _ => "claude-sonnet-5-5",
    };
    format!(
        "[lanes.{name}]\nprovider = \"{provider}\"\njob = \"builder\"\nbinary = \"/usr/bin/true\"\n\
         model = \"{model}\"\ngates = [\"{gate}\"]\nkit = \"k\"\nmax_live = 3\n"
    )
}

#[test]
fn the_advice_is_what_the_load_balancer_does_with_the_same_readings() {
    let toml = [
        BRIDGE.to_owned(),
        lane_of("claude", "claude", "claude"),
        lane_of("sol", "codex", "codex"),
        lane_of("neon", "agy", "gemini"),
        lane_of("opus", "agy", "other"),
    ]
    .concat();
    let cfg: Config = toml::from_str(&toml).unwrap();
    let plans = [
        (Plan::Claude, "claude"),
        (Plan::Codex, "sol"),
        (Plan::Gemini, "neon"),
        (Plan::Antigravity, "opus"),
    ];
    let steps = [8., 40., 72., 80., 88., 96.];
    let (mut shut_seen, mut big_seen) = (0, 0);
    for (n, claude) in steps.into_iter().enumerate() {
        for (m, codex) in steps.into_iter().enumerate() {
            let (gemini, other) = (steps[(n + m) % 6], steps[(n * 2 + m + 1) % 6]);
            let home = Home::new()
                .session(CLAUDE, claude, 20. * HOUR)
                .week(CLAUDE, claude, 60., 20. * HOUR)
                .week(CODEX_KIND, codex, 60., 20. * HOUR)
                .agy(AGY_GEMINI, "weekly", gemini, Some(20. * HOUR))
                .agy(AGY_CLAUDE, "weekly", other, Some(20. * HOUR));
            std::fs::write(home.keep().join("bridge.toml"), &toml).unwrap();
            std::fs::write(
                home.keep().join("bridge.json"),
                r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
            )
            .unwrap();
            drop(store::BridgeStore::open(&store::default_path(home.keep())).unwrap());
            let (frame, all) = (home.frame(), home.lanes());
            let case = format!("{claude} {codex} {gemini} {other}: {:?}", all.advice);
            let row = |title: &str| {
                let found = all.advice.rows.iter().find(|r| r.0 == title);
                found.map(|r| r.1.clone()).unwrap_or_default()
            };
            // The gates: a lane that is refused for its quota is "Not now", and no other is.
            // The Bridge gets Codex's week from its session records, as the frame does.
            let codex_week =
                json!({"at": NOW - 60., "percent": codex, "resets_at": NOW + 20. * HOUR});
            let routes = routing::load(home.keep(), &cfg, "r", "s", &[], Some(&codex_week), NOW)
                .expect("the room");
            let capacity = capacity::read(None, home.keep(), NOW);
            for (plan, lane) in plans {
                let choice = routes
                    .choices
                    .iter()
                    .find(|c| c.lane.as_deref() == Some(lane));
                let refused = choice.unwrap().reason.as_deref();
                let refused = refused.is_some_and(|r| r.starts_with("quota"));
                let named = |title: &str| {
                    let list = row(title);
                    list.split(", ")
                        .map(|n| n.trim_start_matches("then "))
                        .any(|n| n == plan.name())
                };
                assert_eq!(named("Not now"), refused, "{lane} {case}");
                assert_eq!(floor(&capacity, plan).has_room(), Some(!refused), "{case}");
                if refused {
                    assert!(!named("Big jobs") && !named("Normal work"), "{lane} {case}");
                    assert!(!named("Small jobs"), "{lane} {case}");
                    shut_seen += 1;
                }
            }
            // The direction: big jobs go first where the load balancer sends them.
            let head = &frame.figure["outlook"]["head"];
            let said = head["direction"].as_str().unwrap();
            let first = row("Big jobs");
            let first = first.split(", then ").next().unwrap_or_default();
            let sent = [
                ("Send big jobs to agy (Gemini ", Plan::Gemini),
                ("Send big jobs to agy (Claude/GPT ", Plan::Antigravity),
                ("Send big jobs to Claude ", Plan::Claude),
                ("Send big jobs to Codex ", Plan::Codex),
                ("agy is near its limit. Send work to Claude ", Plan::Claude),
                ("agy is near its limit. Send work to Codex ", Plan::Codex),
                (
                    "agy runs out at this pace. Send work to Claude ",
                    Plan::Claude,
                ),
                (
                    "agy runs out at this pace. Send work to Codex ",
                    Plan::Codex,
                ),
            ];
            let sent = sent.iter().find(|(words, _)| said.starts_with(words));
            if let Some((_, plan)) =
                sent.filter(|(_, p)| floor(&capacity, *p).has_room() == Some(true))
            {
                assert_eq!(first, plan.name(), "{case}");
                big_seen += 1;
            }
            if said.starts_with("Every plan is near its limit") {
                assert!(
                    row("Big jobs").is_empty() || row("Big jobs") == "None lasts for them",
                    "{case}"
                );
            }
        }
    }
    assert!(shut_seen > 20 && big_seen > 10, "{shut_seen} {big_seen}");
}

fn row<'a>(all: &'a Lanes, title: &str) -> Option<&'a (&'static str, String, String)> {
    all.advice.rows.iter().find(|r| r.0 == title)
}

#[test]
fn a_plan_that_runs_out_takes_small_jobs_until_then() {
    let all = four(75., 20.).lanes();
    let out = forecast::clock(lane(&all, CODEX_KIND).out.unwrap(), NOW);
    let small = row(&all, "Small jobs").unwrap();
    assert_eq!(small.1, "Codex");
    assert_eq!(small.2, format!("Runs out about {out}"));
    assert_eq!(all.advice.short, "Big jobs: Gemini, then Antigravity.");
}

/// This session's two Claude windows, each `(used, left to the reset)`, beside a calm Gemini.
fn claude(five: (f64, f64), week: (f64, f64)) -> Home {
    Home::new()
        .session("five_hour", five.0, five.1)
        .session(CLAUDE, week.0, week.1)
        .past("five_hour", five.0, NOW - 60., NOW + five.1)
        .past(CLAUDE, week.0, NOW - 60., NOW + week.1)
        .agy(AGY_GEMINI, "weekly", 27., Some(28. * HOUR))
}

#[test]
fn the_window_that_bites_first_is_the_headline_whatever_its_length() {
    // The audit's case: 93% of 5 hours and 97% of the week, and the week is far from its reset.
    let all = claude((93., 0.6 * HOUR), (97., 94. * HOUR)).lanes();
    let five = lane(&all, "five_hour");
    let week = lane(&all, CLAUDE);
    let out = |l: &Lane| forecast::clock(l.out.unwrap(), NOW);
    assert!(five.out < week.out, "{five:?}");
    assert_eq!(
        all.headline.text,
        format!(
            "At this pace Claude's 5-hour limit runs out {}, its week {}.",
            out(five),
            out(week)
        )
    );
    for l in [five, week] {
        assert!(l.low && l.warns(), "{l:?}");
        assert!(l.said.starts_with("Almost gone. Runs out about "), "{l:?}");
    }
    assert_eq!(all.advice.short, "Big jobs: Gemini.");
    assert_eq!(row(&all, "Not now").unwrap().1, "Claude");
}

#[test]
fn a_plan_without_a_reading_keeps_its_lane_and_takes_no_work() {
    let all = claude((93., 0.6 * HOUR), (97., 94. * HOUR)).lanes();
    let names: Vec<&str> = all.week.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Claude", "Codex", "Gemini", "Antigravity"]);
    assert_eq!(all.hours.len(), 3);
    assert!(lane(&all, CODEX_KIND).said.starts_with("No reading"));
    for (title, agents, _) in &all.advice.rows {
        assert!(!agents.contains("Codex"), "{title}: {agents}");
        assert!(*title == "Not now" || agents != "Claude", "{title}");
    }
    assert_eq!(row(&all, "Normal work").unwrap().1, "The same plans");
}

#[test]
fn nothing_of_the_picture_moves_for_five_minutes_until_something_is_read() {
    let home = four(75., 88.);
    let mut frame = home.frame();
    let first = read(&frame, home.keep());
    assert_eq!(first.now, NOW);
    for later in [37., 61., 180., 299.] {
        frame.now = NOW + later;
        assert_eq!(read(&frame, home.keep()), first, "{later} s");
    }
    frame.now = NOW + 301.;
    assert_eq!(read(&frame, home.keep()).now, NOW + 300.);
    // A reading that comes in between, or a window that starts anew, is not held back.
    let read_at = |at: f64, resets: f64| Read {
        at: Some(NOW + at),
        resets: Some(NOW + resets),
        ..Read::default()
    };
    let at = |now: f64, reads: &[Read]| moment(NOW + now, reads) - NOW;
    assert_eq!(at(170., &[read_at(-90., 9e4)]), 0.);
    assert_eq!(at(170., &[read_at(-90., 9e4), read_at(70., 9e4)]), 120.);
    assert_eq!(at(170., &[read_at(-90., 100.)]), 120.);
    assert_eq!(at(170., &[read_at(130., 9e4)]), 0.);
    assert_eq!(at(181., &[read_at(130., 9e4)]), 180.);
}

#[test]
fn quiet_refreshes_reuse_forecasts_but_keep_new_readings_and_clocks_live() {
    let home = four(75., 88.);
    let mut frame = home.frame();
    let first = read(&frame, home.keep());
    let builds = PLAN_BUILDS.get();
    let forecasts = forecast::OUTLOOK_BUILDS.get();
    // Another full data refresh at the same minute gives the same forecast.
    let repeated = home.frame();
    assert_eq!(repeated.figure["outlook"], frame.figure["outlook"]);
    assert_eq!(forecast::OUTLOOK_BUILDS.get(), forecasts);
    for later in [17., 31., 61., 180., 299.] {
        frame.now = NOW + later;
        assert_eq!(read(&frame, home.keep()), first);
    }
    assert_eq!(PLAN_BUILDS.get(), builds);

    // The context is current even when the lane clock has not ticked.
    frame.figure["ctx"]["tokens"] = json!(123_000.);
    assert_eq!(read(&frame, home.keep()).context, "123k tokens");
    // A new history line is used on the very next frame, within the same lane clock.
    forecast::record_one(home.keep(), NOW - 30., CODEX_KIND, 99., NOW + 102. * HOUR);
    let next = read(&frame, home.keep());
    assert_eq!(lane(&next, CODEX_KIND).used, Some(99.));
    assert_eq!(PLAN_BUILDS.get(), builds + 1);
    let changed = home.frame();
    assert_ne!(changed.figure["outlook"], repeated.figure["outlook"]);
    assert_eq!(forecast::OUTLOOK_BUILDS.get(), forecasts + 1);

    // The next five-minute step is still computed, even when the files have not changed.
    frame.now = NOW + 301.;
    assert_eq!(read(&frame, home.keep()).now, NOW + 300.);
    assert_eq!(PLAN_BUILDS.get(), builds + 2);
}

#[test]
fn a_signed_out_gemini_says_so_and_takes_no_work() {
    let home = four(20., 20.);
    let mut frame = home.frame();
    // Without the field it is signed in, and takes the big jobs.
    let all = read(&frame, home.keep());
    assert_eq!(lane(&all, GEMINI_WEEK).state, State::Lasts);
    assert!(all.advice.short.starts_with("Big jobs: Gemini"));

    frame.figure["agy_login"] = json!(["signed out", "run agy to sign in"]);
    let all = read(&frame, home.keep());
    let gemini = lane(&all, GEMINI_WEEK);
    assert_eq!(gemini.state, State::SignedOut);
    assert_eq!(
        gemini.said,
        format!(
            "Signed out. Starts anew {} · run agy to sign in",
            clock(28. * HOUR)
        )
    );
    let five = lane(&all, "agy:Gemini Models:5h");
    assert_eq!(
        five.said,
        format!(
            "Signed out. Starts anew {} · run agy to sign in",
            clock(2.8 * HOUR)
        )
    );
    assert_eq!(lane(&all, "agy:Gemini Models:5h").state, State::SignedOut);
    for (title, agents, _) in &all.advice.rows {
        assert!(
            *title == "Signed out" || !agents.contains("Gemini"),
            "{title}: {agents}"
        );
    }
    let row = row(&all, "Signed out").unwrap();
    assert_eq!(row.1, "Gemini, Antigravity");
    assert_eq!(row.2, "Run agy to sign in");

    // Signed out and never read: the same words, not "No reading".
    let none = Home::new();
    let mut frame = none.frame();
    frame.figure["agy_login"] = json!(["signed out", "run agy to sign in"]);
    let all = read(&frame, none.keep());
    assert!(lane(&all, GEMINI_WEEK).said.starts_with("Signed out"));
    assert_eq!(lane(&all, CODEX_KIND).said, "No reading yet");
}

#[test]
fn a_five_hour_limit_almost_gone_warns_over_a_healthy_week() {
    let all = claude((93., 0.6 * HOUR), (30., 43. * HOUR)).lanes();
    let five = lane(&all, "five_hour");
    assert_eq!(
        all.headline.text,
        format!(
            "At this pace Claude's 5-hour limit runs out {}, resets {}. Gemini has room.",
            forecast::clock(five.out.unwrap(), NOW),
            clock(0.6 * HOUR)
        )
    );
    assert!(!lane(&all, CLAUDE).warns());
    // Nobody is sent to it, though its week has room.
    assert_eq!(all.advice.short, "Big jobs: Gemini.");
    let shut = row(&all, "Not now").unwrap();
    assert_eq!(shut.1, "Claude");
    assert_eq!(
        shut.2,
        format!("5-hour limit, 7% left, full again {}", clock(0.6 * HOUR))
    );
}

#[test]
fn a_week_almost_gone_warns_over_five_healthy_hours_and_two_low_plans_are_both_named() {
    // It lasts, at this pace: 91% with an hour to go. It is still not like a healthy one.
    let all = claude((8., 2.5 * HOUR), (91., HOUR)).lanes();
    let week = lane(&all, CLAUDE);
    assert_eq!((week.state, week.low), (State::Lasts, true));
    assert_eq!(
        week.said,
        format!("Almost gone. Starts anew {}", clock(HOUR))
    );
    assert_eq!(
        all.headline.text,
        format!(
            "Claude is almost gone, 9% left, resets {}. Gemini has room.",
            clock(HOUR)
        )
    );
    assert_eq!(
        row(&all, "Not now").unwrap().2,
        format!("9% left, full again {}", clock(HOUR))
    );

    let two = claude((93., 0.6 * HOUR), (30., 43. * HOUR))
        .week(CODEX_KIND, 95., 60., 102. * HOUR)
        .lanes();
    let text = &two.headline.text;
    assert!(
        text.starts_with("At this pace Claude's 5-hour limit runs out "),
        "{text}"
    );
    assert!(text.contains(", Codex "), "{text}");
    assert_eq!(row(&two, "Not now").unwrap().1, "Claude, Codex");
    assert_eq!(two.advice.short, "Big jobs: Gemini.");
}

#[test]
fn no_words_of_ours_reach_a_person() {
    for all in [
        four(75., 88.).lanes(),
        four(100., 96.).lanes(),
        Home::new().lanes(),
        Home::new()
            .week(CODEX_KIND, 75., 5. * HOUR, 102. * HOUR)
            .lanes(),
    ] {
        let mut said = vec![all.headline.text.clone(), all.advice.short.clone()];
        for (a, b, c) in &all.advice.rows {
            said.extend([(*a).to_owned(), b.clone(), c.clone()]);
        }
        for l in all.week.iter().chain(&all.hours) {
            said.extend([l.name.clone(), l.said.clone(), l.age.clone()]);
            said.extend(l.facts.clone());
        }
        for line in said {
            for bad in [
                "?", "\u{2014}", "agy", "agyC", "wk", "Cx", "7D", "5H", "*", "NaN",
            ] {
                assert!(!line.contains(bad), "{bad:?} in {line:?}");
            }
        }
    }
}

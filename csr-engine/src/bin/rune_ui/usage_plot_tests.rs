//! What a person reads of their plans on Home and on Usage, in the states that lied before. Each
//! case runs in a process of its own, on a scratch home, for the pane reads its settings once.
use super::*;
use crate::native_cases::pane_home::{args, state_home, write_json, NOW};
use csr_engine::companion::render::kitty;
use rune::{Env, Runtime};
use serde_json::{json, Value};

const HOUR: f64 = 3600.;
/// The view's width and height at the owner's cell: 38x30, 35x30 and 30x40.
const SIZES: [(usize, usize); 3] = [(38, 30), (35, 30), (30, 40)];

fn alone(name: &str, looks: &[&str], case: impl FnOnce()) {
    if env::var_os("CSR_USAGE_CASE").is_some() {
        return case();
    }
    let here = module_path!().split_once("::").unwrap().1;
    for look in looks {
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &format!("{here}::{name}"), "--nocapture"])
            .env("CSR_USAGE_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_RENDERER", "rune-v3-test")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_AGY_BIN", "/usr/bin/false")
            .env("BROWSER", "/usr/bin/false")
            .env("HERDR_BIN_PATH", "/usr/bin/false")
            .env_remove("CSR_NO_AGY")
            .env_remove("HERDR_PANE_ID")
            .env_remove("CSR_RUNE_FLOW")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{look}: {said} {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// The readings of a home: `(kind, percent used, age, left to the reset)`.
type Past<'a> = &'a [(&'a str, f64, f64, f64)];
const CODEX: &str = "codex:weekly";
const GEMINI: &str = "agy:Gemini Models:weekly";
const OTHER: &str = "agy:Claude and GPT models:weekly";
struct Panel {
    _dir: tempfile::TempDir,
    rt: Runtime<State>,
    size: (f32, f32),
}
impl Panel {
    /// `claude` is this session's 5 hours and week, read half a minute ago.
    fn new(claude: Option<(f64, f64)>, past: Past, size: (usize, usize)) -> Self {
        Self::beside("sess-now", claude, past, size)
    }
    /// The same readings beside another agent's session.
    fn beside(
        sid: &str,
        claude: Option<(f64, f64)>,
        past: Past,
        (cols, rows): (usize, usize),
    ) -> Self {
        Self::at(sid, claude, past, (cols, rows), NOW, None)
    }
    fn at(
        sid: &str,
        claude: Option<(f64, f64)>,
        past: Past,
        (cols, rows): (usize, usize),
        now: f64,
        mock_case: Option<&str>,
    ) -> Self {
        let mock = mock_case.is_some();
        if mock {
            crate::native_cases::pane_home::utc();
            env::set_var("TZ", "America/Los_Angeles");
        }
        let (dir, paths) = match mock_case {
            Some(case) if case != "off" => {
                let room = crate::theme::room_export::room(if case == "other" {
                    "crewpeer"
                } else {
                    "one"
                });
                let session = room.paths.home.join(".claude/sessions/sess-now.json");
                let mut data: Value =
                    serde_json::from_slice(&std::fs::read(&session).unwrap()).unwrap();
                data["name"] = json!("Release 10.1.6");
                write_json(&session, &data);
                (room.home, room.paths)
            }
            _ => state_home("02-running"),
        };
        if mock {
            // The owner's configured floors from the usage-lanes routing fixture.
            std::fs::write(
                paths.keep.join("bridge.toml"),
                r#"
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
"#,
            )
            .unwrap();
            write_json(
                &paths.keep.join("agy-usage.json"),
                &json!({"at": now - 30., "groups": [
                {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.442, "resets": 1798323469.}, {"window": "5h", "left": 0.78, "resets": 1798308846.}]},
                    {"name": "Claude and GPT models", "buckets": [{"window": "weekly", "left": 0.121, "resets": 1798353550.}]}
                ]}),
            );
        }
        let iso = |at: f64| {
            chrono::DateTime::from_timestamp(at as i64, 0)
                .unwrap()
                .to_rfc3339()
        };
        let limits = if mock {
            json!([{"kind": "seven_day", "percentUsed": 72., "resetsAt": iso(1_798_380_000.)}])
        } else {
            claude.map_or(json!([]), |(five, week)| {
                json!([
                    {"kind": "five_hour", "percentUsed": five, "resetsAt": iso(now + 3. * HOUR)},
                    {"kind": "seven_day", "percentUsed": week, "resetsAt": iso(now + 60. * HOUR)},
                ])
            })
        };
        // The fixture's Codex has a reading of its own.
        let _ = std::fs::remove_dir_all(dir.path().join(".codex"));
        let folder = paths.keep.join("usage");
        for old in std::fs::read_dir(&folder).unwrap().flatten() {
            std::fs::remove_file(old.path()).unwrap();
        }
        write_json(
            &folder.join("sess-now.json"),
            &json!({"at": now - 30., "context": {"tokens": 192_000, "window": 1_000_000},
                "rateLimits": limits}),
        );
        let lines = past.iter().flat_map(|(kind, used, age, left)| {
            [(used / 2., now - age - 8. * HOUR), (*used, now - age)].map(|(used, at)| {
                json!({"at": at, "kind": kind, "used": used, "resets": now + left}).to_string()
                    + "\n"
            })
        });
        let lines: String = lines.collect();
        std::fs::write(paths.keep.join("usage-history.jsonl"), lines).unwrap();
        let mut args = args("main", sid, rows, cols);
        (args.cols, args.rows) = (cols, rows);
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(now));
        let size = (cols as f32 * 13., rows as f32 * 29.);
        let rt = if mock {
            let (fonts, families) = super::super::super::letters::faces();
            rune::AppSpec {
                fonts,
                families,
                ..rune::AppSpec::without_init("Self-Reflect", size, crate::view)
            }
            .with_state(state)
            .headless_runtime(size, Env::new(true, 2.))
        } else {
            Runtime::new(state, crate::view, size, Env::new(true, 1.))
        };
        let mut panel = Self {
            _dir: dir,
            rt,
            size,
        };
        panel.rest();
        panel
    }
    fn rest(&mut self) {
        for _ in 0..96 {
            self.rt.frame(0.016);
        }
    }
    fn usage(&mut self) {
        self.rt.update(|s, _| s.navigate(4, "v"));
        self.rest();
        assert_eq!(self.rt.state.active(), 4);
    }
    fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let all = self.rt.elements();
        let found = all
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key));
        found.map(|e| e.rect)
    }
    fn press(&mut self, key: &str) {
        let [x, y, w, h] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        self.rt.pointer_down(x + w / 2., y + h / 2.);
        self.rt.frame(0.016);
        self.rt.pointer_up(x + w / 2., y + h / 2.);
        self.rest();
    }
    /// Every word on the page, as it is drawn and as it is spoken.
    fn words(&self) -> Vec<String> {
        let all = self.rt.elements();
        all.iter()
            .filter(|e| !e.exiting)
            .flat_map(|e| [e.text.as_deref(), e.label.as_deref()])
            .flatten()
            .map(str::to_owned)
            .collect()
    }
    fn says(&self, line: &str) -> bool {
        self.words().iter().any(|w| w.contains(line))
    }
    /// The words that stand inside the element.
    fn inside(&self, key: &str) -> Vec<(String, [f32; 4])> {
        let [x, y, w, h] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        let all = self.rt.elements();
        let mine = all.iter().filter(|e| {
            let [a, b, _, _] = e.rect;
            !e.exiting && a >= x - 1. && a <= x + w && b >= y - 1. && b <= y + h
        });
        mine.filter_map(|e| Some((e.text.as_deref()?.to_owned(), e.rect)))
            .collect()
    }
}

fn home_limit(panel: &Panel) -> f32 {
    let all = &panel.rt.state.pane.edition.facts.lanes;
    let warning_rows = urgent(all).len();
    192. + 13. * (all.week.len().saturating_sub(4) + warning_rows) as f32
}
/// Two plans run out, two last.
const BUSY: Past = &[
    (CODEX, 75., 240., 102. * HOUR),
    (GEMINI, 27., 600., 28. * HOUR),
    (OTHER, 88., 600., 36. * HOUR),
];

#[test]
fn a_fresh_claude_reading_alone_shows_its_two_figures_and_no_question_mark() {
    let name = "a_fresh_claude_reading_alone_shows_its_two_figures_and_no_question_mark";
    alone(name, &["sage", "moss"], || {
        let mut panel = Panel::new(Some((9., 52.)), &[], SIZES[0]);
        assert!(panel.says("52%"), "Home: {:?}", panel.words());
        panel.usage();
        let words = panel.words();
        for figure in ["9%", "52%"] {
            assert!(words.iter().any(|w| w == figure), "{figure}: {words:?}");
        }
        for vendor in ["Codex", "Gemini"] {
            let said = words
                .iter()
                .any(|w| w.starts_with(vendor) && w.contains("No reading") && !w.contains('%'));
            assert!(said, "{vendor}: {words:?}");
        }
        assert!(!words.iter().any(|w| w.trim() == "?" || w.trim() == "—"));
    });
}

#[test]
fn what_runs_out_and_when_is_on_home_and_opens_usage() {
    let name = "what_runs_out_and_when_is_on_home_and_opens_usage";
    alone(name, &["sage"], || {
        for size in SIZES {
            let mut panel = Panel::new(Some((9., 52.)), BUSY, size);
            assert!(
                panel.says("You're fine this week."),
                "Home: {:?}",
                panel.words()
            );
            let card = panel.rect("open-4").unwrap();
            // On the first screen, over the bar, and at most six rows high.
            assert!(card[1] + card[3] < panel.size.1 - 70., "{card:?}");
            assert!(card[3] <= home_limit(&panel) + 0.5, "{card:?}");
            panel.usage();
            assert!(
                panel.says("You're fine this week."),
                "Usage: {:?}",
                panel.words()
            );
            assert!(
                panel.says("Codex. 75%. Runs out about"),
                "Usage: {:?}",
                panel.words()
            );
            let answer = panel.rect("usage-plot").unwrap();
            assert!(answer[1] < panel.size.1 / 2., "{answer:?}");
        }
    });
}

#[test]
fn a_five_hour_limit_almost_gone_is_on_home_and_on_usage_in_words() {
    let name = "a_five_hour_limit_almost_gone_is_on_home_and_on_usage_in_words";
    alone(name, &["sage", "moss"], || {
        for size in SIZES {
            // 93% of the 5 hours, 97% of the week; then a healthy week.
            for week in [97., 30.] {
                let mut panel = Panel::new(Some((93., week)), &[], size);
                let first = "Claude's 5-hour limit runs out";
                assert!(panel.says(first), "Home: {:?}", panel.words());
                assert!(panel.says("93%"), "Home: {:?}", panel.words());
                let card = panel.rect("open-4").unwrap();
                assert!(card[3] <= home_limit(&panel) + 0.5, "{card:?}");
                panel.usage();
                assert!(panel.says(first), "Usage: {:?}", panel.words());
                assert!(panel.says("Almost gone."), "Usage: {:?}", panel.words());
            }
        }
        // The 5-hour window stands on Usage when it is healthy too.
        let mut panel = Panel::new(Some((9., 52.)), &[], SIZES[0]);
        panel.usage();
        assert!(panel.rect("lane-five_hour").is_some());
        assert!(!panel.says("Almost gone"));
    });
}

#[test]
fn the_same_readings_say_the_same_beside_claude_codex_and_antigravity() {
    let name = "the_same_readings_say_the_same_beside_claude_codex_and_antigravity";
    alone(name, &["sage"], || {
        // The owner's page: 48% and 59% left, read a minute ago; and one vendor idle for hours.
        let fresh: Past = &[(CODEX, 41., 60., 94. * HOUR)];
        let idle: Past = &[
            (CODEX, 75., 2. * HOUR, 94. * HOUR),
            (GEMINI, 27., 600., 28. * HOUR),
        ];
        for past in [fresh, idle] {
            let mut seen: Vec<[Vec<String>; 2]> = vec![];
            for sid in [
                "sess-now",
                "codex:01a29eb7-e2fa-7e81-8736-9532fddae123",
                "agy:01a29eb7-e2fa-7e81-8736-9532fddae124",
            ] {
                let mut panel = Panel::beside(sid, Some((9., 52.)), past, SIZES[0]);
                let words = |panel: &Panel, card: &str| -> Vec<String> {
                    let all = panel.inside(card).into_iter();
                    all.map(|(line, _)| line).collect()
                };
                let home = words(&panel, "open-4");
                assert!(home.iter().any(|w| w == "52%"), "{sid}: {home:?}");
                panel.usage();
                for wrong in [
                    "Only fresh readings",
                    "history only",
                    "near its limit",
                    "Hold other work",
                    "Left: plan",
                ] {
                    assert!(!panel.says(wrong), "{sid}: {wrong}");
                }
                seen.push([home, words(&panel, "usage-plot")]);
            }
            assert_eq!(seen[0], seen[1], "Claude and Codex");
            assert_eq!(seen[0], seen[2], "Claude and Antigravity");
        }
    });
}

#[test]
fn an_old_reading_shows_its_number_with_its_age() {
    let name = "an_old_reading_shows_its_number_with_its_age";
    alone(name, &["sage"], || {
        let past: Past = &[(CODEX, 75., 70. * 60., 102. * HOUR)];
        let mut panel = Panel::new(Some((9., 52.)), past, SIZES[0]);
        for page in ["Home", "Usage"] {
            assert!(panel.says("75%"), "{page}: {:?}", panel.words());
            assert!(panel.says("1h 10m ago"), "{page}: {:?}", panel.words());
            let forecast = |w: &String| w.starts_with("Codex") && w.contains("uns out");
            assert!(!panel.words().iter().any(forecast), "{page}");
            if page == "Home" {
                panel.usage();
            }
        }
    });
}

#[test]
fn each_home_lane_names_its_reset_at_both_narrow_widths() {
    let name = "each_home_lane_names_its_reset_at_both_narrow_widths";
    alone(name, &["sage", "moss"], || {
        let aged: Past = &[
            (CODEX, 75., 70. * 60., 102. * HOUR + 59. * 60.),
            (GEMINI, 27., 600., 23. * HOUR + 40. * 60.),
        ];
        for size in [(35, 30), (30, 40)] {
            for past in [BUSY, aged, &[][..]] {
                let mut panel = Panel::new(Some((93., 52.)), past, size);
                let all = panel.rt.state.pane.edition.facts.lanes.clone();
                let elements = panel.rt.elements();
                let find = |key: &str| {
                    elements
                        .iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                };
                let card = find("open-4").unwrap();
                let spoken = card.label.as_deref().unwrap();
                assert!(card.rect[3] <= home_limit(&panel) + 0.5);
                for l in all.week.iter().chain(urgent(&all)) {
                    if let Some(at) = l.resets {
                        let clock = csr_engine::companion::forecast::clock(at, all.now);
                        assert!(spoken.contains(&format!("{} resets {clock}.", voice_plan(l))));
                    }
                    assert_eq!(
                        find(&format!("home-reset-{}", l.key)).is_some(),
                        l.len < WEEK && l.resets.is_some()
                    );
                }
                assert!(find("home-resets-heading").is_none());
                assert!(panel.says("Reset"));
                let top = elements
                    .iter()
                    .filter(|e| {
                        !e.exiting
                            && e.key
                                .as_deref()
                                .is_some_and(|k| k.starts_with("home-name-"))
                    })
                    .map(|e| e.rect[1])
                    .reduce(f32::min)
                    .unwrap();
                let [x, y, w, h] = card.rect;
                let rows: Vec<_> = panel
                    .inside("open-4")
                    .into_iter()
                    .filter(|(line, r)| !line.is_empty() && r[1] >= top - 0.5)
                    .collect();
                for (i, (line, a)) in rows.iter().enumerate() {
                    assert!(
                        a[0] >= x
                            && a[0] + a[2] <= x + w + 0.5
                            && a[1] >= y
                            && a[1] + a[3] <= y + h + 0.5,
                        "{size:?}: {line} {a:?} leaves the card"
                    );
                    for (other, b) in &rows[i + 1..] {
                        assert!(
                            a[0] + a[2] <= b[0] + 0.5
                                || b[0] + b[2] <= a[0] + 0.5
                                || a[1] + a[3] <= b[1] + 0.5
                                || b[1] + b[3] <= a[1] + 0.5,
                            "{size:?}: {line} {a:?} overlaps {other} {b:?}"
                        );
                    }
                }
                drop(elements);
                // A bounded element could still have elided its text. Measure the actual
                // labels in the runtime's face, allowing only the existing 20% optical fit.
                rune::text::lend(&mut panel.rt.core_mut().text, || {
                    let small =
                        letters::style(typeface::CAPTION.size * 0.8, typeface::CAPTION.weight);
                    for (line, r) in &rows {
                        assert!(
                            letters::width(line, small) <= r[2] + 1.,
                            "{size:?}: {line} is cut off in {r:?}"
                        );
                    }
                });
                panel.usage();
                // A closed lane has its own visible reset label and the full spoken sentence.
                for l in all
                    .week
                    .iter()
                    .chain(&all.hours)
                    .filter(|l| l.resets.is_some())
                {
                    let clock = csr_engine::companion::forecast::clock(l.resets.unwrap(), all.now);
                    let key = format!("lane-{}", l.key);
                    let words = panel.inside(&key);
                    if l.fresh() {
                        assert!(
                            words.iter().any(|(line, _)| line == &clock),
                            "{key}: {words:?}"
                        );
                    }
                    let elements = panel.rt.elements();
                    let label = elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(&key) && !e.exiting)
                        .unwrap()
                        .label
                        .as_deref()
                        .unwrap();
                    assert!(label.contains(&clock));
                    if matches!(l.state, Now::Lasts | Now::RunsOut) {
                        assert!(!words.iter().any(|(line, _)| line == &l.said));
                    } else {
                        assert!(label.contains(&l.said));
                    }
                }
            }
        }
    });
}

#[test]
fn reset_mark_and_hatch_begin_at_their_exact_times() {
    for width in [36., 100., 160., 240.] {
        for reset in [1., 99., 100.] {
            let a = position(0., width, reset - 0.1, 0., 100.);
            let b = position(0., width, reset, 0., 100.);
            assert!((b - width * (reset / 100.) as f32).abs() < 0.001);
            assert!((a - width * ((reset - 0.1) / 100.) as f32).abs() < 0.001);
            assert!(a < b);
        }
    }
}

const DRAW_CASES: [&str; 19] = [
    "real",
    "ready",
    "off",
    "other",
    "nohelper",
    "notsetup",
    "hard",
    "noarch",
    "twice",
    "gap",
    "close",
    "old",
    "fable",
    "late",
    "hours",
    "hours-empty",
    "signed-out",
    "anew",
    "early",
];
fn scene(name: &str) -> Lanes {
    csr_engine::companion::render::instrument::page_facts::usage_balancer::picture_case(name)
}

#[test]
fn empty_headlines_keep_whole_sentences_at_both_widths() {
    alone(
        "empty_headlines_keep_whole_sentences_at_both_widths",
        &["sage", "moss"],
        || {
            let mut panel = Panel::new(None, &[], SIZES[0]);
            let p = panel.rt.state.look.palette();
            rune::text::lend(&mut panel.rt.core_mut().text, || {
                for case in ["hours-empty", "hours-empty-long"] {
                    let all = scene(case);
                    assert_eq!(all.headline.shorter.len(), 2, "{case}");
                    let primary = &all.headline.shorter[1];
                    assert!(primary.ends_with('.') && primary.contains(" is empty until "));
                    let forms = [&all.headline.text, &all.headline.shorter[0], primary];
                    for w in [358., 419.] {
                        let expected = forms
                            .iter()
                            .find(|s| wide(s, style(11., 650.)) <= w - 2. * PAD - 12.)
                            .unwrap();
                        for home in [true, false] {
                            let plot = make_plot(&all, w, home, false, p);
                            let answer =
                                plot.words.iter().find(|l| l.key == "usage-answer").unwrap();
                            assert_eq!(&answer.value, *expected, "{case}/{w}/{home}");
                            assert!(
                                wide(&answer.value, answer.style) <= answer.width,
                                "{}",
                                answer.value
                            );
                        }
                    }
                }
                let all = scene("hours-empty");
                assert!(all.headline.text.starts_with("Claude is empty until "));
                assert!(all.headline.text.contains(". Codex runs out "));
                let all = scene("notsetup");
                assert_eq!(state_words(&all, true), "Balancer on");
                assert_eq!(state_words(&all, false), "Balancer on");
                assert_eq!(
                    state_words(&scene("noarch"), false),
                    "Balancer on. Not told yet."
                );
            });
        },
    );
}

#[test]
fn home_short_window_warnings_use_words_and_only_the_needed_height() {
    alone(
        "home_short_window_warnings_use_words_and_only_the_needed_height",
        &["sage", "moss"],
        || {
            let mut panel = Panel::new(None, &[], SIZES[0]);
            let p = panel.rt.state.look.palette();
            rune::text::lend(&mut panel.rt.core_mut().text, || {
                for w in [358., 419.] {
                    for case in ["hours", "early", "anew", "signed-out"] {
                        let all = scene(case);
                        let plot = make_plot(&all, w, true, false, p);
                        let mut week_only = all.clone();
                        week_only.hours.clear();
                        let week = make_plot(&week_only, w, true, false, p);
                        let warning = case == "hours";
                        assert_eq!(
                            plot.height,
                            week.height + if warning { 13. } else { 0. },
                            "{case}"
                        );
                        assert_eq!(plot.marks, week.marks, "{case}");
                        assert_eq!(
                            plot.words.iter().any(|l| l.key.starts_with("home-out-")),
                            warning,
                            "{case}"
                        );
                        if warning {
                            let out = plot
                                .words
                                .iter()
                                .find(|l| l.key.starts_with("home-out-"))
                                .unwrap();
                            let reset = plot
                                .words
                                .iter()
                                .find(|l| l.key.starts_with("home-reset-"))
                                .unwrap();
                            assert_eq!(out.ink, alarm_text(p));
                            assert_eq!(
                                out.value,
                                format!("runs out {},", clock(all.hours[0].out.unwrap(), all.now))
                            );
                            assert_eq!(
                                reset.value,
                                format!("resets {}", clock(all.hours[0].resets.unwrap(), all.now))
                            );
                            assert!(wide(&reset.value, reset.style) <= reset.width + 0.5);
                        }
                    }
                    let mut empty = scene("hours");
                    empty.hours[0].state = Now::Empty;
                    empty.hours[0].used = Some(100.);
                    empty.hours[0].out = None;
                    let plot = make_plot(&empty, w, true, false, p);
                    assert!(plot.words.iter().any(
                        |l| l.key.starts_with("home-reset-") && l.value.starts_with("resets ")
                    ));
                    assert!(!plot.words.iter().any(|l| l.key.starts_with("home-out-")));
                    empty.hours[0].resets = None;
                    assert!(make_plot(&empty, w, true, false, p)
                        .words
                        .iter()
                        .any(|l| l.value == "No reset time yet"));
                }
            });
        },
    );
}

#[test]
fn native_usage_reads_new_quota_without_rasterizing_the_hidden_classic_page() {
    alone(
        "native_usage_reads_new_quota_without_rasterizing_the_hidden_classic_page",
        &["sage", "moss"],
        || {
            let mut panel = Panel::new(Some((10., 52.)), &[], SIZES[0]);
            let before = panel.rt.state.pane.rasters;
            panel.usage();
            assert_eq!(panel.rt.state.pane.rasters, before);
            panel.rt.update(|s, _| s.draw("due"));
            panel.rest();
            let stamp = panel.rt.state.stamp;
            let mut changed = true;
            panel.rt.update_if(|s, _| {
                changed = s.refresh_usage_at_rest();
                changed
            });
            assert!(!changed, "unchanged Usage should keep its tree");
            assert_eq!(panel.rt.state.stamp, stamp);
            let paths = csr_engine::companion::paths::Paths::new(panel._dir.path().to_owned());
            let reset = chrono::DateTime::from_timestamp((NOW + 60. * HOUR) as i64, 0)
                .unwrap()
                .to_rfc3339();
            write_json(
                &paths.keep.join("usage/sess-now.json"),
                &json!({"at":NOW - 5., "rateLimits":[{"kind":"seven_day", "percentUsed":62., "resetsAt":reset}]}),
            );
            panel.rt.update_if(|s, _| s.refresh_usage_at_rest());
            panel.rest();
            assert!(panel.says("62%"), "{:?}", panel.words());
            assert_ne!(panel.rt.state.stamp, stamp);
            assert_eq!(panel.rt.state.pane.rasters, before);
            panel.rt.update(|s, _| s.set_look(Look::Classic));
            panel.rest();
            assert!(panel.rt.state.pane.rasters > before);
            assert!(panel.rt.state.pane.surface.is_some());
        },
    );
}

#[test]
fn history_only_changes_keep_the_plot_but_new_marks_rebuild_it() {
    let name = "history_only_changes_keep_the_plot_but_new_marks_rebuild_it";
    alone(name, &["sage", "moss"], || {
        let mut panel = Panel::new(None, &[], SIZES[0]);
        let p = panel.rt.state.look.palette();
        rune::text::lend(&mut panel.rt.core_mut().text, || {
            let mut all = scene("real");
            let first = layout(&all, 419., false, false, p);
            all.week[0].points.push((all.now, 72.));
            all.week[0].facts.push("Another source".into());
            assert!(Rc::ptr_eq(&first, &layout(&all, 419., false, false, p)));
            all.week[0].used = Some(73.);
            let changed = layout(&all, 419., false, false, p);
            assert!(!Rc::ptr_eq(&first, &changed));
            assert!(!Rc::ptr_eq(&changed, &layout(&all, 358., false, false, p)));
            let mut all = scene("old");
            let first = layout(&all, 419., false, false, p);
            let lane = all.week.iter_mut().find(|l| l.state == Now::Old).unwrap();
            lane.age = "3h ago".into();
            assert!(!Rc::ptr_eq(&first, &layout(&all, 419., false, false, p)));
        });
    });
}
#[test]
fn every_picture_has_the_drawn_marks_in_its_legend() {
    let name = "every_picture_has_the_drawn_marks_in_its_legend";
    alone(name, &["sage", "moss"], || {
        let mut panel = Panel::new(None, &[], SIZES[0]);
        let p = panel.rt.state.look.palette();
        rune::text::lend(&mut panel.rt.core_mut().text, || {
            // The least room `column` leaves a week, and more: every day keeps a name of its own.
            for (room, letters) in [(115., 1), (150., 2), (230., 3)] {
                let mut plot = Plot::default();
                let (all, x1) = (scene("real"), 100. + room);
                axis(&mut plot, &all, 100., x1, 0., 50., WEEK, false, p);
                let days: Vec<_> = plot
                    .words
                    .iter()
                    .filter(|l| l.key.starts_with("usage-day-"))
                    .collect();
                assert_eq!(days.len(), 6, "{room}");
                assert!(days.iter().all(|d| d.value.len() <= 3), "{room}");
                assert!(days.iter().all(|d| d.value.len() >= letters), "{room}");
                for two in days.windows(2) {
                    assert!(two[0].x + two[0].width <= two[1].x + 0.3, "{room}");
                }
            }
            for case in DRAW_CASES {
                let all = scene(case);
                for w in [358., 419.] {
                    for home in [true, false] {
                        let plot = make_plot(&all, w, home, false, p);
                        for mark in Mark::ALL {
                            assert_eq!(
                                plot.marks.contains(&mark),
                                plot.words
                                    .iter()
                                    .any(|l| l.key == format!("usage-legend-{}", mark.name())),
                                "{case}/{w}/{home}"
                            );
                        }
                        assert_eq!(
                            plot.words
                                .iter()
                                .filter(|l| l.key.starts_with("usage-day-"))
                                .count(),
                            6,
                            "{case}/{w}/{home}"
                        );
                        let days = ticks(all.now, WEEK);
                        for (i, day) in days.windows(2).enumerate() {
                            let label = plot
                                .words
                                .iter()
                                .find(|l| l.key == format!("usage-day-{i}"))
                                .unwrap();
                            let center = position(
                                plot.x0,
                                w - PAD,
                                all.now + (day[0].0 + day[1].0) / 2.,
                                all.now,
                                WEEK,
                            );
                            assert!(
                                (label.x + label.width / 2. - center).abs() < 0.1,
                                "{case}/{w}/{home}: {}",
                                label.value
                            );
                        }
                        for (i, label) in plot.words.iter().enumerate() {
                            if label.key == "usage-answer" {
                                assert!(
                                    wide(&label.value, label.style) <= label.width,
                                    "{case}/{w}/{home}: {}",
                                    label.value
                                );
                            }
                            assert!(
                                label.x >= 0.
                                    && label.x + label.width <= w + 0.1
                                    && label.y >= 0.
                                    && label.y + label.style.line <= plot.height + 0.1,
                                "{case}/{w}/{home} {}",
                                label.value
                            );
                            for other in &plot.words[i + 1..] {
                                assert!(
                                    label.x + label.width <= other.x + 0.3
                                        || other.x + other.width <= label.x + 0.3
                                        || label.y + label.style.line <= other.y + 0.3
                                        || other.y + other.style.line <= label.y + 0.3,
                                    "{case}/{w}/{home}: {} ({} wide at {}) overlaps {} (at {}), plot from {}",
                                    label.value,
                                    label.width,
                                    label.x,
                                    other.value,
                                    other.x,
                                    plot.x0
                                );
                            }
                        }
                        for (i, kind) in ["Architect", "Worker"].into_iter().enumerate() {
                            if let Some(pick) = &all.balancer.routes[i].now {
                                let label = plot
                                    .words
                                    .iter()
                                    .find(|w| w.key == format!("call-model-{kind}"))
                                    .unwrap();
                                assert_eq!(label.value, pick.model);
                                assert!(label.x + label.width <= plot.x0);
                                assert!(wide(&label.value, label.style) <= label.width + 0.5);
                            }
                        }
                        for label in plot.words.iter().filter(|l| l.value == "all week") {
                            assert!(label.x >= plot.x0 + 4.);
                        }
                        if matches!(case, "nohelper" | "notsetup") {
                            let expected = if case == "notsetup" {
                                "no model set up"
                            } else {
                                "no model free"
                            };
                            assert_eq!(
                                plot.words
                                    .iter()
                                    .filter(
                                        |l| l.value == expected && l.key.starts_with("call-model-")
                                    )
                                    .count(),
                                2
                            );
                        }
                    }
                }
            }
        });
    });
}

#[test]
#[ignore = "exports settled panel pictures to CSR_USAGE_SHOTS"]
fn export_mock_usage_pictures() {
    use rune::render::{Offscreen, Renderer, OFFSCREEN_FORMAT};
    let dir = std::path::PathBuf::from(env::var_os("CSR_USAGE_SHOTS").unwrap());
    let theme = env::var("CSR_RUNE_THEME").unwrap();
    env::set_var("TZ", "America/Los_Angeles");
    let gpu = rune::Gpu::headless();
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    for case in DRAW_CASES {
        let all = scene(case);
        for (cols, rows) in [(35, 30), (30, 40)] {
            let mut panel = Panel::at("sess-now", None, &[], (cols, rows), all.now, Some(case));
            let (w, h) = ((panel.size.0 * 2.) as u32, (panel.size.1 * 2.) as u32);
            let target = Offscreen::new(&gpu.device, w, h);
            for page in ["home", "usage"] {
                if page == "usage" {
                    panel.usage();
                }
                panel
                    .rt
                    .update(|s, _| s.pane.edition.facts.lanes = all.clone());
                panel.rest();
                assert!(panel.says("Model for calls"), "{case}/{page}");
                renderer.render_runtime_to_offscreen(
                    &gpu.device,
                    &gpu.queue,
                    &target,
                    &mut panel.rt,
                );
                image::save_buffer(
                    dir.join(format!("{case}-{page}-{cols}x{rows}-{theme}.png")),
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

/// The page behind Usage, "Quota figure and tokens in each turn", still forecast from readings that
/// Home and Usage call too old.
#[test]
fn the_quota_figure_has_no_forecast_from_an_old_reading_either() {
    let name = "the_quota_figure_has_no_forecast_from_an_old_reading_either";
    alone(name, &["sage", "moss"], || {
        const SAYS: [&str; 3] = [
            "Runs out about",
            "left at its reset",
            "The line across a bar",
        ];
        // A minute over the hour, and a minute under it.
        for (age, read, fresh) in [
            (61. * 60., "1h 01m ago", false),
            (59. * 60., "59 min ago", true),
        ] {
            let past: Past = &[
                (CODEX, 75., age, 102. * HOUR),
                (GEMINI, 27., age, 28. * HOUR),
            ];
            for size in SIZES {
                let mut panel = Panel::new(None, past, size);
                panel.usage();
                panel.rt.update(|s, _| s.key("i"));
                panel.rest();
                let words = panel.words();
                assert!(panel.says("Quota figure"), "{words:?}");
                // The numbers stay, each with its age.
                for left in ["25% left", "73% left"] {
                    assert!(panel.says(left), "{words:?}");
                }
                let aged = words.iter().filter(|w| w.contains(read)).count();
                assert!(aged >= 2, "{read}: {words:?}");
                for forecast in SAYS {
                    assert_eq!(panel.says(forecast), fresh, "{forecast}, {read}: {words:?}");
                }
                assert_eq!(panel.says("Too old for a forecast."), !fresh, "{words:?}");
            }
        }
        // Nobody read anything: one sentence, and no empty bars.
        let mut panel = Panel::new(None, &[], SIZES[0]);
        panel.usage();
        panel.rt.update(|s, _| s.key("i"));
        panel.rest();
        let words = panel.words();
        assert!(panel.says("No limit has a reading yet."), "{words:?}");
    });
}

#[test]
fn no_state_has_a_question_mark_a_code_word_or_words_over_the_edge() {
    let name = "no_state_has_a_question_mark_a_code_word_or_words_over_the_edge";
    alone(name, &["sage", "moss"], || {
        let full: Past = &[
            (CODEX, 100., 60., 50. * HOUR),
            (OTHER, 97., 1500., 90. * HOUR),
            (GEMINI, 88., 60., 100. * HOUR),
        ];
        let old: Past = &[
            ("seven_day", 40., 5. * HOUR, 60. * HOUR),
            (CODEX, 75., 26. * HOUR, 40. * HOUR),
            (GEMINI, 27., 3. * HOUR, 20. * HOUR),
            (OTHER, 88., 30. * HOUR, -2. * HOUR),
        ];
        let calm: Past = &[
            (CODEX, 20., 60., 40. * HOUR),
            (GEMINI, 9., 60., 160. * HOUR),
        ];
        for (claude, past) in [
            (Some((9., 52.)), BUSY),
            (Some((9., 52.)), calm),
            (Some((60., 99.)), full),
            (None, old),
            (None, &[][..]),
        ] {
            for size in SIZES {
                let mut panel = Panel::new(claude, past, size);
                for card in ["open-4", "usage-plot"] {
                    if card == "usage-plot" {
                        panel.usage();
                    }
                    let words = panel.inside(card);
                    assert!(words.len() > 6, "{words:?}");
                    let [x, _, w, _] = panel.rect(card).unwrap();
                    for (line, r) in &words {
                        for bad in ["?", "—", "agy", "wk", "Cx", "7D", "5H", "*", "NaN", "inf"] {
                            assert!(!line.contains(bad), "{bad:?} in {line:?}");
                        }
                        assert!(
                            r[0] + r[2] <= x + w + 0.5,
                            "{line:?} leaves {card} at {size:?}: {r:?}"
                        );
                    }
                }
            }
        }
    });
}

#[test]
fn a_tap_opens_a_plans_history_and_nothing_on_usage_opens_the_old_page() {
    let name = "a_tap_opens_a_plans_history_and_nothing_on_usage_opens_the_old_page";
    alone(name, &["sage"], || {
        let mut panel = Panel::new(Some((9., 52.)), BUSY, (38, 90));
        panel.usage();
        let all = panel.rt.elements();
        let old = |k: &&str| ["more-usage", "figure-drawn"].contains(k);
        assert!(all
            .iter()
            .filter_map(|e| e.key.as_deref())
            .find(old)
            .is_none());
        drop(all);
        panel.press("lane-codex:weekly");
        assert!(panel.rect("usage-lane-open").is_some());
        assert!(panel.says("Read 4 min ago, from Codex's own session records."));
        panel.press("lane-codex:weekly");
        assert!(panel.rect("usage-lane-open").is_none());
        for key in ["usage-figure", "show-routing"] {
            panel.press(key);
            assert!(!panel.rt.state.full_page, "{key} opened the old page");
            panel.rt.update(|s, _| s.key("escape"));
            panel.rest();
            if panel.rt.state.active() != 4 {
                panel.usage();
            }
        }
    });
}

#[test]
fn faults_stand_over_the_picture() {
    let name = "faults_stand_over_the_picture";
    alone(name, &["sage"], || {
        let mut panel = Panel::new(Some((9., 52.)), BUSY, (38, 60));
        panel.usage();
        let needs = !panel.rt.state.pane.edition.facts.needs.is_empty();
        if needs {
            let (over, plot) = (panel.rect("needs-you"), panel.rect("usage-plot"));
            assert!(over.unwrap()[1] < plot.unwrap()[1]);
        }
        let value: Value = json!(needs);
        println!("a fault in this home: {value}");
    });
}

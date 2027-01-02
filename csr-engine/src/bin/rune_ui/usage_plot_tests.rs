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
        let mut panel = Self { _dir: dir, rt };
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

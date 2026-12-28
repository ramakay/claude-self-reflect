//! The compact card, looked at and pressed the way a terminal does it: by the cell and by the key.
//! Each case runs in a process of its own, for the panel's settings are read once, on a scratch
//! home, and in both looks.
use super::*;
use csr_engine::companion::{
    codex_compact::{
        runner::{self, By, Timing},
        server::{Look, Sent, Server, Status, Turn},
        Files,
    },
    relay::emit::socket_dir,
};
use native_cases::pane_home::{args, state_home, write_json, NOW};
use serde_json::Value;
use std::{
    io::Read,
    os::unix::net::UnixListener,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

const THREAD: &str = "01a2ae3a-c318-79f3-bfc5-b760e8094fbe";
const CLAUDE: &str = "sess-now";
const MESSAGE: &str = "And the changelog";

fn alone(name: &str, case: impl FnOnce()) {
    if env::var_os("CSR_COMPACT_CASE").is_some() {
        return case();
    }
    // A Linux runner has no GPU: the panel is the classic one there (`companion::panel`).
    if !cfg!(target_os = "macos") && Painter::new(Page::of(10, 6, None)).is_err() {
        eprintln!("{name}: skipped, no GPU here");
        return;
    }
    for look in ["sage", "moss"] {
        let test = format!("pane_mode::compact_cases::{name}");
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("CSR_COMPACT_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_CELL_SCALE", "2.5,1,36")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env("CSR_NO_AGY", "1")
            .env_remove("CSR_NO_CODEX_COMPACT")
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

struct Desk {
    _home: tempfile::TempDir,
    _short: tempfile::TempDir,
    paths: Paths,
    sid: String,
    pane: RunePane,
}
impl Desk {
    /// The panel of a Claude or a Codex session. `clock`: the fixture's, or none for the real one.
    fn new(codex: bool, clock: Option<f64>) -> Self {
        Self::sized(codex, clock, 38, 40)
    }
    fn sized(codex: bool, clock: Option<f64>, cols: usize, rows: usize) -> Self {
        let (home, _) = state_home("02-running");
        // Under a short name: past a length, the folder of the sockets is one for the whole
        // computer.
        let short = tempfile::Builder::new()
            .prefix("cc")
            .tempdir_in("/tmp")
            .unwrap();
        let link = short.path().join("h");
        std::os::unix::fs::symlink(home.path(), &link).unwrap();
        let paths = Paths::new(link);
        assert!(socket_dir(None, &paths.home).starts_with(&paths.home));
        if codex {
            std::fs::write(home.path().join(".test-codex"), "").unwrap();
        }
        let sid = if codex {
            format!("codex:{THREAD}")
        } else {
            CLAUDE.to_owned()
        };
        write_json(
            &paths.home.join(".claude/settings.json"),
            &json!({"enabledPlugins": {"csr-companion@x": true}}),
        );
        State::compact_forget();
        kitty::set_cell_override(Some((26, 58)));
        let size = Page::of(cols, rows, None);
        let mut a = args("main", &sid, cols, rows);
        a.frame = false;
        let pane = built(Pane::new(paths.clone(), &a), clock, None, size).unwrap();
        let mut desk = Self {
            _home: home,
            _short: short,
            paths,
            sid,
            pane,
        };
        desk.rest();
        desk
    }
    fn codex(&self) -> bool {
        self.sid.starts_with("codex:")
    }
    /// What the loop does with a read, down to rest.
    fn rest(&mut self) {
        self.pane.rt.state.compact_tick(true);
        self.pane.rt.update(|s, _| s.draw("due"));
        self.still();
    }
    fn still(&mut self) {
        for _ in 0..80 {
            if !self.pane.rt.frame(0.05) {
                break;
            }
        }
    }
    /// What the loop does between two reads.
    fn beat(&mut self) -> bool {
        let moved = self.pane.rt.state.compact_tick(false);
        if moved {
            self.pane.rt.update(|_, _| {});
            self.still();
        }
        moved
    }
    fn put(&mut self, state: Value) {
        let folder = if self.codex() {
            "codex-compact"
        } else {
            "compact-plan"
        };
        write_json(&self.paths.kept_file(folder, &self.sid).unwrap(), &state);
        self.rest();
    }
    /// One state, as this vendor's compactor writes it.
    fn stand(&mut self, state: &str) {
        let now = NOW;
        if self.codex() {
            // A countdown runs under Auto alone.
            let mode = json!({"mode": if state == "countdown" { "auto" } else { "suggest" }});
            write_json(&self.paths.keep.join("codex-compact/choice.json"), &mode);
        }
        let value = if self.codex() {
            let base = json!({"schema": 1, "thread": THREAD, "state": state, "at": now,
                "rollout": "/none", "stop_at": now, "why": "nothing running in the background",
                "context": {"used": 190_000, "window": 258_400}, "target": 180_589});
            let more = match state {
                "countdown" => json!({"ends_at": now + 16.4}),
                "preparing" => json!({"state": "compacting", "intent": {"at": now}}),
                "compacting" => json!({"intent": {"at": now}, "claim": "start"}),
                "done" => json!({"last": {"by": "csr", "before": 56_000, "after": 15_000}}),
                "fault" => json!({"fault": {"at": now, "turn": "t3", "message": MESSAGE}}),
                "manual_only" => json!({"why": "This Codex session has no shared server."}),
                _ => json!({}),
            };
            merged(base, more)
        } else {
            let more = match state {
                "offer" => json!({"state": "planned", "offer": true}),
                "countdown" => json!({"ends_at": now + 16.4}),
                "preparing" => json!({"state": "compacting", "asked": false}),
                "compacting" => json!({"asked": true}),
                "cancelled" => json!({"state": "planned", "cancelled": true}),
                "skipped" => json!({"state": "planned", "failed": "a turn ran"}),
                "done" => json!({"state": "none", "done": {"before": 56_000, "after": 15_000}}),
                _ => json!({}),
            };
            merged(
                json!({"state": state, "at": now, "ctx": 214_000, "text": "x",
                    "why": "commit 6369e6b landed"}),
                more,
            )
        };
        self.put(value);
    }
    fn elements(&self) -> Vec<(String, [f32; 4])> {
        let all = self.pane.rt.elements().into_iter().filter(|e| !e.exiting);
        all.filter_map(|e| Some((e.key?, e.rect))).collect()
    }
    fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let mut all = self.elements().into_iter();
        all.find(|(k, _)| k == key).map(|(_, rect)| rect)
    }
    fn says(&self, words: &str) -> bool {
        let plain = |t: &str| t.replace('\u{2011}', "-");
        let all = self.pane.rt.elements();
        all.iter().any(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| plain(t).contains(&plain(words)))
        })
    }
    /// All words above the middle of the page, for a test that failed.
    fn words(&self) -> String {
        let all = self.pane.rt.elements().into_iter();
        let top = all.filter(|e| !e.exiting && e.rect[1] < 300.);
        top.filter_map(|e| e.text).collect::<Vec<_>>().join(" | ")
    }
    /// Every cell whose press goes to the button with this key.
    fn cells(&self, key: &str) -> Vec<(u16, u16)> {
        let (cols, rows) = (self.pane.size.cols as u16, self.pane.size.rows as u16);
        (0..rows)
            .flat_map(|row| (0..cols).map(move |col| (col, row)))
            .filter(|&(col, row)| {
                let (x, y) = self.pane.size.point(col, row);
                self.pane.goal_at(x, y).as_deref() == Some(key)
            })
            .collect()
    }
    /// The compact buttons a cell shows a part of, by the share of it that each one has, and the
    /// one that a press on the cell goes to.
    fn shown_in(&self, col: u16, row: u16) -> (Vec<(String, f32)>, Option<String>) {
        let size = self.pane.size;
        let (x, y) = size.point(col, row);
        let (right, down) = size.point(col + 1, row + 1);
        let (w, h) = (right - x, down - y);
        let mut seen: Vec<(String, f32)> = vec![];
        for (key, [left, top, wide, tall]) in self.elements() {
            let part = key.strip_prefix("compact-").unwrap_or("");
            let one = matches!(part, "now" | "cancel" | "close" | "start");
            if !one && !part.starts_with("set-") || part.ends_with("-edge") {
                continue;
            }
            // Of the one that closes only its cross is drawn.
            let [left, top, wide, tall] = if part == "close" {
                [left + wide / 2. - 5., top + tall / 2. - 5., 10., 10.]
            } else {
                [left, top, wide, tall]
            };
            let across = (left + wide).min(x + w / 2.) - left.max(x - w / 2.);
            let along = (top + tall).min(y + h / 2.) - top.max(y - h / 2.);
            if across > 0.3 && along > 0.3 {
                seen.push((key, across * along / (w * h)));
            }
        }
        seen.sort_by(|a, b| b.1.total_cmp(&a.1));
        let live = rune::Pick {
            interactive: true,
            ..Default::default()
        };
        let hit = self.pane.rt.elements_at_with(x, y, live);
        let hit = hit.first().and_then(|p| p.key());
        let hit = hit.map(|key| key.trim_end_matches("-edge").to_owned());
        (seen, hit)
    }
    fn click(&mut self, key: &str) {
        let cells = self.cells(key);
        assert!(cells.len() >= 3, "{key}: {} cells", cells.len());
        let (col, row) = cells[cells.len() / 2];
        self.pane.click(col, row);
        self.still();
        self.beat();
    }
    fn key(&mut self, key: &str) {
        assert!(self.pane.key(key));
        self.still();
        self.beat();
    }
    /// The page that explains the context.
    fn context(&mut self) {
        self.pane.rt.update(|s, _| {
            s.expanded = Some(5);
            s.draw("expand card")
        });
        self.rest();
    }
    fn button(&self, id: &str) -> bool {
        self.rect(&format!("compact-{id}")).is_some()
    }
    /// Save the actual settled panel when visual evidence is requested.
    fn picture(&mut self, name: &str) {
        let Some(dir) = env::var_os("CSR_NATIVE_COMPACT_PICTURE_DIR") else {
            return;
        };
        let theme = env::var("CSR_RUNE_THEME").unwrap_or_else(|_| "default".into());
        let path = PathBuf::from(dir).join(format!("{name}-{theme}.png"));
        self.pane.painter.clear();
        self.pane
            .painter
            .paint(&mut self.pane.rt, self.pane.size, false);
        let (w, h) = self.pane.size.pixels();
        image::save_buffer(
            path,
            self.pane.painter.screen.last(),
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
}
fn merged(mut base: Value, more: Value) -> Value {
    for (key, value) in more.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

/// The engine Claude Code runs, for as many presses as `answers` has.
fn engine(paths: &Paths, answers: Vec<&'static str>) -> mpsc::Receiver<Value> {
    let dir = socket_dir(None, &paths.home);
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join(format!("sess-now-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let (said, heard) = mpsc::channel();
    thread::spawn(move || {
        for did in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut all = vec![];
            let mut chunk = [0u8; 1024];
            let body = loop {
                let n = stream.read(&mut chunk).unwrap();
                all.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&all).into_owned();
                let body = text.split_once("\r\n\r\n").map(|(_, body)| body);
                if let Some(Ok(body)) = body.map(serde_json::from_str::<Value>) {
                    break body;
                }
            };
            let answer = json!({"known": true, "did": did}).to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                answer.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(answer.as_bytes()).unwrap();
            said.send(body).unwrap();
        }
        let _ = std::fs::remove_file(path);
    });
    heard
}

#[test]
fn a_quiet_session_has_nothing_of_it_on_the_page() {
    alone("a_quiet_session_has_nothing_of_it_on_the_page", || {
        for codex in [false, true] {
            let mut desk = Desk::new(codex, Some(NOW));
            let before = desk.elements();
            assert!(!before.iter().any(|(k, _)| k.starts_with("compact-")));
            for quiet in ["idle", "planned", "none"] {
                desk.stand(quiet);
                assert_eq!(desk.elements(), before, "{quiet}, codex {codex}");
            }
            assert!(desk.pane.rt.state.compact_wait().is_none());
            // And it goes without a trace.
            desk.stand(if codex { "offer" } else { "countdown" });
            assert_ne!(desk.elements(), before);
            desk.stand("idle");
            assert_eq!(desk.elements(), before);
        }
    });
}

#[test]
fn each_state_says_what_it_is_for_both_vendors() {
    alone("each_state_says_what_it_is_for_both_vendors", || {
        let both: [(&str, &str, &[&str]); 7] = [
            ("offer", "Compact now?", &["now", "cancel"]),
            ("countdown", "Compacting in 17 s", &["now", "cancel"]),
            ("preparing", "Compacting now", &["cancel"]),
            ("compacting", "Compacting now", &[]),
            ("cancelled", "Compact cancelled", &["close"]),
            ("skipped", "It did not compact", &["close"]),
            ("done", "Compacted: 56k to 15k", &["close"]),
        ];
        for codex in [false, true] {
            let mut desk = Desk::new(codex, Some(NOW));
            let home = desk.rect("bridge-field").unwrap();
            let mut states = both.to_vec();
            if codex {
                states.retain(|(state, _, _)| *state != "countdown");
                states.push(("fault", "Send your message again", &["close"]));
                states.push(("manual_only", "Compact by hand", &["close"]));
            }
            for (state, title, buttons) in states {
                desk.stand(state);
                assert!(desk.says(title), "{state}, codex {codex}");
                if codex && state == "offer" {
                    desk.picture("codex-ask");
                } else if !codex && state == "countdown" {
                    desk.picture("claude-countdown");
                }
                for id in ["now", "cancel", "close"] {
                    assert_eq!(desk.button(id), buttons.contains(&id), "{state} {id}");
                }
                // Over the Bridge, which moved down by the card and no more.
                let card = desk.rect("compact-card").unwrap();
                let bridge = desk.rect("bridge-field").unwrap();
                assert!((card[1] - 56.).abs() < 1.);
                assert!(card[1] + card[3] <= bridge[1], "{state}");
                assert!((bridge[1] - home[1] - card[3] - 12.).abs() < 1., "{state}");
            }
            // Its words: how full it is, and what is running.
            desk.stand("offer");
            if codex {
                assert!(desk.says("190k of 258k in context, 74% full."));
                assert!(desk.says("Nothing running in the background."));
                desk.stand("fault");
                assert!(desk.says(&format!("Not answered: “{MESSAGE}”")));
                desk.stand("manual_only");
                assert!(desk.says("Type /compact in Codex."));
                assert!(desk.says("This Codex session has no shared server."));
            } else {
                assert!(desk.says("214k in context"));
                assert!(desk.says("Nothing is running. Commit 6369e6b landed."));
            }
            for words in ["CSR", "seam", "Rune"] {
                assert!(!desk.says(words), "{words}");
            }
        }
    });
}

#[test]
fn claude_with_its_plugin_off_is_told_to_compact_by_hand_once_it_is_nearly_full() {
    let name = "claude_with_its_plugin_off_is_told_to_compact_by_hand_once_it_is_nearly_full";
    alone(name, || {
        let mut desk = Desk::new(false, Some(NOW));
        write_json(&desk.paths.home.join(".claude/settings.json"), &json!({}));
        desk.rest();
        assert!(!desk.button("close"), "at 19% there is nothing to say");
        desk.context();
        assert!(desk.says("The Self-Reflect plugin is not on in Claude Code."));
        assert!(desk.says("Type /compact in Claude."));
        assert!(desk.rect("compact-set-auto").is_none());
    });
}

#[test]
fn a_click_and_a_key_do_the_same_for_claude() {
    alone("a_click_and_a_key_do_the_same_for_claude", || {
        for by_key in [false, true] {
            for (id, key, did, title) in [
                ("cancel", "0", "cancelled", "Compact cancelled"),
                ("now", "1", "now", "Compacting now"),
                ("cancel", "0", "late", "Too late to cancel"),
            ] {
                let mut desk = Desk::new(false, Some(NOW));
                desk.stand("countdown");
                let heard = engine(&desk.paths, vec![did]);
                if by_key {
                    desk.key(key);
                } else {
                    desk.click(&format!("compact-{id}"));
                }
                let ask = heard.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!((&ask["do"], &ask["sid"]), (&json!(id), &json!(CLAUDE)));
                let words = desk.words();
                assert!(words.contains(title), "{id}, key {by_key}, {did}: {words}");
                assert!(!desk.button("now") && !desk.button("cancel"));
                // The second of two quick presses is no answer to the dream under the card.
                let dreams = desk.paths.keep.join("dreams.jsonl");
                let before = std::fs::read(&dreams).unwrap_or_default();
                desk.pane.key("1");
                assert_eq!(std::fs::read(&dreams).unwrap_or_default(), before);
            }
        }
        // Nobody answers: the countdown and its Cancel stay, with where to press instead.
        let mut desk = Desk::new(false, Some(NOW));
        desk.stand("countdown");
        desk.click("compact-cancel");
        assert!(desk.says("Press 0 in its own window."));
        assert!(desk.says("Compacting in 17 s") && desk.button("cancel"));
    });
}

#[test]
fn on_another_page_the_countdown_is_a_row_with_cancel_and_its_key_alone() {
    let name = "on_another_page_the_countdown_is_a_row_with_cancel_and_its_key_alone";
    alone(name, || {
        for page in ["v", "g", "d", "?"] {
            let mut desk = Desk::new(false, Some(NOW));
            desk.pane.key(page);
            desk.rest();
            assert!(!desk.button("card"));
            desk.stand("offer");
            assert!(!desk.button("card"), "an offer waits on Home");
            desk.stand("countdown");
            let card = desk.rect("compact-card").unwrap();
            assert!(card[3] < 49. && desk.says("Compacting in 17 s"), "{page}");
            assert!(desk.button("cancel") && !desk.button("now"));
            // Not drawn, so not pressed.
            desk.key("1");
            assert!(!desk.says("Compacting now"));
            let heard = engine(&desk.paths, vec!["cancelled"]);
            if page == "v" {
                desk.click("compact-cancel");
            } else {
                desk.key("0");
            }
            assert_eq!(
                heard.recv_timeout(Duration::from_secs(5)).unwrap()["do"],
                "cancel"
            );
            assert!(desk.says("Compact cancelled"), "{page}");
        }
    });
}

#[test]
fn the_setting_is_seen_and_changed_on_the_context_page() {
    alone(
        "the_setting_is_seen_and_changed_on_the_context_page",
        || {
            let native = "Codex compacts at the end of a turn";
            let mut desk = Desk::new(true, Some(NOW));
            desk.stand("idle");
            desk.context();
            assert!(desk.says("For every Codex session"));
            assert!(
                desk.says("compacts only when you press"),
                "Ask is the default"
            );
            assert!(!desk.says(native));
            for (id, mode, words) in [
                ("auto", "auto", native),
                ("off", "off", "Self-Reflect never compacts"),
                ("ask", "suggest", "compacts only when you press"),
            ] {
                desk.click(&format!("compact-set-{id}"));
                let kept = desk.paths.keep.join("codex-compact/choice.json");
                let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
                assert_eq!(kept["mode"], mode);
                assert!(desk.says(words), "{id}");
            }
            // Claude's goes to its own engine.
            let mut desk = Desk::new(false, Some(NOW));
            desk.context();
            assert!(desk.says("For every Claude session"));
            let heard = engine(&desk.paths, vec!["set"]);
            desk.click("compact-set-auto");
            let ask = heard.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                (&ask["do"], &ask["value"]),
                (&json!("setting"), &json!("auto"))
            );
        },
    );
}

/// The terminal tells the cell of a click and no more, and the panel takes its middle. A button
/// whose edge runs through a cell under or beside that middle was dead there: at 37 by 42 the top
/// third of Auto, Ask and Off.
#[test]
fn every_cell_that_shows_a_part_of_a_button_presses_it() {
    alone(
        "every_cell_that_shows_a_part_of_a_button_presses_it",
        || {
            let mut dead = vec![];
            for (cols, rows) in [(37, 42), (38, 30), (35, 30), (30, 40), (52, 40)] {
                let mut desk = Desk::sized(true, Some(NOW), cols, rows);
                let mut look = |desk: &Desk, place: &str, least: usize| {
                    let mut all = desk.pane.rt.elements().into_iter();
                    let edge = |key: Option<&str>| key.is_some_and(|k| k.ends_with("-edge"));
                    let tabbed = all.any(|e| edge(e.key.as_deref()) && e.focusable);
                    assert!(!tabbed, "Tab stops at buttons alone");
                    let mut buttons = std::collections::BTreeSet::new();
                    for row in 0..rows as u16 {
                        for col in 0..cols as u16 {
                            let (seen, hit) = desk.shown_in(col, row);
                            let Some((_, most)) = seen.first() else {
                                continue;
                            };
                            buttons.extend(seen.iter().map(|(key, _)| key.clone()));
                            let right = |(key, part): &(String, f32)| {
                                Some(key) == hit.as_ref() && most - part < 0.05
                            };
                            if !seen.iter().any(right) {
                                let (key, part) = &seen[0];
                                let part = (part * 100.).round();
                                dead.push(format!(
                                    "{cols}x{rows} {place}: {key} has {part}% of column {col} row {row}, \
                                     which goes to {hit:?}"
                                ));
                            }
                        }
                    }
                    assert!(buttons.len() >= least, "{place}: {buttons:?}");
                };
                let states = ["offer", "preparing", "done"];
                for (state, least) in states.into_iter().zip([2, 1, 1]) {
                    desk.stand(state);
                    look(&desk, state, least);
                }
                desk.stand("idle");
                desk.context();
                look(&desk, "setting", 3);
                desk.pane.key("escape");
                desk.pane.key("v");
                desk.rest();
                desk.stand("preparing");
                look(&desk, "row", 1);
                desk.stand("fault");
                look(&desk, "row", 1);
            }
            let all = dead.join("\n");
            assert!(dead.is_empty(), "{} dead cells\n{all}", dead.len());
            // The very press that did nothing: the row where the button begins.
            let mut desk = Desk::sized(true, Some(NOW), 37, 42);
            desk.stand("idle");
            let choice = desk.paths.keep.join("codex-compact/choice.json");
            write_json(&choice, &json!({"mode": "auto"}));
            desk.context();
            let shows = |row: &u16| {
                let (seen, _) = desk.shown_in(18, *row);
                seen.iter().any(|(key, _)| key == "compact-set-ask")
            };
            let row = (0..42).find(shows).unwrap();
            desk.pane.click(18, row);
            desk.still();
            let kept: Value = serde_json::from_slice(&std::fs::read(choice).unwrap()).unwrap();
            assert_eq!(kept["mode"], "suggest");
        },
    );
}

#[test]
fn a_result_can_be_put_away_and_stays_away() {
    alone("a_result_can_be_put_away_and_stays_away", || {
        let mut desk = Desk::new(true, Some(NOW));
        desk.stand("fault");
        desk.click("compact-close");
        desk.rest();
        assert!(!desk.button("card"));
        desk.stand("done");
        assert!(desk.button("card"), "another one is news");
    });
}

// ---------------------------------------------------------------- the real run, for Codex

/// Codex's server as the run sees it: idle, and compacted when it is asked to.
struct Idle {
    asked: Arc<AtomicUsize>,
    rollout: PathBuf,
}
impl Server for Idle {
    fn look(&mut self, _: &str) -> anyhow::Result<Look> {
        Ok(Look {
            status: Status::Idle,
            turn: Some("t2".into()),
            children: 0,
            background: 0,
            queued: 0,
        })
    }
    fn compact_if_idle(
        &mut self,
        _: &str,
        _: Option<&str>,
        compacted: &dyn Fn() -> bool,
    ) -> anyhow::Result<Sent> {
        if compacted() {
            return Ok(Sent::Refused("Codex compacted first"));
        }
        self.asked.fetch_add(1, Ordering::SeqCst);
        line(
            &self.rollout,
            "event_msg",
            json!({"type": "task_started", "turn_id": "c1", "model_context_window": 258_400}),
        );
        line(
            &self.rollout,
            "compacted",
            json!({"message": "", "window_number": 1}),
        );
        tokens(&self.rollout, 52_000.);
        Ok(Sent::Started)
    }
    fn turns(&mut self, _: &str, _: usize) -> anyhow::Result<Vec<Turn>> {
        Ok(vec![])
    }
    fn limit(&mut self, _: &str) -> anyhow::Result<Option<f64>> {
        Ok(None)
    }
    fn untrusted(&mut self, _: &str) -> anyhow::Result<Vec<String>> {
        Ok(vec![])
    }
}
fn line(rollout: &std::path::Path, kind: &str, payload: Value) {
    let at = chrono::DateTime::from_timestamp_millis((paths::now() * 1000.) as i64).unwrap();
    let at = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let line = format!(r#"{{"timestamp":"{at}","type":"{kind}","payload":{payload}}}"#);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(rollout);
    writeln!(file.unwrap(), "{line}").unwrap();
}
fn tokens(rollout: &std::path::Path, used: f64) {
    line(
        rollout,
        "event_msg",
        json!({"type": "token_count", "info":
        {"last_token_usage": {"total_tokens": used}, "model_context_window": 258_400}}),
    );
}
/// A person's turn that ended with `used` tokens in context.
fn turn(rollout: &std::path::Path, id: &str, used: f64) {
    line(
        rollout,
        "event_msg",
        json!({"type": "task_started", "turn_id": id, "model_context_window": 258_400}),
    );
    line(
        rollout,
        "event_msg",
        json!({"type": "item_completed", "turn_id": id,
        "item": {"type": "UserMessage", "content": [{"type": "text", "text": "Now the tests"}]}}),
    );
    for part in [0.98, 0.99, 1.] {
        tokens(rollout, used * part);
    }
    line(
        rollout,
        "event_msg",
        json!({"type": "task_complete", "turn_id": id,
        "last_agent_message": "All tests passed."}),
    );
}

/// Native Auto shows the configured percentage and a manual button, without an unattended RPC.
#[test]
fn native_codex_auto_shows_the_threshold_without_a_countdown() {
    alone(
        "native_codex_auto_shows_the_threshold_without_a_countdown",
        || {
            let mut desk = Desk::new(true, None);
            let day = desk.paths.home.join(".codex/sessions/2026/12/25");
            std::fs::create_dir_all(&day).unwrap();
            std::fs::write(
                desk.paths.home.join(".codex/config.toml"),
                "model_post_turn_compact_threshold_percent = 70\n",
            )
            .unwrap();
            let rollout = day.join(format!("rollout-2026-12-25T09-23-36-{THREAD}.jsonl"));
            let meta = json!({"id": THREAD, "cwd": "/w/demo"});
            line(&rollout, "session_meta", meta);
            turn(&rollout, "t1", 150_000.);
            turn(&rollout, "t2", 190_000.);
            write_json(
                &desk.paths.keep.join("codex-compact/choice.json"),
                &json!({"mode": "auto"}),
            );
            let pid = json!({"pid": std::process::id()});
            write_json(&desk.paths.kept_file("panes", &desk.sid).unwrap(), &pid);
            desk.put(
                json!({"schema": 1, "thread": THREAD, "state": "idle", "stop_at": 1.,
                "rollout": rollout, "codex_home": desk.paths.home.join(".codex")}),
            );
            let count = Arc::new(AtomicUsize::new(0));
            let files = Files::new(&desk.paths, THREAD).unwrap();
            let mut open = |_: &std::path::Path| {
                Ok(Box::new(Idle {
                    asked: count.clone(),
                    rollout: rollout.clone(),
                }) as Box<dyn Server>)
            };
            runner::run(&files, By::Stop, Some("t2"), &Timing::default(), &mut open).unwrap();
            desk.rest();
            assert_eq!(count.load(Ordering::SeqCst), 0);
            assert!(!desk.button("cancel"));
            desk.context();
            assert!(desk.says("Codex compacts at 70%"));
            assert!(desk.says("new threads"));
            assert!(desk.rect("compact-start").is_some());
            desk.picture("codex-auto");
            runner::run(&files, By::Press, None, &Timing::default(), &mut open).unwrap();
            desk.rest();
            assert_eq!(count.load(Ordering::SeqCst), 1);
            let view = desk.pane.rt.state.pane.native_compact(paths::now());
            assert_eq!(view["state"], "done", "{view}");
        },
    );
}

//! The Bridge page as a person meets it, in a full scratch room: what it says, where the cards
//! stand, what a press does. Each case runs in a process of its own, for the panel's settings are
//! read once.
use super::super::super::native_cases::pane_home::{args, repo, NOW};
use super::room;
use crate::{Pane, State};
use csr_engine::companion::render::kitty;
use rune::{Env, Runtime};

const REVIEW: &str = "01a29eb7-e2fa-7e81-8736-9532fddae9c9";
const SHIP: &str = "01a29f10-77aa-7c02-9b1e-1f0c55d0aa41";
const SCOUT: &str = "7be1c0de-0000-4000-8000-00000000a917";
const RANKING: &str = "01a2a000-1111-7e00-8000-00000000501a";
const ALIAS: &str = "9c1f0000-2222-4e00-8000-00000000b01c";
/// The view of the owner's panel, and of 35x30 and 30x40 cells, in points.
const OWNER: (f32, f32) = (556., 979.);
const NARROW: (f32, f32) = (512., 979.);
const TALL: (f32, f32) = (390., 1160.);
const LONG_WAITING_TASK: &str = "Compare every release test against the saved results and report any missing proof before the next installation is approved";
const LONG_OFFER_REASON: &str = "Codex: 96% of its week left, the configured build worker has capacity and all required quota and consent checks are satisfied";

fn long_offer(s: &mut State) {
    s.pane.edition.map.room.helper_offer = Some((
        LONG_WAITING_TASK.into(),
        "sol".into(),
        LONG_OFFER_REASON.into(),
    ));
}

fn alone(name: &str, case: impl FnOnce()) {
    in_look(name, "sage", case)
}

fn in_look(name: &str, look: &str, case: impl FnOnce()) {
    if std::env::var_os("CSR_BRIDGE_CASE").is_some() {
        csr_engine::companion::bridge_view::keep_room_reads(true);
        return case();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("theme::room_export::page_tests::{name}"),
            "--nocapture",
        ])
        .env("CSR_BRIDGE_CASE", "1")
        .env("CSR_RUNE_LAYOUT", "journal")
        .env("CSR_RUNE_HOME", "edition")
        .env("CSR_RUNE_STUDY", "tide")
        .env("CSR_RUNE_THEME", look)
        .env("TZ", "UTC")
        .env("CSR_NO_AGY", "1")
        .env("CSR_NO_DREAMING", "1")
        .env("CSR_NO_AI_NARRATIVES", "1")
        .env_remove("CSR_RUNE_FLOW")
        .env_remove("CSR_RUNE_SNAPSHOT")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said} {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

struct Panel {
    _room: super::Room,
    rt: Runtime<State>,
    h: f32,
}

impl Panel {
    /// The Bridge page of a scratch room, at rest.
    fn open(name: &str, (w, h): (f32, f32)) -> Self {
        let room = room(name);
        kitty::set_cell_override(Some((26, 58)));
        let mut a = args("main", "sess-now", 38, 30);
        a.repo = repo();
        a.frame = false;
        let mut pane = Pane::new(room.paths.clone(), &a);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, 38, 30, Some(NOW));
        let mut rt = Runtime::new(state, crate::view, (w, h), Env::new(true, 1.));
        rt.frame(0.);
        rt.update(|s, _| s.key("g"));
        let mut panel = Self { _room: room, rt, h };
        panel.rest();
        panel
    }
    fn rest(&mut self) {
        for _ in 0..60 {
            self.rt.frame(0.016);
        }
    }
    fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let all = self.rt.elements();
        let found = all
            .iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting);
        found.map(|e| e.rect)
    }
    fn node(&self, key: &str) -> [f32; 4] {
        self.rect(&format!("node-{key}"))
            .unwrap_or_else(|| panic!("no node {key}"))
    }
    fn label(&self, key: &str) -> String {
        let all = self.rt.elements();
        let found = all.iter().find(|e| e.key.as_deref() == Some(key));
        found.and_then(|e| e.label.clone()).unwrap_or_default()
    }
    /// Everything written on the page, one text to a line.
    fn words(&self) -> String {
        let all = self.rt.elements();
        let texts = all.iter().filter(|e| !e.exiting);
        let texts: Vec<String> = texts.filter_map(|e| e.text.clone()).collect();
        texts.join("\n")
    }
    fn says(&self, words: &str) {
        let all = self.words();
        assert!(
            all.contains(words),
            "the page does not say {words:?}:\n{all}"
        );
    }
    fn tap(&mut self, key: &str) {
        let [x, y, w, h] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        // Near the top: an open card has its buttons further down.
        let at = (x + w / 2., y + (h / 2.).min(12.));
        self.rt.pointer_down(at.0, at.1);
        self.rt.frame(0.016);
        self.rt.pointer_up(at.0, at.1);
        self.rest();
    }
    /// Whether a box is wholly between the page's top and the dock.
    fn on_screen(&self, [_, y, _, h]: [f32; 4]) -> bool {
        // Under the title bar: the page does not know what else stands above it.
        y >= 56. && y + h <= self.h - 74.
    }
}

/// A lane's live run was said of every session of that lane: a muted, idle Codex session read
/// "running Quick ranking".
#[test]
fn a_run_is_shown_only_on_the_session_that_owns_it() {
    alone("a_run_is_shown_only_on_the_session_that_owns_it", || {
        let panel = Panel::open("crew", OWNER);
        for (idle, run) in [(SHIP, "Quick ranking"), (SCOUT, "Alias table")] {
            let label = panel.label(&format!("node-{idle}"));
            assert!(!label.is_empty(), "no node {idle}");
            assert!(
                !label.contains(run) && !label.contains("running"),
                "an idle session has another one's run: {label}"
            );
        }
        assert!(panel.label(&format!("node-{SHIP}")).contains("muted"));
        for (worker, run) in [(RANKING, "Quick ranking"), (ALIAS, "Alias table")] {
            let label = panel.label(&format!("node-{worker}"));
            assert!(label.contains(run) && label.contains("working"), "{label}");
        }
    });
}

#[test]
fn the_tree_shows_who_gave_the_work() {
    alone("the_tree_shows_who_gave_the_work", || {
        for size in [OWNER, NARROW, TALL] {
            let panel = Panel::open("crew", size);
            let [lx, ly, lw, lh] = panel.node("sess-now");
            for peer in [REVIEW, SHIP, SCOUT, RANKING] {
                assert!(
                    panel.node(peer)[1] >= ly + lh,
                    "{peer} stands under the lead"
                );
            }
            assert!(lw >= size.0 - 40. && lx <= 20., "the lead spans the top");
            // The Codex session started this run: it stands under it and moved right, with no
            // other session between them.
            let (giver, worker) = (panel.node(REVIEW), panel.node(ALIAS));
            assert!(worker[0] > giver[0] && worker[0] < giver[0] + giver[2]);
            assert!(worker[1] >= giver[1] + giver[3]);
            assert!(
                worker[1] - giver[1] - giver[3] <= 80.,
                "{giver:?} {worker:?}"
            );
            assert!(panel
                .label(&format!("node-{ALIAS}"))
                .contains("works for Review the search order"));
        }
    });
}

#[test]
fn the_first_screen_holds_the_team_and_what_waits() {
    alone("the_first_screen_holds_the_team_and_what_waits", || {
        for size in [OWNER, NARROW] {
            let panel = Panel::open("crew", size);
            for key in ["sess-now", REVIEW, SHIP, SCOUT, RANKING, ALIAS] {
                let at = panel.node(key);
                assert!(
                    panel.on_screen(at),
                    "{size:?}: {key} is off the screen {at:?}"
                );
            }
            let ask = panel.rect("ask-0").expect("the question that waits");
            assert!(panel.on_screen(ask) && ask[1] < panel.node("sess-now")[1]);
        }
    });
}

#[test]
fn the_page_says_what_the_old_page_said() {
    alone("the_page_says_what_the_old_page_said", || {
        let panel = Panel::open("crew", OWNER);
        for words in [
            // The head and what waits.
            "4 sessions · 2 workers · 3 subagents",
            "1 waits for you",
            "Claude 3 · Codex 4 · agy 2",
            "Do we keep the old order when two scores are equal?",
            "Fable weekly at 92%",
            // On the nodes.
            "Asks you",
            "You are here",
            "Check for doubles",
            "2 of 4",
            "Task: Check the search order against the last release",
            "context 19%",
            // The load balancer.
            "Load balancer",
            "Lead: Release 10.1.6",
            "48% left",
            "59% left",
            "Gemini",
            // The architect-class Neon and worker-class Sol have distinct routes.
            "→ Codex Sol",
            "→ Gemini Neon",
            "→ the Claude session",
            "The lead hands over by itself",
            "Today: 4 helpers, 1 Sol, 3 Sonnet.",
            // The turns.
            "For you",
            "Now",
            "Earlier",
            "Claude's turn",
            "working",
            "10:36",
            // The buttons.
            "Where the work stands",
            "Copy invite",
        ] {
            panel.says(words);
        }
        // Names of our own, and a count said twice.
        let all = panel.words();
        let routes = &panel.rt.state.pane.edition.map.room.routes;
        assert!(routes.contains(&("Build".into(), "Codex Sol".into())));
        assert!(routes.contains(&("Architecture".into(), "Gemini Neon".into())));
        for ours in ["lane", "eligible", "milestones done", "margin", "floor"] {
            assert!(!all.contains(ours), "{ours:?} is on the page:\n{all}");
        }
        // `CSR_NO_AGY=1` is set here: the room's written reading, 71% left, must stay hidden.
        assert!(panel._room.paths.keep.join("agy-usage.json").is_file());
        panel.says("no reading");
        assert!(!all.contains("71%"), "{all}");
        // With no reading, only agy fits research, and it is switched off.
        Panel::open("crewunread", OWNER).says("→ agy is off");
        let peer = Panel::open("crewpeer", OWNER);
        peer.says("Browser");
        assert!(peer.label("node-sess-now").contains("under Codex lead"));
    });
}

/// Each number of the first line is a kind of card, and the page has that many of them.
#[test]
fn every_number_on_top_can_be_counted_on_the_page() {
    alone("every_number_on_top_can_be_counted_on_the_page", || {
        for name in ["crew", "crewpeer", "crowd", "three", "nine", "empty", "one"] {
            let panel = Panel::open(name, OWNER);
            let count = panel.rt.state.pane.edition.map.room.count;
            panel.says(&count.people());
            let words = panel.words();
            let chips = |chip: &str| words.lines().filter(|l| *l == chip).count();
            let all = panel.rt.elements();
            let nodes = |start: &str| {
                let labels = all.iter().filter(|e| {
                    let key = e.key.as_deref().unwrap_or("");
                    key.starts_with("node-") && !key.starts_with("node-loose-")
                });
                let labels = labels.filter_map(|e| e.label.clone());
                labels.filter(|l| l.starts_with(start)).count()
            };
            let sessions = nodes("Claude, ") + nodes("Codex, ") + nodes("agy, ");
            assert_eq!(count.workers, chips("Worker"), "{name}");
            assert_eq!(count.sessions + count.workers, sessions, "{name}");
            assert_eq!(count.subagents, nodes("Subagent, "), "{name}");
            let by_vendor: usize = count.by_vendor.iter().sum();
            assert_eq!(by_vendor, count.sessions + count.workers + count.subagents);
        }
    });
}

/// The switch that keeps agy quiet in a test also hides its written reading, so Gemini's week is
/// read from a snapshot here.
#[test]
fn the_load_balancer_has_each_vendors_week() {
    use csr_engine::companion::bridge_view::{map, BridgeGauge, BridgeSnapshot};
    let gauge = |percent, age_seconds| {
        Some(BridgeGauge {
            percent,
            age_seconds,
            resets_at: Some(NOW + 100. * 3600.),
        })
    };
    let mut b = BridgeSnapshot::default();
    b.card.weekly = [gauge(52., 60.), gauge(41., 7200.), gauge(29., 60.)];
    b.card.gemini_five_hour = gauge(1., 60.);
    let weeks = map::build(&b, NOW).room.weeks;
    let said: Vec<_> = weeks.iter().map(|w| (w.name, w.left, &*w.note)).collect();
    assert_eq!(
        said,
        [
            ("Claude", Some(48), "resets in 4d 4h"),
            ("Codex", Some(59), "read 2h ago"),
            ("Gemini", Some(71), "5 hours: 99% left"),
        ]
    );
    let none = map::build(&BridgeSnapshot::default(), NOW).room.weeks;
    assert!(none
        .iter()
        .all(|w| w.left.is_none() && w.note == "no reading"));
}

#[test]
#[ignore = "writes the two panel sizes to CSR_HELPER_SHOTS; run once in each look"]
fn export_load_balancer_card() {
    use rune::{
        render::{Offscreen, Renderer, OFFSCREEN_FORMAT},
        AppSpec, Gpu,
    };
    let folder = std::path::PathBuf::from(std::env::var_os("CSR_HELPER_SHOTS").unwrap());
    let look = std::env::var("CSR_RUNE_THEME").unwrap();
    csr_engine::companion::bridge_view::keep_room_reads(true);
    for (cols, rows, size) in [(35, 30, NARROW), (30, 40, TALL)] {
        let room = room("crew");
        kitty::set_cell_override(Some((26, 58)));
        let mut a = args("main", "sess-now", cols, rows);
        a.repo = repo();
        a.frame = false;
        let mut pane = Pane::new(room.paths.clone(), &a);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(NOW));
        let (fonts, families) = super::super::letters::faces();
        let mut rt = AppSpec {
            fonts,
            families,
            ..AppSpec::without_init("Self-Reflect", size, crate::view)
        }
        .with_state(state)
        .headless_runtime(size, Env::new(true, 2.));
        rt.frame(0.);
        rt.update(|s, _| s.key("g"));
        for _ in 0..60 {
            rt.frame(0.016);
        }
        let gpu = Gpu::headless();
        let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
        let (w, h) = ((size.0 * 2.) as u32, (size.1 * 2.) as u32);
        let target = Offscreen::new(&gpu.device, w, h);
        for part in ["top", "card"] {
            if part == "card" {
                for _ in 0..40 {
                    let all = rt.elements();
                    let card = all
                        .iter()
                        .find(|e| e.key.as_deref() == Some("load-balancer") && !e.exiting)
                        .unwrap()
                        .rect;
                    if card[1] >= 55. && card[1] + card[3] <= size.1 - 74. {
                        break;
                    }
                    rt.wheel_xy(size.0 / 2., size.1 / 2., 0., -40.);
                    for _ in 0..20 {
                        rt.frame(0.016);
                    }
                }
            }
            renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
            image::save_buffer(
                folder.join(format!("{cols}x{rows}-{look}-{part}.png")),
                &target.read(&gpu.device),
                w,
                h,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        }
        for _ in 0..40 {
            rt.wheel_xy(size.0 / 2., size.1 / 2., 0., 60.);
            for _ in 0..5 {
                rt.frame(0.016);
            }
        }
        rt.update(|s, _| long_offer(s));
        for _ in 0..20 {
            rt.frame(0.016);
        }
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
        image::save_buffer(
            folder.join(format!("{cols}x{rows}-{look}-offer.png")),
            &target.read(&gpu.device),
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
}

#[test]
fn a_long_helper_offer_fits_the_row_in_both_looks() {
    use super::super::{letters, set_in, typeface};
    const NAME: &str = "a_long_helper_offer_fits_the_row_in_both_looks";
    for look in ["sage", "moss"] {
        in_look(NAME, look, || {
            for size in [NARROW, TALL] {
                let mut panel = Panel::open("crew", size);
                panel.rt.update(|s, _| long_offer(s));
                panel.rest();
                let row = panel.rect("helper-offer").expect("offer row");
                let body = format!("{LONG_WAITING_TASK} · {LONG_OFFER_REASON}");
                let elements = panel.rt.elements();
                assert!(
                    elements.iter().any(|e| {
                        let [x, y, w, h] = e.rect;
                        !e.exiting
                            && e.key.as_deref() == Some("waiting-dot")
                            && x >= row[0]
                            && x + w <= row[0] + row[2]
                            && y >= row[1]
                            && y + h <= row[1] + row[3]
                            && w <= 6.1
                            && h <= 6.1
                    }),
                    "offer must use the same small dot as the other waiting rows"
                );
                let text = elements
                    .iter()
                    .find(|e| !e.exiting && e.text.as_deref() == Some(body.as_str()))
                    .expect("full offer body");
                let [x, y, w, h] = text.rect;
                let needed = letters::lines(&body, set_in(typeface::VALUE), w);
                assert!(
                    needed > 3 && h >= 18. * needed as f32,
                    "{size:?}: {needed} lines, height {h}"
                );
                assert!(
                    x >= row[0] && x + w <= row[0] + row[2] && y + h <= row[1] + row[3],
                    "{row:?} {:?}",
                    text.rect
                );
            }
        });
    }
}

/// 30 columns by 40 rows wrote "Claude" and "48% left" over each other. Every name, number, note
/// and lead that can stand in the load balancer, at each size of a panel, light and dark.
#[test]
fn no_word_of_the_load_balancer_stands_on_another() {
    use super::super::{letters, set_in, typeface};
    const NAME: &str = "no_word_of_the_load_balancer_stands_on_another";
    let case = || {
        let numbers = [
            (None, "no reading"),
            (Some(0), "resets in 6d 23h"),
            (Some(9), "read 59m ago"),
            (Some(48), "resets in 3d 22h"),
            (Some(100), "5 hours: 100% left"),
            (Some(100), "resets in 59m"),
        ];
        let leads = [
            "No lead yet",
            "Lead: Release 10.1.6",
            "Lead: Review Carbon High brief for the next release of everything",
        ];
        let works = ["Build", "Browser", "Research, images", "Review, install"];
        let whos = [
            "Codex Sol",
            "the Claude session",
            "no Claude session now",
            "no one can take it now",
        ];
        // 30, 35 and 38 cells of 13 points, the widths of the other cases, and a smaller letter.
        // Tall enough for the whole page, so that the dock stands on nothing.
        for wide in [TALL.0, 455., 494., NARROW.0, OWNER.0, 340.] {
            let size = (wide, 3000.);
            let mut panel = Panel::open("crew", size);
            for turn in 0..numbers.len() {
                panel.rt.update(|s, _| {
                    let room = &mut s.pane.edition.map.room;
                    for (i, week) in room.weeks.iter_mut().enumerate() {
                        let (left, note) = numbers[(turn + i) % numbers.len()];
                        (week.left, week.note) = (left, note.into());
                    }
                    room.lead = leads[turn % leads.len()].into();
                    let who = |i: usize| whos[(turn + i) % whos.len()].to_owned();
                    let routes = works.iter().enumerate();
                    room.routes = routes.map(|(i, w)| ((*w).to_owned(), who(i))).collect();
                });
                panel.rt.frame(0.);
                let sheet = panel.rect("load-balancer").unwrap();
                let all = panel.rt.elements();
                let words: Vec<(String, [f32; 4])> = all
                    .iter()
                    .filter(|e| !e.exiting && e.rect[1] >= sheet[1])
                    .filter(|e| e.rect[1] < sheet[1] + sheet[3])
                    .filter_map(|e| Some((e.text.clone()?, e.rect)))
                    .filter(|(text, _)| !text.is_empty())
                    .collect();
                // The heading and the lead, three weeks of three texts, four routes of two.
                assert!(words.len() >= 2 + 9 + 8, "{size:?} {words:?}");
                for (i, (a, ra)) in words.iter().enumerate() {
                    assert!(
                        ra[0] >= sheet[0] && ra[0] + ra[2] <= sheet[0] + sheet[2],
                        "{size:?}: {a:?} {ra:?} leaves the card {sheet:?}"
                    );
                    for (b, rb) in &words[i + 1..] {
                        // Side by side with a gap a person sees, or one under the other.
                        let apart = ra[0] + ra[2] + 4. <= rb[0]
                            || rb[0] + rb[2] + 4. <= ra[0]
                            || ra[1] + ra[3] <= rb[1] + 0.5
                            || rb[1] + rb[3] <= ra[1] + 0.5;
                        assert!(apart, "{size:?}: {a:?} {ra:?} stands on {b:?} {rb:?}");
                    }
                }
                // Names and numbers stand there whole.
                for (text, rect) in &words {
                    let whole = ["Claude", "Codex", "Gemini", "—"].contains(&text.as_str())
                        || (text.ends_with("% left") && !text.starts_with("5 hours"));
                    let wide = letters::width(text, set_in(typeface::ACTION));
                    assert!(!whole || rect[2] + 0.6 >= wide, "{size:?}: {text:?} is cut");
                }
            }
        }
    };
    in_look(NAME, "sage", case);
    if std::env::var_os("CSR_BRIDGE_CASE").is_none() {
        in_look(NAME, "moss", case);
    }
}

#[test]
fn a_press_opens_a_node_where_it_stands() {
    alone("a_press_opens_a_node_where_it_stands", || {
        let mut panel = Panel::open("crew", OWNER);
        let shut = panel.node(ALIAS);
        panel.tap(&format!("node-{ALIAS}"));
        let open = panel.node(ALIAS);
        assert_eq!(
            (open[0], open[1]),
            (shut[0], shut[1]),
            "it stays where it was"
        );
        assert!(open[3] > shut[3] + 60., "it grows");
        let detail = panel.rect("map-detail").expect("its details");
        assert!(detail[1] >= open[1] && detail[1] + detail[3] <= open[1] + open[3] + 1.);
        panel.says("Started by");
        assert!(panel.rect("map-act-0").is_some(), "it can be muted here");
        panel.tap(&format!("node-{ALIAS}"));
        assert_eq!(panel.node(ALIAS), shut);
        // The question opens from the top of the page.
        panel.tap("ask-0");
        assert!(panel.rt.state.pane.edition.detail.is_some());
    });
}

#[test]
fn room_messages_have_two_sides_and_group_marks() {
    alone("room_messages_have_two_sides_and_group_marks", || {
        use csr_engine::companion::bridge_view::map::{MapTurn, Part};
        for width in [390., 455., 494.] {
            let mut panel = Panel::open("crew", (width, 3000.));
            panel.rt.update(|s, _| {
                s.pane.edition.map.room.turns = (0..4)
                    .map(|i| MapTurn {
                        id: format!("fixture-{i}"),
                        part: Part::Now,
                        from: if i < 2 {
                            REVIEW.into()
                        } else {
                            "sess-now".into()
                        },
                        who: if i < 2 { "Codex".into() } else { "You".into() },
                        prompt: if i == 0 {
                            "Short note".into()
                        } else {
                            "Long message about the next review and the remaining work. ".repeat(12)
                        },
                        status: "working".into(),
                        clock: "10:36".into(),
                        ..Default::default()
                    })
                    .collect();
            });
            panel.rest();
            let left = panel.rect("chat-bubble-0").expect("incoming bubble");
            let right = panel.rect("chat-bubble-2").expect("outgoing bubble");
            assert!(left[0] < right[0] && right[0] + right[2] > left[0] + left[2]);
            for i in 0..4 {
                let rect = panel.rect(&format!("chat-bubble-{i}")).unwrap();
                assert!(rect[0] >= 0. && rect[0] + rect[2] <= width);
                assert!(rect[2] <= width * 0.82 && rect[3] <= 100., "{rect:?}");
            }
            assert!(panel.rect("chat-icon-0").is_some());
            for i in 1..4 {
                assert!(panel.rect(&format!("chat-icon-{i}")).is_none());
            }
            for i in [1, 3] {
                assert!(panel.rect(&format!("chat-tail-{i}")).is_some());
            }
            for i in [0, 2] {
                assert!(panel.rect(&format!("chat-tail-{i}")).is_none());
            }
            assert!(panel.rect("waiting-dot").is_some());
        }
    });
}

#[test]
fn conversation_folds_edits_and_opens_their_existing_turn() {
    alone(
        "conversation_folds_edits_and_opens_their_existing_turn",
        || {
            let mut panel = Panel::open("chat", (455., 3500.));
            panel.says("edited 8 files");
            panel.says("Lead moved to Claude");
            panel.says("Compacted");
            panel.says("joined");
            let all = panel.rt.elements();
            let divider = all
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.key.as_deref().is_some_and(|k| k.starts_with("turn-"))
                        && e.label
                            .as_deref()
                            .is_some_and(|l| l.contains("edited 8 files"))
                })
                .expect("the folded edits");
            let key = divider.key.clone().unwrap();
            panel.tap(&key);
            let detail = panel
                .rt
                .state
                .pane
                .edition
                .detail
                .as_ref()
                .expect("the existing turn detail");
            assert!(
                detail.copy.contains("case-0.rs") && detail.copy.contains("case-7.rs"),
                "{}",
                detail.copy
            );
        },
    );
}

#[test]
fn waiting_and_agent_cards_have_no_edge_strips() {
    alone("waiting_and_agent_cards_have_no_edge_strips", || {
        for width in [390., 455., 494.] {
            let panel = Panel::open("crew", (width, 3000.));
            let all = panel.rt.elements();
            for key in [
                "ask-0",
                "node-sess-now",
                "node-sess-now/a1",
                "node-sess-now/g1",
            ] {
                let [x, y, w, h] = panel.rect(key).unwrap_or_else(|| panic!("no {key}"));
                for e in all.iter().filter(|e| !e.exiting) {
                    let [a, b, c, d] = e.rect;
                    let side = c > 0.
                        && c <= 5.
                        && d >= h - 1.
                        && (b - y).abs() <= 1.
                        && ((a - x).abs() <= 1. || (a + c - x - w).abs() <= 1.);
                    let horizontal = d > 0.
                        && d <= 5.
                        && c >= w - 1.
                        && (a - x).abs() <= 1.
                        && ((b - y).abs() <= 1. || (b + d - y - h).abs() <= 1.);
                    assert!(!side && !horizontal, "{key}: edge strip {a},{b},{c},{d}");
                }
            }
        }
    });
}

#[test]
fn a_long_room_opens_with_a_bounded_conversation_and_can_show_every_message() {
    alone(
        "a_long_room_opens_with_a_bounded_conversation_and_can_show_every_message",
        || {
            let mut panel = Panel::open("chat200", (455., 5000.));
            let count = |panel: &Panel| {
                panel
                    .rt
                    .elements()
                    .iter()
                    .filter(|e| {
                        !e.exiting
                            && e.key
                                .as_deref()
                                .is_some_and(|key| key.starts_with("chat-bubble-"))
                    })
                    .count()
            };
            assert!(count(&panel) < 60);
            let more = panel
                .rt
                .elements()
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("more-messages-"))
                })
                .and_then(|e| e.key.clone())
                .expect("earlier messages");
            panel.tap(&more);
            assert!(count(&panel) >= 200, "{} bubbles", count(&panel));
        },
    );
}

#[test]
fn small_large_and_empty_rooms_keep_their_shape() {
    alone("small_large_and_empty_rooms_keep_their_shape", || {
        for size in [OWNER, NARROW, TALL] {
            // The first lines stay clear of the control beside them.
            let crew = Panel::open("crew", size);
            let control = crew.rect("map-layout-control").unwrap();
            let vendors = crew.rect("head-vendors").unwrap();
            assert!(
                vendors[0] + vendors[2] <= control[0] || vendors[1] >= control[1] + control[3],
                "{vendors:?} {control:?}"
            );
            let mut empty = Panel::open("empty", size);
            empty.says("No lead");
            empty.says("→ no one is set up for it");
            assert!(!empty.words().contains("hands over"), "there is no lead");
            // No session id, no room id, and no way to the old page.
            let words = empty.words();
            assert!(!words.contains("r_") && !words.contains("Team sheet"));
            empty.says("No turns in this repository.");
            // The balancer's figures are the limits': a press shows them in full.
            let opens = empty.label("load-balancer");
            assert_eq!(opens, "Load balancer, open Usage");
            empty.tap("load-balancer");
            assert_eq!(empty.rt.state.active(), 4, "{size:?}: Usage is open");
            let crowd = Panel::open("crowd", size);
            crowd.says("12 sessions · 2 workers · 3 subagents");
            let all = crowd.rt.elements();
            let nodes: Vec<[f32; 4]> = all
                .iter()
                .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("node-")))
                .map(|e| e.rect)
                .collect();
            assert!(nodes.len() >= 16);
            for (i, a) in nodes.iter().enumerate() {
                assert!(a[0] >= 0. && a[0] + a[2] <= size.0, "{a:?}");
                for b in &nodes[i + 1..] {
                    let apart = a[0] + a[2] <= b[0] + 0.5
                        || b[0] + b[2] <= a[0] + 0.5
                        || a[1] + a[3] <= b[1] + 0.5
                        || b[1] + b[3] <= a[1] + 0.5;
                    assert!(apart, "{a:?} and {b:?} overlap");
                }
            }
        }
    });
}

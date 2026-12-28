//! The picture panel: the companion pane's facts and its input map, drawn as pictures on the GPU.
//! It is a part of `csr-engine` (`mod picture` in `main.rs`), which starts it for
//! `companion pane --watch`; `companion::panel` chooses between it and the classic panel. The
//! `panel` test target builds this file by itself, as a crate root. So that `crate::deck` and the
//! like mean the same in both, the modules here are `pub(crate)` and `main.rs` names them all.
#[path = "rune_ui/glass.rs"]
pub(crate) mod glass;
#[path = "rune_ui/letters.rs"]
pub(crate) mod letters;
#[cfg(test)]
#[path = "../../tests/support/native_cases.rs"]
mod native_cases;
#[cfg(test)]
#[path = "../../tests/support/window_input.rs"]
mod window_input;
#[cfg(test)]
use window_input::{input, interrupt};
#[path = "rune_ui/story.rs"]
pub(crate) mod story;
#[path = "rune_ui/theme.rs"]
pub(crate) mod theme;
#[cfg(test)]
#[path = "rune_ui/type_proof.rs"]
mod type_proof;
use csr_engine::companion::{
    cli::PaneArgs,
    pane::Pane,
    paths::{self, Paths},
    render::{kitty, text::plain, theme::Theme},
};
use rune::{el, text, AppSpec, Color, Cx, El, Key, KeyEvent, Pixels, Tx, WheelEvent};
use serde_json::json;
use std::{
    env,
    io::Write,
    sync::Arc,
    time::{Duration, Instant},
};
const W: f32 = 484.;
// Keep forty content rows at the default size, including the expanded Bridge summary.
const H: f32 = 964.;
const TOP: f32 = 162.;
const CW: f32 = 11.;
const CH: f32 = 20.;
/// One `CW` by `CH` cell of the old page, in pixels, until the view says how large it is.
const PAGE_CELL: (u32, u32) = (28, 51);
/// The old page's cell in whole pixels, in a room `w` by `h` points with `scale` pixels each. The
/// page is a picture with type in it: drawn at any other size and stretched, the type turns soft.
fn page_cell((cols, rows): (usize, usize), w: f32, h: f32, scale: f32) -> (u32, u32) {
    (
        ((w * scale / cols.max(1) as f32) as u32).max(1),
        ((h * scale / rows.max(1) as f32) as u32).max(1),
    )
}
const NAV: [(&str, &str); 6] = [
    ("Home", "escape"),
    ("Changes", "l"),
    ("Threads", "t"),
    ("Dreams", "d"),
    ("Usage", "v"),
    ("Bridge", "g"),
];
#[path = "rune_ui/pane_mode.rs"]
mod pane_mode;
// The test target has no `main.rs` to start it.
#[cfg(not(test))]
pub(crate) use pane_mode::face as start;
#[path = "rune_ui/reader.rs"]
pub(crate) mod reader;
fn grid(w: f32, h: f32) -> (usize, usize) {
    (
        ((w / CW).round() as usize).clamp(26, 128),
        (((h - TOP) / CH).round() as usize).clamp(14, 90),
    )
}
#[derive(Clone, Default, Debug, PartialEq)]
struct Ink {
    fg: Option<u32>,
    bg: Option<u32>,
    bold: bool,
    dim: bool,
}
struct Run {
    col: usize,
    cells: usize,
    value: String,
    ink: Ink,
}
fn styled(line: &str) -> Vec<Run> {
    use csr_engine::companion::render::text_cards::width;
    let mut runs = Vec::new();
    let mut ink = Ink::default();
    let mut col = 0;
    let mut rest = line;
    loop {
        let (piece, tail) = rest.split_once('\x1b').unwrap_or((rest, ""));
        if !piece.is_empty() {
            let cells = width(piece);
            runs.push(Run {
                col,
                cells,
                value: piece.to_string(),
                ink: ink.clone(),
            });
            col += cells;
        }
        let Some(seq) = tail.strip_prefix('[') else {
            break;
        };
        let Some(end) = seq.find(|x: char| x.is_ascii_alphabetic()) else {
            break;
        };
        rest = &seq[end + 1..];
        if seq.as_bytes()[end] != b'm' {
            continue;
        }
        let mut params = seq[..end]
            .split(';')
            .map(|s| s.parse::<u8>().unwrap_or_default());
        while let Some(code) = params.next() {
            match code {
                0 => ink = Ink::default(),
                1 => ink.bold = true,
                2 => ink.dim = true,
                22 => {
                    ink.dim = false;
                    ink.bold = false
                }
                39 => ink.fg = None,
                49 => ink.bg = None,
                38 | 48 => match params.next() {
                    Some(2) => {
                        if let (Some(r), Some(g), Some(b)) =
                            (params.next(), params.next(), params.next())
                        {
                            let c = Some(u32::from_be_bytes([0, r, g, b]));
                            if code == 38 {
                                ink.fg = c
                            } else {
                                ink.bg = c
                            }
                        }
                    }
                    Some(5) => {
                        params.next();
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    runs
}
struct Surface {
    pixels: Pixels,
    rect: [f32; 4],
    data: Arc<[u8]>,
}
#[path = "rune_ui/deck.rs"]
pub(crate) mod deck;
#[path = "rune_ui/last_look.rs"]
pub(crate) mod last_look;
#[path = "rune_ui/nav.rs"]
pub(crate) mod nav;
// Only clocks for visible artwork opt into the next tick. Capping the
// entire window also delayed the first theme transition after idle.
fn art_rate(setting: Option<&str>) -> u8 {
    setting
        .and_then(|v| v.parse().ok())
        .filter(|v| *v <= 20)
        .unwrap_or(1)
}

pub(crate) fn art_hz() -> u8 {
    static RATE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *RATE.get_or_init(|| art_rate(env::var("CSR_RUNE_AMBIENT_HZ").ok().as_deref()))
}

fn next_art_tick(ms: i64, hz: u8) -> Option<i64> {
    if hz == 0 {
        return None;
    }
    let hz = i64::from(hz);
    let slot = ms.rem_euclid(1000) * hz / 1000;
    Some(ms - ms.rem_euclid(1000) + ((slot + 1) * 1000 + hz - 1) / hz)
}

#[test]
fn artwork_clock_is_bounded_and_reversible() {
    for bad in [None, Some(""), Some("-1"), Some("NaN"), Some("21")] {
        assert_eq!(art_rate(bad), 1);
    }
    assert_eq!(art_rate(Some("0")), 0);
    assert_eq!(next_art_tick(543, 0), None);
    assert_eq!(next_art_tick(543, 1), Some(1000));
    for hz in 1..=20 {
        let mut t = 0;
        for _ in 0..hz {
            let next = next_art_tick(t, hz).unwrap();
            assert!(next > t);
            t = next;
        }
        assert_eq!(t, 1000);
    }
}

struct State {
    reader: reader::Reader,
    art_epoch: Instant,
    art_requested: std::cell::Cell<bool>,
    deck: deck::Deck,
    /// The pages this person came by.
    trail: nav::Trail,
    read_from: usize,
    expanded: Option<usize>,
    full_page: bool,
    chosen: Option<(usize, String)>,
    evidence: Option<(bool, Option<serde_json::Value>)>,
    context_open: bool,
    discovering: bool,
    roster_open: bool,
    /// The "More" page: what Home has no tile for.
    menu_open: bool,
    menu_places: theme::bento::MenuPlaces,
    /// At the foot of a page: how much of it the ground covers, and how long the fade over it is.
    page_end: (f32, f32),
    /// The newest compaction summary, read when its page opened.
    summary: Option<csr_engine::companion::pane::EditionPage>,
    participant: usize,
    captured_team: Option<serde_json::Value>,
    /// The Bridge page's node map: what is folded, open and in focus.
    map: theme::bento::bridge_map::MapState,
    study_seconds: f32,
    compare_gemma: bool,
    visual: Option<story::Visual>,
    look: theme::Look,
    last_look: last_look::LastLook,
    liquid: theme::soft::Liquid,
    settle: theme::soft::Liquid,
    /// Unanswered dreams, oldest first, for Sage's Home tile.
    waiting: Vec<serde_json::Value>,
    /// The dream's card on Home is on the screen, as the last page stood.
    dream_seen: bool,
    classic_theme: Theme,
    pane: Pane,
    navigating: bool,
    cols: usize,
    rows: usize,
    lines: Vec<String>,
    runs: Vec<Vec<Run>>,
    layers: Vec<Surface>,
    last_key: Option<Instant>,
    pressed: Option<u64>,
    retained: Vec<usize>,
    stamp: u64,
    help_open: bool,
    fixed: Option<f64>,
    wheel: f32,
    last: Instant,
    trace: bool,
    notice: Option<&'static str>,
    copied: bool,
    /// How the last press on the title's copy icon went, while the bar says so.
    title_copy: Option<theme::bento::title_copy::Told>,
    /// The last page's picture was left empty: the cards were up.
    unseen: bool,
    /// The old page's cell in a pane, in pixels.
    page_cell: (u32, u32),
}
type HeldRows = std::collections::BTreeMap<usize, (usize, usize, serde_json::Value)>;
impl State {
    // An explicit shader uniform leaves Rune's display clock parked between
    // samples. Zero restores the original continuous shader clock.
    fn artwork(&self, shader: rune::ElementShader, moving: bool) -> rune::ElementShader {
        // Sage is still at rest: its art never drifts.
        if !moving
            || self.look.soft()
            || self.fixed.is_some()
            || env::var_os("CSR_RUNE_STILL").is_some()
        {
            return shader.uniform_f32(0.);
        }
        if art_hz() == 0 {
            return shader.uniform_f32(0.).clock(true);
        }
        self.art_requested.set(true);
        shader.uniform_f32(self.art_epoch.elapsed().as_secs_f32())
    }

    fn new(mut pane: Pane, cols: usize, rows: usize, fixed: Option<f64>) -> Self {
        pane.watch_native_goals();
        if pane.pixels {
            pane.enable_native();
        }
        let classic_theme = pane.theme;
        let mut look = theme::Look::from_env();
        let own = theme::bento::in_pane().then(|| pane.native_panel_dir());
        let last_look = last_look::LastLook::new(own.flatten());
        if look == theme::Look::Sage && env::var_os("CSR_RUNE_THEME").is_none() {
            let switch = env::var(last_look::SWITCH).ok();
            if last_look.dark(switch.as_deref()) {
                look = look.flip();
            }
        }
        if look.soft() {
            last_look.keep(!look.light(), false);
        }
        if look != theme::Look::Classic {
            pane.theme = if look.light() {
                Theme::Light
            } else {
                Theme::Dark
            };
        }
        let mut s = Self {
            reader: reader::Reader::default(),
            art_epoch: Instant::now(),
            art_requested: std::cell::Cell::new(false),
            deck: deck::Deck::default(),
            trail: Default::default(),
            read_from: 0,
            expanded: None,
            full_page: false,
            chosen: None,
            evidence: None,
            context_open: false,
            discovering: false,
            roster_open: false,
            menu_open: false,
            menu_places: Default::default(),
            page_end: (0., 20.),
            summary: None,
            participant: 0,
            captured_team: theme::bento::review_roster(),
            map: Default::default(),
            study_seconds: 0.,
            compare_gemma: false,
            visual: None,
            look,
            last_look,
            liquid: Default::default(),
            settle: Default::default(),
            waiting: Vec::new(),
            dream_seen: true,
            classic_theme,
            pane,
            navigating: false,
            cols,
            rows,
            lines: vec![],
            runs: vec![],
            layers: vec![],
            fixed,
            last_key: None,
            pressed: None,
            retained: Vec::new(),
            stamp: 0,
            help_open: false,
            notice: None,
            wheel: 0.,
            last: Instant::now(),
            trace: env::var_os("CSR_RUNE_TRACE").is_some(),
            copied: false,
            title_copy: None,
            unseen: false,
            page_cell: PAGE_CELL,
        };
        s.draw("init");
        s
    }
    fn set_look(&mut self, next: theme::Look) {
        if self.look == next || self.pane.editing_goal() {
            return;
        }
        if self.look == theme::Look::Classic {
            self.classic_theme = self.pane.theme;
        }
        self.look = next;
        self.pane.theme = if next == theme::Look::Classic {
            self.classic_theme
        } else if next.light() {
            Theme::Light
        } else {
            Theme::Dark
        };
        if next.soft() {
            self.last_look.keep(!next.light(), true);
        }
        self.layers.clear();
        self.pressed = None;
        if self.pane.pixels {
            self.pane.enable_native();
        }
        self.draw("appearance");
    }
    fn now(&self) -> f64 {
        self.fixed.unwrap_or_else(paths::now)
    }
    fn draw(&mut self, reason: &str) {
        let t = Instant::now();
        let now = self.now();
        let material = self.look != theme::Look::Classic && self.pane.pixels;
        // A periodic repaint may split a press. Revalidate only read-only observations.
        // No other action (especially Ask or Bridge) is eligible for a retry.
        let held = (reason == "due" && self.pressed == Some(self.stamp))
            .then(|| (self.pane.ui_mark(), self.pane.native_review_rows()));
        // The cards draw the facts themselves: the old page's picture is wanted only on the full
        // page, and one kept from the cards is empty.
        let unseen = material && theme::bento::enabled() && self.look.journal() && !self.full_page;
        if self.unseen && !unseen {
            self.pane.enable_native();
        }
        self.unseen = unseen;
        // The old page is shown in this view's grid, whose cells have a shape of their own: drawn
        // for the terminal's cell it came out wide and flat.
        let in_pane = theme::bento::in_pane();
        // Only presentation changes may reuse the last data frame. Actions, goal
        // acknowledgements and timed refreshes use the ordinary reading path.
        let cached = self.navigating
            || matches!(
                reason,
                "map"
                    | "map fold"
                    | "map key"
                    | "map layout"
                    | "view evidence"
                    | "duck mode"
                    | "expand dream"
                    | "expand card"
                    | "more"
                    | "close more"
                    | "close summary"
                    | "close participants"
                    | "fold item"
                    | "return to cards"
                    | "fold card"
                    | "return home"
                    | "context collapse"
                    | "context toggle"
                    | "expand home"
                    | "all cards"
                    | "participant"
                    | "team"
                    | "close evidence"
                    | "empty section"
                    | "return to section"
            );
        if in_pane {
            kitty::set_cell_override(Some(self.page_cell));
        }
        let rows =
            csr_engine::companion::render::instrument::with_native_material(material, || {
                csr_engine::companion::render::unseen_page(unseen, || {
                    if cached {
                        if let Some(rows) = self.pane.native_navigation_frame(self.cols, self.rows)
                        {
                            return rows;
                        }
                    }
                    csr_engine::companion::panel::reading(|| {
                        self.pane.frame(self.cols, self.rows, now)
                    })
                })
            });
        if in_pane {
            kitty::set_cell_override(None);
        }
        self.show(rows, held, now);
        self.pane.native_presented(self.now());
        self.last = Instant::now();
        self.step(reason);
        self.traced(reason, t);
    }
    /// The next step of a bridge arrival: only the overlays move. False when there is none.
    fn arrive(&mut self, now: f64) -> bool {
        let material = self.look != theme::Look::Classic && self.pane.pixels;
        let unseen = self.unseen;
        // The landing draws the old page, in the cell `draw` gives it: another one would look
        // like a resize, and the next arrival would be dropped.
        let in_pane = theme::bento::in_pane();
        if in_pane {
            kitty::set_cell_override(Some(self.page_cell));
        }
        let step =
            csr_engine::companion::render::instrument::with_native_material(material, || {
                csr_engine::companion::render::unseen_page(unseen, || self.pane.arrival_frame(now))
            });
        if in_pane {
            kitty::set_cell_override(None);
        }
        let Some(rows) = step else { return false };
        // The cards ring who it came from (`bento::bridge`) from the draw it started in until it
        // lands: the steps between show nothing new, so they draw nothing.
        // The node map runs a light along a line while the arrival lasts, so it draws each step.
        self.map_arrival();
        if self.full_page || self.map_on() || self.pane.arrival_wait(now).is_none() {
            self.show(rows, None, now);
        }
        self.pane.native_presented(now);
        true
    }
    fn show(&mut self, rows: Vec<String>, held: Option<(String, HeldRows)>, now: f64) {
        self.retained.clear();
        self.refresh_deck();
        self.waiting = if theme::bento::edition_enabled() && self.active() == 0 {
            let mut cards = self.pane.native_dreams();
            cards.retain(|d| d["answer"].is_null());
            cards
        } else {
            Vec::new()
        };
        let visual = self.visual.take();
        self.visual = story::prepare(self, visual, now);
        self.lines = rows
            .iter()
            .map(|x| plain(x).replace("\x1b[K", ""))
            .collect();
        self.runs = rows.iter().map(|x| styled(x)).collect();
        let mut old = std::mem::take(&mut self.layers);
        for (i, p) in self.pane.placed.iter().enumerate() {
            let mut rect = [
                p.col as f32 / self.cols as f32,
                p.row as f32 / self.rows as f32,
                p.cols as f32 / self.cols as f32,
                p.rows as f32 / self.rows as f32,
            ];
            let raw = self
                .pane
                .surface
                .as_ref()
                .filter(|_| i == 0 && p.png.is_empty());
            if let Some(frame) = raw.filter(|_| theme::bento::in_pane()) {
                // Its own height, not the rows it reaches into: those would stretch it.
                rect[3] = frame.height as f32 / (self.rows as u32 * self.page_cell.1) as f32;
            }
            let data = raw.map(|x| &x.rgba).unwrap_or(&p.png);
            if let Some(j) = old.iter().position(|v| Arc::ptr_eq(&v.data, data)) {
                let mut layer = old.swap_remove(j);
                layer.rect = rect;
                self.layers.push(layer);
                continue;
            }
            let pixels = if let Some(frame) = raw {
                Pixels::from_shared(frame.width, frame.height, frame.rgba.clone())
            } else {
                let Ok(im) = image::load_from_memory(&p.png) else {
                    continue;
                };
                Pixels::from_rgba(im.width(), im.height(), im.into_rgba8().into_raw())
            };
            self.layers.push(Surface {
                pixels,
                rect,
                data: data.clone(),
            });
        }
        if let Some((before, old)) = held {
            if before == self.pane.ui_mark() && !old.is_empty() {
                let after = self.pane.native_review_rows();
                self.retained.extend(
                    old.into_iter()
                        .filter_map(|(row, item)| (after.get(&row) == Some(&item)).then_some(row)),
                );
            }
        }
        self.stamp += 1;
        for p in self.pane.arrival_overlays() {
            let rect = [
                p.col as f32 / self.cols as f32,
                p.row as f32 / self.rows as f32,
                p.cols as f32 / self.cols as f32,
                p.rows as f32 / self.rows as f32,
            ];
            if let Some(j) = old.iter().position(|v| Arc::ptr_eq(&v.data, &p.png)) {
                let mut layer = old.swap_remove(j);
                layer.rect = rect;
                self.layers.push(layer);
                continue;
            }
            if let Ok(im) = image::load_from_memory(&p.png) {
                let pixels = Pixels::from_rgba(im.width(), im.height(), im.into_rgba8().into_raw());
                self.layers.push(Surface {
                    pixels,
                    rect,
                    data: p.png.clone(),
                });
            }
        }
    }
    fn traced(&self, reason: &str, t: Instant) {
        if self.trace {
            let targets: Vec<_> = self
                .pane
                .acts
                .iter()
                .map(|(r, a)| json!([r, a["key"], a["spans"], a["keys"]]))
                .collect();
            let line = json!({"mark":self.pane.ui_mark(),"notice":self.notice,"copied":self.copied,"seq":self.stamp,"expanded":self.expanded,"full":self.full_page,"evidence":self.evidence.is_some(),"context_open":self.context_open,"details":self.discovering,"dream_page":self.deck.page(),"dream_count":self.deck.cards.len(),"dream_review":self.deck.review.is_some(),"dream_asked":self.deck.current().is_some_and(|d|!d["answer"].is_null()),"roster":self.roster_open,"participant":self.participant,"input":reason,"style":self.look.name(),"size":[self.cols,self.rows],"layers":self.layers.len(),"direct":self.pane.surface.is_some(),"encodes":self.pane.encodes,"rasters":self.pane.rasters,"queries":self.pane.queries(),"data_builds":self.pane.data_builds,"us":t.elapsed().as_micros(),"targets":targets,"hits":self.pane.hit_rows(),"open":self.active(),"status":self.pane.sent.get(3)});
            // A pane's stdout is its picture: a path there takes the lines instead.
            match env::var("CSR_RUNE_TRACE").ok().filter(|t| t.contains('/')) {
                Some(path) => {
                    let file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path);
                    if let Ok(mut file) = file {
                        let _ = writeln!(file, "{line}");
                    }
                }
                None => println!("{line}"),
            }
        }
    }
    fn finish(&mut self, event: &str) {
        if !self.navigating {
            csr_engine::companion::bridge_view::forget_room_reads();
        }
        self.copied = false;
        self.notice = None;
        if theme::bento::in_pane() {
            // The pane's loop takes it, as for the old pane: to this machine's clipboard, and
            // through the terminal for a pane shown on another one.
            self.copied = self.pane.native_copy_waits();
        } else if let Some(copy) = self.pane.take_copy() {
            self.notice = Some("Copy off");
            if !copy.is_empty()
                && env::var_os("CSR_RUNE_COPY").as_deref() == Some(std::ffi::OsStr::new("1"))
            {
                use std::process::{Command, Stdio};
                if let Ok(mut proc) = Command::new("/usr/bin/pbcopy")
                    .stdin(Stdio::piped())
                    .spawn()
                {
                    let sent = proc
                        .stdin
                        .take()
                        .is_some_and(|mut handle| handle.write_all(copy.as_bytes()).is_ok());
                    self.copied = proc.wait().is_ok_and(|o| o.success()) && sent;
                    self.notice = if self.copied {
                        None
                    } else {
                        Some("Copy failed")
                    };
                }
            }
        }
        if let Some(outcome) = self.pane.sent.get(3).and_then(|v| v.as_str()) {
            self.notice = match outcome {
                "Verified" => Some("Draft only"),
                "Refused" => Some("Refused"),
                "Unresolved" => Some("Check draft"),
                _ => self.notice,
            };
        }
        self.draw(event)
    }
    fn active(&self) -> usize {
        let a = &self.pane.instrument_open;
        if a.bridge {
            5
        } else if a.usage {
            4
        } else if a.dreams {
            3
        } else if a.threads {
            2
        } else if a.changes {
            1
        } else {
            0
        }
    }
    fn key(&mut self, k: &str) {
        // First, and only while its card shows the key: it is the one thing with a deadline.
        if self.compact_key(k) {
            return;
        }
        // Any key but these ends the time in which a rating can be taken back.
        if !matches!(k, "u" | "1" | "2" | "3" | "4" | "left" | "right") {
            self.settle_rating(true);
        }
        if self.deck_key(k) {
            return;
        }
        if theme::bento::edition_enabled()
            && self.pane.click_target(0, 0)["popup"] != true
            && self.map_key(k)
        {
            return;
        }
        // Rune's own list and pages: a goal is answered there, not from the old page's menu.
        if theme::bento::edition_enabled()
            && self.pane.native_goals_shown()
            && matches!(k, "enter" | "up" | "down")
        {
            return;
        }
        if theme::bento::edition_enabled() && !self.pane.editing_goal() {
            if self.page_key(k) || self.home_dream_key(k) {
                return;
            }
            if self.pane.click_target(0, 0)["popup"] != true {
                // Any other key leaves the menu and does its own work.
                self.menu_open = false;
                if k != "b" {
                    self.summary = None;
                }
                if self.expanded.is_some() && matches!(k, "1" | "2" | "3" | "4" | "y") {
                    return;
                }
            }
        }
        if theme::bento::enabled()
            && self.active() == 0
            && self.pane.click_target(0, 0)["popup"] != true
        {
            if self.evidence.is_some() {
                if k == "escape" {
                    self.evidence = None;
                    self.draw("close evidence");
                    return;
                }
                if k != "b" {
                    return;
                }
            }
            if k == "escape" && (self.roster_open || self.discovering) {
                self.discovering = false;
                self.roster_open = false;
                self.draw("return home");
                return;
            }
            if k == "escape" && self.context_open {
                self.context_open = false;
                self.draw("context collapse");
                return;
            }
            if self.roster_open && k != "b" {
                return;
            }
            if !self.discovering && matches!(k, "1" | "2" | "3" | "4" | "y") {
                return;
            }
        }
        // The cards have a light and a dark look; the other looks are the old page's.
        let k = if k == "B" && theme::bento::edition_enabled() {
            "b"
        } else {
            k
        };
        if k == "B" && !self.pane.editing_goal() {
            self.set_look(self.look.next());
            return;
        }
        if k == "b" && self.look != theme::Look::Classic && !self.pane.editing_goal() {
            self.set_look(self.look.flip());
            return;
        }
        if (k == "G" || self.pane.native_goals().2) && !self.pane.native_goal_context_current() {
            self.draw("goal source changed");
            return;
        }
        if self.pane.key(k) {
            self.finish("key")
        }
    }
    /// Summary, log and threads are views of their own: the cards belong to the main one.
    fn main_view(&mut self) {
        if self.pane.view != "main" {
            self.pane.key("d");
        }
    }
    fn navigate(&mut self, i: usize, key: &str) {
        let started = Instant::now();
        let before = self.pane.data_builds;
        self.navigating = true;
        self.navigate_inner(i, key);
        self.navigating = false;
        if env::var_os("CSR_RUNE_NAV_TIMING").is_some() {
            eprintln!(
                "rune navigation tab={i} prepared_us={} data_builds={}",
                started.elapsed().as_micros(),
                self.pane.data_builds - before
            );
        }
    }
    fn navigate_inner(&mut self, i: usize, key: &str) {
        if self.pane.editing_goal() {
            return;
        }
        if theme::bento::edition_enabled() {
            self.go(if i == 0 {
                nav::Spot::Home
            } else {
                nav::Spot::Tab(i)
            });
            return;
        }
        if i != 0 && self.active() == i {
            return;
        }
        if theme::bento::enabled() {
            self.evidence = None;
            self.context_open = false;
            self.discovering = false;
            self.roster_open = false;
        }
        if self.pane.click_target(0, 0)["popup"] == true {
            // Out of the goals sheet in one step, from a goal's page too.
            self.pane.native_leave_goal();
            self.key("escape");
            if self.pane.click_target(0, 0)["popup"] == true || i == 0 {
                return;
            }
        }
        self.key(key);
        self.notice = match (i, self.active()) {
            (1, 0) => Some("No changes"),
            (2, 0) => Some("No threads"),
            _ => None,
        };
    }
    fn release_page(&mut self, frame: u64, tx: &mut Tx) {
        let Some(start) = self.pressed.take() else {
            return;
        };
        let Some(p) = tx.press_point() else { return };
        if frame == self.stamp && start == frame {
            self.click(p.x, p.y, p.w, p.h);
            return;
        }
        if start.checked_add(1) != Some(self.stamp)
            || (frame != start && frame != self.stamp)
            || !(0.0..p.w).contains(&p.x)
            || !(0.0..p.h).contains(&p.y)
        {
            return;
        }
        let row = (p.y * self.rows as f32 / p.h).floor() as usize;
        if self.retained.contains(&row) && self.pane.native_open_review_row(row) {
            self.finish("review release")
        }
    }
    fn click(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if !(0.0..w).contains(&x) || !(0.0..h).contains(&y) {
            return;
        }
        if self.pane.native_goals().2 && !self.pane.native_goal_context_current() {
            self.draw("goal source changed");
            return;
        }
        let col = (x * self.cols as f32 / w).floor() as usize;
        let row = (y * self.rows as f32 / h).floor() as usize;
        if self.pane.click(row, col, self.now()) {
            self.finish("pointer")
        }
    }
}
fn label(t: impl Into<String>, sz: f32, wt: f32, c: u32) -> El {
    text(t.into())
        .font(letters::style(sz, wt))
        .color(Color::srgb(c))
}
fn rect(x: f32, y: f32, w: f32, h: f32, r: f32, k: u32) -> El {
    el().absolute(x, y)
        .size(w, h)
        .radius(r)
        .fill(Color::srgb(k))
}
const GOAL_Y: f32 = 81.;
fn goals_card(s: &State, w: f32, light: bool, fg: u32, dim: u32, accent: u32) -> El {
    use csr_engine::companion::render::text::one_line;
    let (list, index, opened) = s.pane.native_goals();
    let room = s.pane.native_goal_room();
    let frame = s.stamp;
    let (face, wash, iris) = if light {
        (0xe7edfa, 0xdbe5fa, 0x4d48a5)
    } else {
        (0x1b273c, 0x263753, 0xb6b5ff)
    };
    let current = list.and_then(|l| l.get(index));
    let dense = w < 445.;
    let meta = match current {
        Some(g) => {
            let scope = g.scope.strip_prefix("release-").unwrap_or(&g.scope);
            let pos = format!("{} of {}", index + 1, list.unwrap_or_default().len());
            format!("{}  ·  {}", one_line(scope, 9), pos)
        }
        None if !room => "Bridge".into(),
        None if list.is_none() => "Unavailable".into(),
        None => "No goals yet".into(),
    };
    let title = match current {
        Some(g) => g.title.as_str(),
        None if !room => "Open Bridge to check your connection",
        None if list.is_none() => "Couldn’t read this room’s goals",
        None => "Open the sheet to declare a goal",
    };
    let busy = s.pane.editing_goal() || (!opened && s.pane.click_target(0, 0)["popup"] == true);
    let hint = if opened {
        "Esc"
    } else if !room {
        "g"
    } else {
        "⇧G"
    };
    let side = if dense { 40. } else { 55. };
    let mut card = rect(12., GOAL_Y, w - 24., 73., 15., face)
        .key("derived-goals")
        .role(if busy { "group" } else { "button" })
        .label(format!("Derived goals, {meta}, {}", one_line(title, 160)));
    if !busy {
        card = card
            .hover_fill(Color::srgb(wash))
            .on_pressing_change(move |s: &mut State, down, _| {
                if down {
                    s.pressed = Some(frame)
                }
            })
            .on_press(move |s: &mut State| {
                // It only opens or closes the sheet: a redraw since the press changes nothing.
                if s.pressed.take().is_none() || s.pane.editing_goal() {
                    return;
                }
                if !s.pane.native_goal_context_current() {
                    s.draw("goal source changed");
                    return;
                }
                s.key(if opened {
                    "escape"
                } else if !room {
                    "g"
                } else {
                    "G"
                });
            })
            .child(
                rect(w - 66., 9., 30., 21., 6., wash)
                    .center()
                    .child(label(hint, 11., 650., iris)),
            );
    }
    let x = side / 2.;
    for (r, c) in [
        (14., iris),
        (12.5, face),
        (9., iris),
        (7.5, face),
        (4., accent),
    ] {
        card = card.child(rect(x - r, 34. - r, 2. * r, 2. * r, r, c));
    }
    card = card
        .child(
            label("Derived goals", if dense { 13. } else { 15. }, 670., fg)
                .absolute(side, if dense { 5. } else { 10. }),
        )
        .child(
            label(meta, if dense { 11. } else { 12. }, 590., iris).absolute(
                if dense { side } else { side + 114. },
                if dense { 22. } else { 12. },
            ),
        );
    if let Some(g) = current {
        let status = match g.status.words() {
            "Unknown" => "Build unverified".to_owned(),
            v => format!("Build · {v}"),
        };
        let x = w - 161.;
        card = card.child(label(status, 11.5, 570., dim).absolute(x, 12.));
    }
    // Let Rune shape and elide full graphemes to the visible width, including fallback fonts.
    card.child(
        label(
            one_line(title, 240),
            if dense { 12.5 } else { 13.5 },
            510.,
            fg,
        )
        .absolute(side, if dense { 41. } else { 36. })
        .size(w - 40. - side, 22.)
        .truncate(),
    )
}
fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Enter does what Space does on every target that Tab reaches.
    cx.press_on_return();
    if s.look != theme::Look::Classic {
        s.art_requested.set(false);
        let root = theme::view(s, cx);
        if s.art_requested.get() {
            if let Some(deadline) = next_art_tick(cx.unix_ms(), art_hz()) {
                let period = env::var("CSR_RUNE_QUIET_MS")
                    .ok()
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0)
                    .clamp(0, 15000);
                let mut next = deadline;
                if period > 1000
                    && s.art_epoch.elapsed() > Duration::from_secs(3)
                    && s.last_key
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(3))
                {
                    next = cx.unix_ms() + period;
                }
                cx.wake_at_unix(next);
            }
        }
        return root;
    }
    let (w, h) = cx.window_size();
    let height = (h - TOP).max(1.);
    let light = matches!(s.pane.theme, Theme::Light);
    let (bg, fg, dim, chip, accent) = if light {
        (0xf5f7f6, 0x172437, 0x526271, 0xd5ebe4, 0x086d60)
    } else {
        (0x0c1520, 0xf0f7f6, 0xa5b6c6, 0x1b393c, 0x7aedd2)
    };
    let frame = s.stamp;
    let mut root =
        el().w_full()
            .h_full()
            .fill(Color::srgb(bg))
            .on_layout(|s: &mut State, [_, _, w, h]| {
                let size = grid(w, h);
                if size != (s.cols, s.rows) {
                    (s.cols, s.rows) = size;
                    s.draw("resize")
                }
            });
    let mut bar = el().absolute(0., 0.).size(w, 41.).window_drag();
    bar = bar.child(theme::soft::mark(28., light).absolute(75., 6.));
    bar = bar.child(
        label(
            if w < 400. && s.notice.is_some() {
                "CSR"
            } else {
                "Self-Reflect"
            },
            16.,
            670.,
            fg,
        )
        .absolute(108., 11.),
    );
    if w > 425. || s.notice.is_some() {
        let status = if let Some(msg) = s.notice {
            msg
        } else if s.copied {
            "Copied"
        } else if s.fixed.is_some() {
            "Studio test"
        } else if env::var_os("CSR_RUNE_SNAPSHOT").is_some() {
            "Snapshot"
        } else {
            "Studio"
        };
        bar = bar.child(label(status, 12., 550., dim).absolute(w - 180., 13.));
    }
    bar = bar.child(
        rect(w - 99., 7., 50., 27., 8., chip)
            .role("button")
            .label("Cycle styles · Shift B")
            .on_press(move |s: &mut State| {
                if frame == s.stamp {
                    s.set_look(s.look.next())
                }
            })
            .center()
            .child(label("Style", 12., 590., accent)),
    );
    bar = bar.child(
        rect(w - 44., 7., 33., 27., 8., chip)
            .role("button")
            .label("Switch appearance")
            .on_press(move |s: &mut State| {
                if frame == s.stamp && !s.pane.editing_goal() {
                    s.key("b")
                }
            })
            .center()
            .child(label(if light { "☾" } else { "☀" }, 16., 550., accent)),
    );
    root = root.child(bar);
    let width = (w - 16.) / NAV.len() as f32;
    for (i, (title, key)) in NAV.into_iter().enumerate() {
        let selected = s.active() == i;
        let name = title;
        root = root.child(
            rect(
                8. + width * i as f32,
                43.,
                width - 2.,
                30.,
                8.,
                if selected { chip } else { bg },
            )
            .key(title)
            .role("button")
            .label(title)
            .hover_fill(Color::srgb(chip))
            .center()
            .on_press(move |s: &mut State| {
                if s.stamp != frame || s.pane.editing_goal() {
                    return;
                }
                s.navigate(i, key)
            })
            .child(label(
                name,
                if w < 370. { 10. } else { 12. },
                610.,
                if selected { accent } else { dim },
            )),
        );
    }
    root = root.child(goals_card(s, w, light, fg, dim, accent));
    let mut page = el()
        .key("csr-page")
        .absolute(0., TOP)
        .size(w, height)
        .role("group")
        .label("Self-Reflect companion")
        .on_pressing_change(move |s: &mut State, down, _| {
            if down {
                s.pressed = Some(frame)
            }
        })
        .on_press(move |s: &mut State, tx: &mut Tx| s.release_page(frame, tx))
        .on_wheel(move |s: &mut State, e: WheelEvent, _| {
            if frame != s.stamp || e.cancelled {
                return false;
            }
            s.wheel -= e.dy / 20.;
            let by = s.wheel.trunc().clamp(-8., 8.) as isize;
            if by != 0 {
                s.wheel -= by as f32;
                s.pane.scroll(by);
                s.finish("scroll")
            }
            true
        });
    for l in &s.layers {
        let [x, y, ww, hh] = l.rect;
        page = page.child(
            el().absolute(x * w, y * height)
                .size(ww * w, hh * height)
                .pixels(&l.pixels),
        );
    }
    let line_h = height / s.rows as f32;
    let pitch = w / s.cols as f32;
    for (i, t) in s.lines.iter().enumerate().take(s.rows) {
        if t.trim().is_empty() {
            continue;
        }
        let y = i as f32 * line_h;
        for run in &s.runs[i] {
            let left = run.col as f32 * pitch;
            if let Some(back) = run.ink.bg {
                page = page.child(rect(left, y, pitch * run.cells as f32, line_h, 0., back));
            }
            if run.value.trim().is_empty() {
                continue;
            }
            let color = run.ink.fg.unwrap_or(if run.ink.dim || i + 1 == s.rows {
                dim
            } else {
                fg
            });
            let wt = if run.ink.bold { 700. } else { 490. };
            page = page.child(
                text(run.value.clone())
                    .absolute(left, y)
                    .font(letters::grid_style(pitch, line_h * 0.85, wt))
                    .color(Color::srgb(color)),
            );
        }
    }
    root.child(page)
}

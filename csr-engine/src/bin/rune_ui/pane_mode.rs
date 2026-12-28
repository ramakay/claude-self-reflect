//! The picture panel in a terminal pane, in the classic pane's place. The pane's loop (`companion::watch`) keeps the lifecycle: one
//! pane per session, wakes, sleep, session follow, herdr events, the error card
//! and input reading. This face only draws the view off-screen, sends what
//! changed (`pane_screen`), and takes clicks and keys.
mod host_cell;
mod host_place;
mod pane_screen;
use super::*;
use csr_engine::companion::{clipboard::CopyEnd, gpu_files, send, watch::Face};
use host_cell::HostCell;
use host_place::Place;
use pane_screen::{Page, Screen};
use rune::render::{Offscreen, Renderer, OFFSCREEN_FORMAT};
use rune::{Env, Gpu, Runtime};
use std::cell::RefCell;
use std::io::Write;

/// The view's logical width in a pane `reported` units wide that takes `screen` points of the
/// display. The pane's pixels are scaled to it, so a larger one makes smaller type and fits more.
/// A narrow pane gets its own width, down to the narrowest the cards hold. From there on the
/// view is a tenth smaller than the pane on the screen: body type, 13 points of the view, is a
/// little over 14 there. (The owner, 2026-12-22: at half as large again too little fits.)
fn layout_width(reported: f32, screen: f32) -> f32 {
    if reported < 402. {
        reported.max(330.)
    } else {
        (screen / 1.11).clamp(402., WIDEST)
    }
}
/// The cards are one column: past this they only grow.
const WIDEST: f32 = 640.;
#[test]
fn a_roomy_pane_fits_more_and_body_type_stays_readable() {
    // Body type on the screen, in points.
    let body = |reported: f32, screen: f32| 13. * screen / layout_width(reported, screen);
    // The owner's panel: 38 columns of 13, a quarter larger on the screen. The width they chose.
    assert_eq!(layout_width(494., 617.5).round(), 556.);
    for (reported, screen) in [
        (402., 402. * 1.25),
        (494., 617.5),
        (520., 650.),
        (432., 540.),
        (500., 500.),
        (952., 1190.),
    ] {
        assert!(
            body(reported, screen) >= 13.,
            "{reported}: {}",
            body(reported, screen)
        );
    }
    // A narrow pane keeps the type it had: its own width, never under 330.
    for reported in [200_f32, 330., 360., 390., 401.] {
        for zoom in [1., 1.25] {
            let was = reported.max(330.);
            assert_eq!(layout_width(reported, reported * zoom), was);
        }
    }
}
const FRAME: Duration = Duration::from_millis(33);
/// Under this many columns herdr's phone layout has split the screen (`phone::COLUMN_UNDER`).
const NARROW: usize = 24;

impl Page {
    fn of(cols: usize, rows: usize, place: Option<Place>) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
            cell: HostCell::now(place),
        }
    }
    /// Points of the screen for each point of the view.
    fn on_screen(self) -> f32 {
        self.view().0 / self.cell.host.display
    }
    fn width(self) -> f32 {
        env::var("CSR_RUNE_PANE_WIDTH")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|w| (240. ..=900.).contains(w))
            .unwrap_or_else(|| {
                let reported = self.cols as f32 * self.cell.points.0 as f32;
                let screen = reported * self.cell.host.scale / self.cell.host.display;
                layout_width(reported, screen)
            })
    }
    /// Device pixels per logical point, and the logical size.
    fn view(self) -> (f32, (f32, f32)) {
        let (w, h) = self.pixels();
        let width = self.width();
        let scale = w as f32 / width;
        (scale, (width, h as f32 / scale))
    }
    /// The logical point at the middle of a terminal cell.
    fn point(self, col: u16, row: u16) -> (f32, f32) {
        let (scale, _) = self.view();
        let (x, y) = self.cell.middle(col, row);
        (x / scale, y / scale)
    }
}

/// All that drawing takes of the GPU, in the order it is let go.
struct Drawing {
    /// Where a page is drawn, and the copy of it the GPU hands back: two pages of pixels. None
    /// while the panel rests.
    target: Option<Offscreen>,
    renderer: Renderer,
    gpu: Gpu,
}
impl Drawing {
    fn new() -> Result<Self, String> {
        // A real one only: a software renderer would take a core for every page.
        let gpu = Gpu::try_for_display_with_requirement(Gpu::instance(), Default::default(), true)
            .map_err(|e| format!("no GPU: {}", e.into_message()))?;
        Ok(Self {
            target: None,
            renderer: Renderer::new(&gpu.device, OFFSCREEN_FORMAT),
            gpu,
        })
    }
}
/// Whether the panel lets the whole GPU go between two motions, and not only its own pictures.
/// Apple's driver takes scratch memory for each GPU core with the first draw (8 to 16 MB each,
/// 700 to 800 MB on 60 cores, whatever the size of the page) and keeps it for over a second after
/// the last one, but no longer than the queue it was taken for. To start again takes 1 ms, and the
/// first page after it about 25 ms more than the next ones. Elsewhere a device takes far longer to
/// make, and holds no such memory.
const LETS_GO: bool = cfg!(target_os = "macos");

struct Painter {
    /// None: let go until the next page is drawn.
    drawing: Option<Drawing>,
    /// When the last page was drawn, until what it needed is given back.
    warm: Option<Instant>,
    /// Turns of the loop since then.
    idle: u8,
    screen: Screen,
    /// Whether the last `paint` had new pixels, not only old pictures to take away.
    drew: bool,
    /// Pages written for a test so far.
    recorded: usize,
    /// The draw list the page on screen was made from, and when.
    made_of: Vec<u8>,
    made_at: Instant,
}
/// How long after the last drawn page the panel keeps what a draw needs. Where the GPU is let go
/// this is only the page as pixels: 19 MB, and to pack and unpack it takes as long as to draw.
const WARM_FOR: Duration = Duration::from_secs(if LETS_GO { 60 } else { 2 });
/// How often a panel in a hidden tab reads its data all the same.
const HIDDEN_BEAT: Duration = Duration::from_secs(60);
/// Everything the cards' picture is made from: each rectangle and glyph, and each shader's inputs.
fn draw_list(rt: &mut Runtime<State>) -> Vec<u8> {
    let core = rt.core_mut();
    let list = &core.instances;
    // SAFETY: an instance is `repr(C)` plain data without padding (the framework uploads these
    // very bytes to the GPU), and the slice is read while the list is borrowed.
    let bytes =
        unsafe { std::slice::from_raw_parts(list.as_ptr().cast::<u8>(), size_of_val(&list[..])) };
    let mut out = bytes.to_vec();
    for shader in core.element_shaders() {
        out.extend_from_slice(&shader.state_hash.to_le_bytes());
        for side in shader.element_rect {
            out.extend_from_slice(&side.to_le_bytes());
        }
    }
    out
}
impl Painter {
    fn new(size: Page) -> Result<Self, String> {
        let mut drawing = Drawing::new()?;
        let (w, h) = size.pixels();
        drawing.target = Some(Offscreen::new(&drawing.gpu.device, w, h));
        Ok(Self {
            drawing: Some(drawing),
            warm: None,
            idle: 0,
            screen: Screen::new(env::var_os("HERDR_PANE_ID").is_some()),
            drew: false,
            recorded: 0,
            made_of: vec![],
            made_at: Instant::now(),
        })
    }
    fn resize(&mut self) {
        if let Some(drawing) = &mut self.drawing {
            drawing.target = None;
        }
        self.clear();
    }
    fn clear(&mut self) {
        self.screen.forget();
        self.made_of.clear();
    }
    /// At rest: give back the group textures the last frames were drawn through. A window's host
    /// does this for its renderer; off-screen nobody else does.
    fn rest(&mut self, rt: &mut Runtime<State>) {
        let core = rt.core_mut();
        let caches = &mut core.text.atlas.resident_caches;
        if let Some(drawing) = self.drawing.as_mut().filter(|_| !LETS_GO) {
            drawing.renderer.trim_unused(caches, &core.images);
            drawing.renderer.trim_spare_to_warm();
        }
    }
    /// A turn of the loop is over. A motion can go on for a second after its last new page: three
    /// turns without one, and the GPU is let go there as well.
    fn quiet(&mut self, rt: &mut Runtime<State>, moving: bool) {
        let Some(at) = self.warm else {
            return;
        };
        self.idle = self.idle.saturating_add(1);
        if LETS_GO && (!moving || (self.idle > 3 && at.elapsed() >= FRAME * 3)) {
            self.let_go(rt);
        }
        if !moving && at.elapsed() >= WARM_FOR {
            self.give_back(rt);
        }
    }
    fn let_go(&mut self, rt: &mut Runtime<State>) {
        if self.drawing.take().is_some() {
            // The next device has none of the letters and none of the pictures kept on this one.
            rt.core_mut().text.atlas.invalidate();
            self.note("let go");
        }
    }
    /// Someone pressed something: a page follows as soon as what it shows is read. Start the GPU
    /// beside that, on the page as it is. Nothing waits for the picture, and nobody sees it.
    fn get_ready(&mut self, rt: &mut Runtime<State>, size: Page) {
        if !LETS_GO || self.drawing.is_some() || !self.screen.holds(size) {
            return;
        }
        // Should it fail, the page that follows says so.
        let Ok(mut drawing) = Drawing::new() else {
            return;
        };
        let device = &drawing.gpu.device;
        let (w, h) = size.pixels();
        let unseen = Offscreen::new(device, w, h);
        (drawing.renderer).render_runtime_to_offscreen(device, &drawing.gpu.queue, &unseen, rt);
        gpu_files::keep_to_this_image();
        self.drawing = Some(drawing);
        self.warm = Some(Instant::now());
        self.idle = 0;
        self.note("ready");
    }
    /// Nothing is drawn for a while: give back all that only a draw needs. The panel is open all
    /// day and draws for a few seconds of it, and this is five to eight pages of pixels, 19 MB
    /// each on a pane of 65 by 32 cells. The next draw makes it again.
    fn give_back(&mut self, rt: &mut Runtime<State>) {
        self.warm = None;
        let core = rt.core_mut();
        let caches = &mut core.text.atlas.resident_caches;
        if let Some(drawing) = &mut self.drawing {
            drawing.target = None;
            drawing.renderer.give_back(true, caches, &core.images);
            drawing.renderer.trim_uploads();
            drawing.renderer.trim_metal_spares_at_rest();
        }
        self.screen.pack();
    }
    /// For tests: one line for each page drawn, and for each time the GPU is let go.
    fn note(&self, line: &str) {
        let Some(path) = env::var_os("CSR_RUNE_PANE_DRAWS") else {
            return;
        };
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
        if let Ok(mut file) = file {
            let _ = writeln!(file, "{:.4} {line}", csr_engine::companion::paths::now());
        }
    }
    /// The bytes that bring the pane up to the runtime's current frame. `moving`: another frame
    /// follows at once.
    fn paint(&mut self, rt: &mut Runtime<State>, size: Page, moving: bool) -> Vec<u8> {
        // The same picture is not drawn again: a draw takes the GPU's scratch memory (`LETS_GO`).
        // The full page shows a bitmap, which the list does not describe, so it is always drawn.
        let made_of = draw_list(rt);
        // Whole-page recovery already clears this key when the screen is worn. The same list
        // on a screen we still hold needs only terminal picture housekeeping.
        let same = self.screen.holds(size) && rt.state.unseen && made_of == self.made_of;
        let check = same && env::var_os("CSR_RUNE_PANE_CHECK").is_some();
        if same && !check {
            return self.screen.settle(moving, Instant::now());
        }
        self.made_of = made_of;
        self.made_at = Instant::now();
        self.warm = Some(self.made_at);
        self.idle = 0;
        let (w, h) = size.pixels();
        let cold = self.drawing.is_none();
        // A GPU that does not answer now fails this draw, and the loop tries again.
        let drawing = (self.drawing)
            .get_or_insert_with(|| Drawing::new().unwrap_or_else(|error| panic!("{error}")));
        let device = &drawing.gpu.device;
        let target = (drawing.target).get_or_insert_with(|| Offscreen::new(device, w, h));
        (drawing.renderer).render_runtime_to_offscreen(device, &drawing.gpu.queue, target, rt);
        let rgba = target.read(device);
        if cold || !self.drew {
            gpu_files::keep_to_this_image();
        }
        let took = self.made_at.elapsed();
        let unchanged = self.screen.holds(size) && rgba == self.screen.last();
        self.note(&format!(
            "page {} {} {:.1} ms",
            if cold { "cold" } else { "warm" },
            if unchanged { "same" } else { "new" },
            took.as_secs_f64() * 1e3,
        ));
        if LETS_GO && !moving {
            // Before the page is packed for the terminal, which may read it slowly.
            self.let_go(rt);
        }
        // For tests: would skipping this draw have hidden a change?
        if check {
            eprintln!("skip {}", if unchanged { "right" } else { "WRONG" });
        }
        if unchanged {
            return self.screen.settle(moving, Instant::now());
        }
        self.record(&rgba, size);
        self.drew = true;
        self.screen.show(rgba, size, moving, Instant::now())
    }
    /// What the terminal may have lost of the parts sent since the last whole page.
    fn mend(&mut self) -> Vec<u8> {
        let now = Instant::now();
        let out = self.screen.mend(now);
        if !out.is_empty() {
            // The page is unpacked: it rests again in a while.
            self.warm = Some(now);
        }
        out
    }
    /// For tests: the page as the terminal is to show it, and every page of a motion.
    fn record(&mut self, rgba: &[u8], size: Page) {
        let (w, h) = size.pixels();
        if let Some(path) = env::var_os("CSR_RUNE_PANE_SHOT") {
            let _ = image::save_buffer(path, rgba, w, h, image::ExtendedColorType::Rgba8);
        }
        if let Some(folder) = env::var_os("CSR_RUNE_PANE_FRAMES") {
            self.recorded += 1;
            let name = format!("{:05}-{w}x{h}.rgb", self.recorded);
            let pixels = rgba.as_chunks::<4>().0.iter();
            let rgb: Vec<u8> = pixels.flat_map(|p| [p[0], p[1], p[2]]).collect();
            let _ = std::fs::write(std::path::Path::new(&folder).join(name), rgb);
        }
    }
}

struct RunePane {
    rt: Runtime<State>,
    /// The pane this panel was opened beside: the only one a press may draft into.
    agent: Option<String>,
    painter: Painter,
    size: Page,
    /// Where the panel starts in the window, and herdr's answer and the width it comes from.
    place: Option<Place>,
    placed_by: (Option<String>, usize),
    placed_at: Instant,
    /// The columns and rows the loop last drew at.
    asked: (usize, usize),
    /// Another tab is in front of this one, by what herdr said last. When the data was last read
    /// all the same, and whether a draw was asked for since.
    hidden: bool,
    beat: Instant,
    missed: bool,
    /// The tab has just come back: the next draw reads anew and is one whole page.
    back: bool,
    /// Whether the ground behind the pictures is the light one. None: not set yet.
    ground: Option<bool>,
    clock: Instant,
    moving_until: Instant,
    /// Motion frames in a row that changed no pixel.
    still: u8,
    /// An arrival's step that showed nothing: the next draw has nothing to do.
    idle_step: bool,
    /// Opt-in latency from a state-changing click until the first prepared terminal update.
    pending_click: Option<Instant>,
    /// What could be pressed in the picture that the last key or click was meant for.
    aimed: Vec<(String, [f32; 4])>,
    /// The page was scrolled since it was last drawn.
    rolling: bool,
    /// The page last sent, and where each target stood on it.
    sent: (Option<crate::nav::Spot>, Vec<Standing>),
    /// The page began to move under the finger: when, and where each target stood before.
    shifted: Option<(Instant, Vec<Standing>)>,
    /// The picture last sent was still a part of that motion.
    shifting: bool,
    /// Since when the pointer rests on one of them.
    over: Option<Instant>,
    /// Tab chose something: Space and Enter are for it.
    tabbed: bool,
}
/// The terminal does not say when the pointer leaves the pane. A mark that long ago is stale.
const POINTED: Duration = Duration::from_secs(5);
/// A target of a page: its place in the tree, its key, what is seen of it, and where it stands
/// however far the page is scrolled.
#[derive(Clone)]
struct Standing {
    path: String,
    key: String,
    seen: [f32; 4],
    rect: [f32; 4],
    at: [f32; 2],
    /// Of an answer on Home: the dream it is for. The next dream's answers take its place.
    dream: String,
}
/// A finger that was on its way when the page began to move comes down this long after it at most.
const SETTLES: Duration = Duration::from_millis(400);
/// Whether anything that stands in both pictures stands in another place now, or is an answer for
/// another dream.
fn moved(was: &[Standing], now: &[Standing]) -> bool {
    was.iter().any(|a| {
        let b = now.iter().find(|b| b.path == a.path);
        let far = |b: &Standing, i: usize| (a.at[i] - b.at[i]).abs() > 3.;
        b.is_some_and(|b| far(b, 0) || far(b, 1) || a.dream != b.dream)
    })
}
/// How far two rectangles share each other, across and down.
fn shared(a: &[f32; 4], b: &[f32; 4]) -> (f32, f32) {
    let along = |i: usize| (a[i] + a[i + 2]).min(b[i] + b[i + 2]) - a[i].max(b[i]);
    (along(0).max(0.), along(1).max(0.))
}
/// The targets that a press on a cell can mean on a page, the likeliest first. The terminal tells
/// the cell alone, and a cell is about as high as a small button: its middle `[x, y]` can lie just
/// beside a button whose word stands in that very cell. The bar lies over the page: from its top
/// edge down only its own tabs answer, and over it only what is seen above it.
fn meant(all: &[Standing], [x, y, w, h]: [f32; 4]) -> Vec<Standing> {
    let tab = |t: &Standing| t.path.contains("pulse-dock");
    let tabs = all.iter().filter(|t| tab(t)).map(|t| t.seen[1]);
    let bar = tabs.fold(f32::MAX, f32::min);
    let can = all.iter().filter(|t| tab(t) == (y >= bar));
    let mut all: Vec<Standing> = can.cloned().collect();
    if y < bar {
        let over = |t: &mut Standing| t.seen[3] = t.seen[3].min(bar - t.seen[1]);
        all.iter_mut().for_each(over);
    }
    all.retain(|t| t.seen[2] > 0. && t.seen[3] > 0.);
    let cell = [x - w / 2., y - h / 2., w, h];
    let size = |r: &[f32; 4]| r[2] * r[3];
    let part = |a: &[f32; 4], b: &[f32; 4]| {
        let (across, along) = shared(a, b);
        across * along
    };
    let on = |r: &[f32; 4]| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3];
    let hit = all.iter().filter(|t| on(&t.seen));
    let hit = hit.min_by(|a, b| size(&a.seen).total_cmp(&size(&b.seen)));
    // A card is ground to what lies on it, also where a part of that reaches past its edge. Two
    // targets side by side keep the middle as the border.
    let ground = |t: &Standing| {
        let under = |g: &Standing| {
            size(&t.seen) < size(&g.seen) && part(&t.seen, &g.seen) > 0.3 * size(&t.seen)
        };
        hit.is_none_or(under)
    };
    // A dream's answer is meant wherever its icon or word shows, of two the one that shows more.
    // The question over it, which opens the dream, gives way: a rating that was meant is worth
    // more than a page that was not.
    let answers = |t: &&Standing| theme::bento::is_dream_answer(&t.key);
    let shows = |t: &Standing| part(&theme::bento::answer_ink(&t.key, t.rect), &cell);
    let gives = |g: &Standing| answers(&g) || g.key == "dream-home-open";
    let free = |t: &&Standing| shows(t) > 0. && (ground(t) || hit.is_some_and(gives));
    let mut likely: Vec<&Standing> = all.iter().filter(answers).filter(free).collect();
    likely.sort_by(|a, b| shows(b).total_cmp(&shows(a)));
    let near = all.iter().filter(|t| ground(t));
    let mut near: Vec<_> = near
        .map(|t| (part(&t.seen, &cell), t))
        .filter(|(part, _)| *part > 0.2 * w * h)
        .collect();
    near.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    likely.extend(near.into_iter().map(|(_, t)| t));
    likely.extend(hit);
    likely.into_iter().cloned().collect()
}
impl RunePane {
    /// Every target as it stands now.
    fn standing(&self) -> Vec<Standing> {
        let all = self.rt.elements().into_iter();
        let targets = all.filter(|e| !e.exiting && (e.focusable || e.role == "button"));
        let dream = theme::bento::home_dream(&self.rt.state);
        let dream = dream.map_or_else(String::new, |d| d["id"].to_string());
        let its = |key: &str| theme::bento::is_dream_answer(key).then(|| dream.clone());
        let stands = targets.map(|e| Standing {
            dream: e.key.as_deref().and_then(its).unwrap_or_default(),
            at: [e.rect[0] + e.scrolled[0], e.rect[1] + e.scrolled[1]],
            path: e.path,
            key: e.key.unwrap_or_default(),
            seen: e.visible,
            rect: e.rect,
        });
        stands.collect()
    }
    /// Where the targets stood before the page moved by itself a moment ago: a finger that was on
    /// its way then still means what stood there. The page can have moved without being sent.
    fn stood(&self) -> Option<&[Standing]> {
        if self.sent.0.as_ref() != Some(&self.rt.state.spot()) {
            return None;
        }
        if let Some((at, was)) = &self.shifted {
            if at.elapsed() < SETTLES {
                return Some(was);
            }
        }
        moved(&self.sent.1, &self.standing()).then_some(&*self.sent.1)
    }
    /// After a page was sent: remember where everything stands, and whether it moved.
    fn note_places(&mut self) {
        let (spot, now) = (Some(self.rt.state.spot()), self.standing());
        let was = std::mem::replace(&mut self.sent, (spot, now));
        if was.0 != self.sent.0 {
            self.shifted = None;
        }
        let on = was.0 == self.sent.0 && moved(&was.1, &self.sent.1);
        // Of a motion of several pictures, the time and what stood before are the first one's.
        if on && !self.shifting {
            let last = self.shifted.take().filter(|(at, _)| at.elapsed() < SETTLES);
            let before = last.map_or(was.1, |(_, before)| before);
            self.shifted = Some((Instant::now(), before));
        }
        self.shifting = on;
    }
    /// The point a press on a cell goes to. None: the page moved under the finger, and what it was
    /// meant for is gone, or is an answer that would now be for another dream.
    fn press_point(&self, col: u16, row: u16) -> Option<(f32, f32)> {
        let (x, y) = self.aim(col, row);
        let Some(stood) = self.stood() else {
            return Some((x, y));
        };
        let was = meant(stood, self.cell(col, row)).into_iter().next()?;
        let now = self.standing().into_iter().find(|t| t.path == was.path)?;
        if was.dream != now.dream {
            return None;
        }
        let lands = |at| self.lands_on(at, &was.path);
        if lands((x, y)) {
            return Some((x, y));
        }
        if theme::bento::is_dream_answer(&was.key) {
            return None;
        }
        let [left, top, w, h] = now.seen;
        Some((left + w / 2., top + h / 2.)).filter(|at| lands(*at))
    }
    /// Whether the end of the dream's card on Home, where its countdown stands, is on the screen.
    fn dream_on_screen(&self) -> bool {
        let all = self.rt.elements();
        let find = |key: &str| {
            let mut live = all.iter().filter(|e| !e.exiting);
            live.find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect)
        };
        let (Some(card), Some(bar)) = (find("open-1"), find("pulse-dock")) else {
            return true;
        };
        let end = card[1] + card[3];
        end - 50. >= 56. && end <= bar[1]
    }
    /// Every target of the page: what it is, and where it stands.
    fn targets(&self) -> Vec<(String, [f32; 4])> {
        let all = self.rt.elements().into_iter();
        let buttons = all.filter(|e| !e.exiting && (e.focusable || e.role == "button"));
        buttons
            .map(|e| {
                let key = e.key.unwrap_or_default();
                (format!("{key}\n{}", e.label.unwrap_or_default()), e.rect)
            })
            .collect()
    }
    /// A terminal cell in points of the view: its middle, how wide it is and how high.
    fn cell(&self, col: u16, row: u16) -> [f32; 4] {
        let (x, y) = self.size.point(col, row);
        let (right, down) = self.size.point(col + 1, row + 1);
        [x, y, right - x, down - y]
    }
    /// Whether a press at this point goes to that target, and not to another one over it.
    fn lands_on(&self, (x, y): (f32, f32), path: &str) -> bool {
        let pick = rune::Pick::new().interactive(true);
        let top = self.rt.element_at_with(x, y, pick);
        // The target or a part of it: `node-a%2Fb` is not a part of `node-a`.
        let part = |rest: &str| rest.is_empty() || rest.starts_with('/');
        top.is_some_and(|top| top.path().strip_prefix(path).is_some_and(part))
    }
    /// The point that a press on a cell goes to, by what it can mean (`meant`).
    fn aim(&self, col: u16, row: u16) -> (f32, f32) {
        let cell = self.cell(col, row);
        let into = |at: f32, from: f32, long: f32| at.clamp(from + 0.4, from + long.max(1.) - 0.4);
        for t in meant(&self.standing(), cell) {
            let [left, top, wide, tall] = t.seen;
            let at = (into(cell[0], left, wide), into(cell[1], top, tall));
            if self.lands_on(at, &t.path) {
                return at;
            }
        }
        // Nothing is meant there. What may lie under the bar takes no press through it.
        let through = |t: &Standing| t.path.contains("pulse-dock") && t.seen[1] <= cell[1];
        if self.standing().iter().any(through) {
            return (-1., -1.);
        }
        (cell[0], cell[1])
    }
    /// The page as the state is now. A layout can draw the state once more; handlers of the page
    /// before that draw take no press.
    fn settled(&mut self) {
        for _ in 0..4 {
            let stamp = self.rt.state.stamp;
            self.rt.update(|_, _| {});
            self.rt.frame(0.);
            if self.rt.state.stamp == stamp {
                break;
            }
        }
    }
    /// The goal's circle or title at a point, by its key.
    #[cfg(test)]
    fn goal_at(&self, x: f32, y: f32) -> Option<String> {
        let hit = self.rt.elements_at(x, y);
        let mut keys = hit.iter().filter_map(|p| p.key());
        keys.find(|k| goal_target(k)).map(str::to_owned)
    }
    /// Whether what lies at a point lights up under the pointer: a goal, or a dream's answer. A
    /// press on an answer is never given again after a redraw, as one on a goal is.
    fn lights_at(&self, x: f32, y: f32) -> bool {
        let hit = self.rt.elements_at(x, y);
        let mut keys = hit.iter().filter_map(|p| p.key());
        keys.any(|k| goal_target(k) || theme::bento::is_dream_answer(k))
    }
    /// Move the framework's focus. The first Tab goes to the first goal that waits for a yes, or
    /// to its title when none does.
    fn tab(&mut self, back: bool) {
        let first = (!self.tabbed)
            .then(|| self.rt.state.pane.native_goal_rows())
            .flatten()
            .and_then(|rows| {
                let row = rows.iter().find(|r| !r.accepted).or(rows.first())?;
                let part = if row.accepted { "read" } else { "yes" };
                Some(format!("goal-{part}-{}", row.goal.id))
            })
            .filter(|key| {
                let all = self.rt.elements();
                all.iter().any(|e| e.key.as_deref() == Some(key))
            });
        self.tabbed = true;
        match first {
            Some(key) => self.rt.update(|_, tx| tx.focus(key, true)),
            None => self.press(Key::Tab, back),
        }
    }
    fn press(&mut self, key: Key, shift: bool) {
        self.rt.key(KeyEvent {
            key,
            mods: rune::Mods {
                shift,
                ..Default::default()
            },
        });
        self.rt.frame(0.);
    }
    /// How much of the element with this key a person sees between the title bar and the bar at
    /// the foot, in points.
    fn seen(&self, key: &str) -> f32 {
        let (_, (_, h)) = self.size.view();
        let (top, foot) = theme::bento::page_band(h);
        let all = self.rt.elements();
        let found = all
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key));
        found.map_or(0., |e| {
            let [_, y, _, tall] = e.rect;
            ((y + tall).min(foot) - y.max(top)).max(0.)
        })
    }
    /// Escape closes what the person sees. What is open out of sight is folded without a word,
    /// and Escape goes on to the page.
    fn forget_unseen(&mut self) {
        // About one line of text.
        const LINE: f32 = 18.;
        if self.rt.state.map_open().is_some() && self.seen("map-detail") < LINE {
            self.rt.state.map_forget();
        }
        if let Some((row, _)) = &self.rt.state.chosen {
            if self.seen(&format!("story-{row}")) < LINE {
                self.rt.state.chosen = None;
            }
        }
    }
    /// Cover the lines of text that the bar at the foot would cut, whole. True when that changed.
    fn trim_foot(&mut self) -> bool {
        // A line this near to the bar counts as cut.
        const NEAR: f32 = 10.;
        const FADE: f32 = 10.;
        let (_, (_, h)) = self.size.view();
        let (_, foot) = theme::bento::page_band(h);
        let all = self.rt.elements();
        if !all.iter().any(|e| e.key.as_deref() == Some("page-end")) {
            return false;
        }
        // Every line that is in sight near the foot: its top and its bottom.
        let mut lines: Vec<(f32, f32)> = vec![];
        for e in all.iter().filter(|e| !e.exiting && e.text.is_some()) {
            let [_, y, _, tall] = e.rect;
            if y >= foot || y + tall < foot - 160. {
                continue;
            }
            let line = e.text_style.as_ref().map_or(tall, |s| s.line_height);
            let count = (tall / line.max(1.)).round().max(1.);
            let line = tall / count;
            let tops = (0..count as usize).map(|n| y + line * n as f32);
            lines.extend(tops.map(|top| (top, top + line)));
        }
        lines.retain(|(top, _)| *top < foot);
        let mut start = foot;
        // What stands beside a covered line is covered with it.
        while let Some(top) = lines
            .iter()
            .filter(|(top, end)| *top < start && (*end > start + 0.5 || *end > foot - NEAR))
            .map(|(top, _)| *top)
            .min_by(f32::total_cmp)
        {
            start = top;
        }
        let over = lines.iter().map(|(_, end)| *end);
        let last = over.filter(|end| *end <= start + 0.5).fold(0., f32::max);
        let end = (foot - start, (start - last).clamp(2., FADE));
        let was = self.rt.state.page_end;
        if (was.0 - end.0).abs() < 0.5 && (was.1 - end.1).abs() < 0.5 {
            return false;
        }
        self.rt.update(move |s, _| s.page_end = end);
        true
    }
    /// After Back, the page stands where it was left: at the turn that was opened, for one.
    fn land(&mut self) {
        use theme::bento::bridge_map::LAST_TURN;
        let Some((list, y)) = self.rt.state.take_landing() else {
            return;
        };
        self.rt
            .update(move |_, tx| tx.scroll_to_instant(list, 0., y));
        self.rt.frame(0.);
        // A turn that was read may stand under another heading now.
        let all = self.rt.elements();
        let there = all.iter().any(|e| e.key.as_deref() == Some(LAST_TURN));
        if there && self.rt.state.map_on() && self.seen(LAST_TURN) < 18. {
            self.rt.update(|_, tx| tx.scroll_key_to(LAST_TURN, 90.));
            self.rt.frame(0.);
        }
    }
    fn stir(&mut self, ms: u64) {
        self.moving_until = Instant::now() + Duration::from_millis(ms);
        self.still = 0;
    }
    fn moving(&self) -> bool {
        Instant::now() < self.moving_until
    }
    /// The herdr tab this panel is in: by the last layout, for a panel that was moved to another
    /// one, else as it was started.
    fn own_tab(&self) -> Option<String> {
        let herdr = self.rt.state.pane.herdr.as_ref();
        let layout = herdr.and_then(|h| h.last_layout()).and_then(|(_, said)| {
            let said: serde_json::Value = serde_json::from_str(&said).ok()?;
            Some(said["result"]["layout"]["tab_id"].as_str()?.to_owned())
        });
        layout.or_else(|| env::var("HERDR_TAB_ID").ok())
    }
    /// A key or the pointer reached the panel: it is in front, whatever was said.
    fn touched(&mut self) {
        self.hidden = false;
        self.painter.get_ready(&mut self.rt, self.size);
    }
    /// Work out where the panel starts, from what the loop last heard of herdr: at once when that
    /// is new, and now and then for the sidebar, which herdr does not tell of.
    fn find_place(&mut self, cols: usize) {
        const AGAIN: Duration = Duration::from_secs(5);
        let herdr = self.rt.state.pane.herdr.as_ref();
        let said = herdr.and_then(|h| h.last_layout());
        let by = (said.as_ref().map(|(_, layout)| layout.clone()), cols);
        if by == self.placed_by && self.placed_at.elapsed() < AGAIN {
            return;
        }
        let from = host_place::Sources {
            var: &|key| env::var(key).ok(),
            read: &|path| std::fs::read_to_string(path).ok(),
        };
        let said = said.as_ref().map(|(me, layout)| (*me, layout.as_str()));
        self.place = host_place::find(said, cols, &from);
        self.placed_by = by;
        self.placed_at = Instant::now();
    }
}
fn goal_target(key: &str) -> bool {
    // A press on a compact button while a page is being sent counts as well: it has a deadline.
    ["goal-yes-", "goal-read-", "compact-"]
        .iter()
        .any(|kind| key.starts_with(kind))
}
impl Face for RunePane {
    fn pane_ref(&self) -> &Pane {
        &self.rt.state.pane
    }
    fn pane(&mut self) -> &mut Pane {
        &mut self.rt.state.pane
    }
    fn arrive(&mut self, now: f64) -> bool {
        let stamp = self.rt.state.stamp;
        let stepped = self.rt.state.arrive(now);
        self.idle_step = stepped && self.rt.state.stamp == stamp;
        if stepped && !self.idle_step {
            self.rt.update(|_, _| {});
        }
        stepped
    }
    fn draw(&mut self, cols: usize, rows: usize, data: bool, fresh: bool) -> Vec<u8> {
        // For tests of the error card: a draw fails while this file is there.
        if env::var_os("CSR_RUNE_PANE_FAIL").is_some_and(|f| std::path::Path::new(&f).exists()) {
            panic!("a test asked this draw to fail");
        }
        // The time of a rating's Undo is over.
        if self.rt.state.undo_left().is_some_and(|left| left.is_zero()) {
            self.rt.update(|s, _| {
                s.settle_rating(true);
            });
        }
        // The bar has said long enough how a copy ended.
        if self.rt.state.copy_left().is_some_and(|left| left.is_zero()) {
            self.rt.update(|s, _| s.title_copy = None);
        }
        // Nobody sees a hidden tab: nothing is laid out, drawn or sent. Its data is read now and
        // then, so that what else hangs on a read (a handoff, a drafted ask) does not wait.
        if self.hidden && !fresh {
            self.moving_until = Instant::now();
            if self.rt.state.pane.native_duck_seen(false) {
                // One look, which ends a countdown that nobody sees any more.
                self.rt.state.pane.native_duck_tick();
            }
            if self.away() {
                self.missed |= data;
            } else {
                self.beat = Instant::now();
                self.missed = false;
                self.rt.update(|s, _| s.draw("due"));
            }
            return Vec::new();
        }
        let threads_active = self.rt.state.reads_room();
        let now = self.rt.state.now();
        if self.rt.state.reader.tick(threads_active, now) {
            self.rt.update(|_, _| {});
        }
        // The duck's countdown: its look, and the cards that say how far it is.
        let in_view = self.rt.state.duck_in_view();
        self.rt.state.pane.native_duck_seen(in_view);
        if self.rt.state.pane.native_duck_wait().is_some() {
            self.rt.state.pane.native_duck_tick();
            self.rt.update(|_, _| {});
        }
        // The compact card's seconds: they move the picture and read nothing else.
        if self.rt.state.compact_tick(data || self.back || self.missed) {
            self.rt.update(|_, _| {});
        }
        let back = std::mem::take(&mut self.back);
        let data = data || back || std::mem::take(&mut self.missed);
        if std::mem::take(&mut self.idle_step)
            && !data
            && !fresh
            && Page::of(cols, rows, self.place) == self.size
            && self.animating().is_none()
        {
            return Vec::new();
        }
        let resized = (cols, rows) != self.asked;
        if resized {
            // Another size is most often another place: the next draw asks herdr again.
            self.asked = (cols, rows);
            self.rt.state.pane.phone.forget();
        }
        if resized {
            self.rt.update(|s, _| s.draw("due"));
        } else if data && !self.rt.update_if(|s, _| s.refresh_usage_at_rest()) {
            self.painter.note("usage data unchanged");
        }
        if self.over.is_some_and(|at| at.elapsed() >= POINTED) {
            self.over = None;
            self.rt.pointer_leave();
        }
        self.find_place(cols);
        let size = Page::of(cols, rows, self.place);
        if size != self.size {
            self.size = size;
            let (scale, logical) = size.view();
            letters::set_on_screen(size.on_screen());
            self.rt.update(|_, _| {});
            self.rt.set_viewport(logical, scale);
            self.painter.resize();
        }
        if fresh {
            self.painter.clear();
            self.stir(1500);
        } else if data && !self.moving() && self.painter.screen.worn(Instant::now()) {
            // Whatever a terminal made of the pictures so far, this puts it right.
            self.painter.clear();
        }
        let dt = self.clock.elapsed().as_secs_f64().min(0.1);
        self.clock = Instant::now();
        // Springs and Sage's one-shot clocks ask for another frame.
        self.land();
        let stamp = self.rt.state.stamp;
        let mut more = self.rt.frame(dt);
        // Laying out can redraw the pane (a new grid): build that before painting.
        if self.rt.state.stamp != stamp {
            self.rt.update(|_, _| {});
            more |= self.rt.frame(0.);
        }
        // What moved while nobody looked is where it was going: one page, not a motion of them.
        for _ in 0..if back { 40 } else { 0 } {
            if !more {
                break;
            }
            more = self.rt.frame(0.1);
        }
        // The Duck's card says how far a dream is only where the dream's own card cannot.
        let seen = self.dream_on_screen();
        if self.rt.state.dream_seen != seen {
            self.rt.update(move |s, _| s.dream_seen = seen);
            more |= self.rt.frame(0.);
        }
        if more && self.moving_until < Instant::now() + FRAME * 3 {
            self.moving_until = Instant::now() + FRAME * 3;
        }
        if self.trim_foot() {
            self.rt.frame(0.);
        }
        self.rolling = false;
        let moving = self.moving();
        let mut paint = self.painter.paint(&mut self.rt, size, moving);
        if data && !moving {
            paint.extend(self.painter.mend());
        }
        self.note_places();
        // For tests: how far the page stands scrolled, at every turn that draws: the cards by
        // their points, the old page by its lines.
        if env::var_os("CSR_RUNE_PANE_DRAWS").is_some() {
            let all = self.rt.elements().into_iter();
            let at = all.map(|e| e.scrolled[1]).fold(0., f32::max);
            let top = self.rt.state.pane.top;
            self.painter.note(&format!("at {at:.0} {top}"));
        }
        if !paint.is_empty() {
            if let Some(started) = self.pending_click.take() {
                eprintln!(
                    "rune click prepared_us={} bytes={}",
                    started.elapsed().as_micros(),
                    paint.len()
                );
            }
        }
        if std::mem::take(&mut self.painter.drew) {
            self.still = 0;
        } else {
            // Nothing asks for a frame and four in a row were the same: at rest.
            self.still = self.still.saturating_add(1);
            if !more && self.still >= 4 {
                self.moving_until = Instant::now();
            }
        }
        if !self.moving() {
            self.painter.rest(&mut self.rt);
        }
        // The ground behind the pictures is the look's own.
        let light = self.rt.state.look.light();
        let ground = fresh || self.ground != Some(light);
        if !ground {
            return paint;
        }
        self.ground = Some(light);
        let bg = if light { "de/e5/e0" } else { "25/2d/2a" };
        let mut out = Vec::new();
        if fresh {
            out.extend_from_slice(b"\x1b]0;CSR\x07\x1b[?25l");
        }
        let _ = write!(out, "\x1b]11;rgb:{bg}\x1b\\");
        out.extend_from_slice(&paint);
        out
    }
    fn click(&mut self, col: u16, row: u16) {
        let started = Instant::now();
        let before = self.rt.state.stamp;
        self.pending_click = None;
        self.touched();
        // On a phone's narrow column a tap anywhere fills the screen, as on the old pane.
        if self.size.cols < NARROW && self.rt.state.pane.native_can_zoom() {
            self.rt.update(|s, _| s.key("z"));
            self.stir(1400);
            return;
        }
        // At rest the tree can be a draw behind the state; its handlers check
        // that, so build it afresh before the press.
        self.settled();
        self.tabbed = false;
        self.aimed = self.targets();
        let Some((x, y)) = self.press_point(col, row) else {
            self.stir(400);
            return;
        };
        let open = self.rt.state.map_open();
        let agent = self.agent.clone();
        send::with_drafts(agent.as_deref(), || {
            self.rt.pointer_down(x, y);
            let stamp = self.rt.state.stamp;
            self.rt.frame(0.016);
            if self.rt.state.stamp != stamp {
                self.settled();
            }
            self.rt.pointer_up(x, y);
            // Run the press now, before the loop redraws the state under it.
            self.rt.frame(0.);
        });
        self.land();
        // Details that open under the edge of the page are brought into view.
        let now_open = self.rt.state.map_open();
        if let Some(node) = now_open.filter(|node| open.as_ref() != Some(node)) {
            self.rt.update(move |_, tx| tx.scroll_into_view(node));
        }
        // What was pressed may be gone: its shade is not left on what stands there next.
        self.rt.pointer_leave();
        self.over = None;
        if self.rt.state.stamp != before && env::var_os("CSR_RUNE_NAV_TIMING").is_some() {
            self.pending_click = Some(started);
        }
        self.stir(1400);
    }
    fn late_click(&mut self, col: u16, row: u16) -> bool {
        let (x, y) = self.aim(col, row);
        // The innermost target there, in that picture and in this one.
        let at = |all: &[(String, [f32; 4])]| {
            let over = all.iter().filter(|(_, [left, top, w, h])| {
                (*left..left + w).contains(&x) && (*top..top + h).contains(&y)
            });
            let least = over.min_by(|(_, a), (_, b)| (a[2] * a[3]).total_cmp(&(b[2] * b[3])));
            least.map(|(name, _)| name.clone())
        };
        let was = at(&self.aimed);
        // A dream's answer is never given again: another dream may stand there now.
        let answer =
            |name: &String| theme::bento::is_dream_answer(name.lines().next().unwrap_or_default());
        let same = was.as_ref().is_some_and(|name| !answer(name)) && was == at(&self.targets());
        if same {
            self.click(col, row);
        }
        same
    }
    fn hover(&mut self, at: Option<(u16, u16)>) {
        if self.hidden {
            return;
        }
        let point = at.map(|(col, row)| self.aim(col, row));
        // Only the goals and a dream's answers say what a click would do: elsewhere a moving
        // pointer draws nothing.
        match point.filter(|(x, y)| self.lights_at(*x, *y)) {
            Some((x, y)) => {
                self.rt.pointer_move(x, y);
                self.over = Some(Instant::now());
            }
            None if self.over.take().is_some() => self.rt.pointer_leave(),
            None => return,
        }
        self.stir(200);
    }
    fn scroll(&mut self, col: u16, row: u16, up: bool) {
        self.touched();
        // A press behind these reports was aimed at the page on screen now: the one before the
        // first of them.
        if !std::mem::replace(&mut self.rolling, true) {
            self.aimed = self.targets();
        }
        let (x, y) = self.size.point(col, row);
        self.rt.wheel_xy(x, y, 0., if up { 40. } else { -40. });
        // The old page (a look without the cards) hears the wheel through a handler of its own,
        // which runs at the next frame and takes nothing for a page drawn since. The loop draws
        // once for a run of reports: without this only the first of them would count there.
        if self.rt.core_mut().wheel_queued(None) {
            self.settled();
        }
        self.painter.note("wheel");
        self.stir(250);
    }
    fn key(&mut self, key: &str) -> bool {
        self.touched();
        self.aimed = self.targets();
        // The cards scroll themselves: the old pane's scroll keys move them as the wheel does.
        let s = &self.rt.state;
        let plain = s.pane.click_target(0, 0)["popup"] != true;
        let page = s.unseen && !s.pane.editing_goal() && (plain || s.pane.native_goals_shown());
        // The node map walks its own tree: Tab, Enter and the arrows are its own there, until
        // Tab goes past its end and the page's own focus takes over.
        let walking = s.map_on() && !self.tabbed;
        if page && walking && matches!(key, "tab" | "shift+tab") {
            if let Some(node) = self.rt.state.map_leave(key) {
                self.rt.update(move |_, tx| tx.focus(node, true));
                self.rt.frame(0.);
                self.press(Key::Tab, key != "tab");
                self.tabbed = true;
                self.stir(400);
                return true;
            }
        }
        if page && !walking {
            match key {
                "tab" | "shift+tab" => {
                    self.tab(key != "tab");
                    self.stir(400);
                    return true;
                }
                " " | "enter" if self.tabbed => {
                    let key = if key == " " {
                        Key::Text(" ".into())
                    } else {
                        Key::Enter
                    };
                    self.press(key, false);
                    self.stir(1400);
                    return true;
                }
                _ if self.tabbed => {
                    self.tabbed = false;
                    self.rt.update(|_, tx| tx.blur());
                }
                _ => {}
            }
        }
        let by = match key {
            "j" | "down" => -60.,
            "k" | "up" => 60.,
            " " => -320.,
            _ => 0.,
        };
        if page && by != 0. {
            let (_, (w, h)) = self.size.view();
            self.rt.wheel_xy(w / 2., h / 2., 0., by);
            self.stir(400);
            return true;
        }
        if key == "escape" && plain {
            self.forget_unseen();
        }
        let mut kept = true;
        let agent = self.agent.clone();
        send::with_drafts(agent.as_deref(), || {
            self.rt.update(|s, _| {
                let popup = s.pane.click_target(0, 0)["popup"] == true;
                // `q` on a plain page ends the pane, as in the old one.
                if key == "q" && !s.pane.editing_goal() && !popup {
                    kept = s.pane.key(key);
                } else if !key.is_empty() {
                    s.key(key);
                }
            })
        });
        self.land();
        if let Some(node) = self.rt.state.map_reveal(key) {
            self.rt.update(move |_, tx| tx.scroll_into_view(node));
        }
        self.stir(1400);
        kept
    }
    fn focused(&mut self, tab: &str) -> bool {
        let Some(mine) = self.own_tab() else {
            return false;
        };
        if tab != mine {
            if !self.hidden {
                self.hidden = true;
                self.beat = Instant::now();
                // Nobody sees its Undo any more.
                self.rt.update(|s, _| {
                    s.settle_rating(true);
                });
            }
            return false;
        }
        // Back in front: the whole page once, under new ids.
        self.hidden = false;
        self.back = true;
        self.painter.clear();
        true
    }
    fn quiet(&mut self) {
        let moving = self.moving();
        self.painter.quiet(&mut self.rt, moving);
    }
    fn away(&self) -> bool {
        self.hidden && self.beat.elapsed() < HIDDEN_BEAT
    }
    fn copied(&mut self, end: CopyEnd) {
        self.rt.update(move |s, _| s.copy_ended(end));
    }
    fn animating(&self) -> Option<Duration> {
        if self.hidden {
            return None;
        }
        if self.moving() {
            return Some(FRAME);
        }
        // After a motion: the sharp page, then the pictures under it.
        let left = self.painter.screen.unfinished(Instant::now());
        let stale = self.over.map(|at| POINTED.saturating_sub(at.elapsed()));
        let reader = (self.rt.state.reads_room() && self.rt.state.reader.pending())
            .then_some(Duration::from_millis(100));
        Some(
            left.into_iter()
                .chain(stale)
                .chain(self.rt.state.undo_left())
                .chain(self.rt.state.copy_left())
                .chain(reader)
                .chain(self.rt.state.pane.native_duck_wait())
                .chain(self.rt.state.compact_wait())
                .min()?
                .max(FRAME),
        )
    }
}

thread_local! {
    static HANDED: RefCell<Option<(Pane, Option<f64>)>> = const { RefCell::new(None) };
}
/// Rune builds its state through a plain function; the loop's pane reaches it here.
fn handed_state() -> State {
    let (mut pane, fixed) = HANDED
        .with(|h| h.borrow_mut().take())
        .expect("the loop hands the pane over before the view is built");
    pane.pixels = true;
    kitty::set_cell_override(None);
    let (cols, rows) = grid(W, H);
    State::new(pane, cols, rows, fixed)
}

/// Build the face over the loop's pane, and draw its first page off-screen: an error, a panic or
/// no answer here means this machine cannot draw it (`companion::panel`).
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn face(pane: Pane, args: &PaneArgs) -> Result<Box<dyn Face>, String> {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((35, 30));
    // Where it starts is known after herdr's first answer: the first draw sizes it again.
    let size = Page::of(cols as usize, rows as usize, None);
    let paths = csr_engine::companion::paths::Paths::from_env();
    let mut face = built(pane, args.now, args.agent.clone(), size)?;
    face.rt.state.reader = super::reader::Reader::new(&paths.keep, &args.repo);
    face.first_page()?;
    Ok(Box::new(face))
}
impl RunePane {
    #[cfg_attr(test, allow(dead_code))]
    fn first_page(&mut self) -> Result<(), String> {
        self.rt.frame(0.);
        self.painter.paint(&mut self.rt, self.size, false);
        let page = self.painter.screen.last().as_chunks::<4>().0;
        // A page has type on it: one colour all over is a GPU that says yes and draws nothing.
        if page.iter().all(|p| Some(p) == page.first()) {
            return Err("the GPU drew an empty page".into());
        }
        // The terminal has none of this yet.
        self.painter.screen = Screen::new(env::var_os("HERDR_PANE_ID").is_some());
        self.painter.clear();
        Ok(())
    }
}
fn built(
    pane: Pane,
    fixed: Option<f64>,
    agent: Option<String>,
    size: Page,
) -> Result<RunePane, String> {
    let (scale, logical) = size.view();
    letters::set_on_screen(size.on_screen());
    HANDED.with(|h| *h.borrow_mut() = Some((pane, fixed)));
    let (fonts, families) = letters::faces();
    let mut rt = rune::App::new(AppSpec {
        fonts,
        families,
        ..AppSpec::new("Self-Reflect", (W, H), handed_state, view)
    })
    .headless_runtime(logical, Env::new(true, scale));
    // High-DPI terminal links can accumulate many megabytes of intermediate
    // frames. Use Rune's built-in instant transitions on reduced-motion panes.
    if env::var("CSR_RUNE_STILL").as_deref() == Ok("1") {
        rt.set_system_reduced_motion(true);
    }
    Ok(RunePane {
        rt,
        agent,
        painter: Painter::new(size)?,
        size,
        place: None,
        placed_by: (None, 0),
        placed_at: Instant::now(),
        asked: (size.cols, size.rows),
        hidden: false,
        beat: Instant::now(),
        missed: false,
        back: false,
        ground: None,
        clock: Instant::now(),
        moving_until: Instant::now() + Duration::from_millis(1500),
        still: 0,
        idle_step: false,
        pending_click: None,
        aimed: vec![],
        rolling: false,
        sent: Default::default(),
        shifted: None,
        shifting: false,
        over: None,
        tabbed: false,
    })
}

#[cfg(test)]
#[path = "compact_cases.rs"]
mod compact_cases;
#[cfg(test)]
#[path = "goal_cases.rs"]
mod goal_cases;
#[cfg(test)]
#[path = "row_cases.rs"]
mod row_cases;
#[cfg(test)]
#[path = "target_cases.rs"]
mod target_cases;
#[cfg(test)]
#[path = "title_cases.rs"]
mod title_cases;
#[cfg(test)]
#[path = "title_told_cases.rs"]
mod title_told_cases;

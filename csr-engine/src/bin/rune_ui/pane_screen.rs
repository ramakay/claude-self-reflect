//! What the terminal shows of a `--pane` panel, and the bytes that change it.
//!
//! One change is one picture: the part of the page that differs, under an id of its own, placed
//! above all the others. Until its last byte is in, the terminal goes on showing what it had, so
//! no frame is a mix of two pages.
//!
//! The picture below may not leave in the same breath. herdr sends the terminal its deletions
//! first and the new pixels after them, whatever order the panel wrote; and when the terminal
//! reads slowly it folds several of the panel's frames into one. So a covered picture stays for
//! `GRACE`, which is longer than such a fold.
//!
//! An id that leaves is overwritten with one clear pixel, where it stands, and then deleted. Warp
//! keeps the pixels of every id it was ever sent, up to 320 MB for all its windows, and drops the
//! oldest first: that could be a page at rest in another panel.
//!
//! **No id is used twice, and none is moved.** herdr moves a pane's pictures by placing them again
//! under their ids, and Warp then keeps the old spot as well (Warp's `image_map.rs`,
//! `ImageMap::place`: the new spot is added and the old one is not taken out; `evict_placement`
//! clears only the newest). From then on whatever is sent under that id shows at both spots. The
//! panel had 32 ids that it used in turn, and it parked each at its first cell when it left. After
//! the owner's pane moved by one column, old tiles stood at the old first cell, and a second copy
//! of the page lay one column to the right, on top of the real one. An id that is never used
//! again has nothing to show at an old spot.
use super::host_cell::HostCell;
use base64::{engine::general_purpose::STANDARD, Engine};
use csr_engine::companion::render::kitty;
use std::fmt::Write;
use std::time::{Duration, Instant};

/// How long a covered picture stays under the new one.
const GRACE: Duration = Duration::from_millis(300);
/// The ids of older builds: the old panel's two for each row or tile, and the first Rune's 32.
const OLD_IDS: [std::ops::RangeInclusive<u32>; 2] = [1..=512, 1001..=1032];
/// The lowest id this panel takes.
const FIRST_ID: u32 = 1033;
/// A process starts at this many ids for each second of the clock, so that it starts above an
/// earlier one: that would have had to send this many pictures a second all its life. The clock
/// starts again after `SECONDS`, below what an id can hold.
const IDS_A_SECOND: u64 = 32;
const SECONDS: u64 = 100_000_000;
/// The most pictures on screen or on their way out. More: the terminal is far behind.
const LIVE: usize = 64;
/// Pictures side by side on the page before one is sent in the place of several.
const PARTS: usize = 12;
/// The most bytes of pixels one moving picture may hold. Above it, fewer pixels are sent and the
/// sharp page follows when the motion ends. Warp takes in about 40 MB of pixels a second: at 2.9
/// MB a picture the motion was 14 pictures a second, at 2.1 MB and under it is 19 and more.
const MOVING_BYTES: usize = 2_100_000;
/// Under the text, and above the line where kitty puts pictures behind cell colours. A second of
/// motion takes 30 steps up.
const LOWEST: i32 = -1_000_000_000;

/// A block of cells: its left, top, right and bottom edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}
impl Area {
    fn covers(self, other: Area) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }
    fn and(self, other: Area) -> Area {
        Area {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
    fn cells(self) -> usize {
        (self.right - self.left) * (self.bottom - self.top)
    }
}

struct Shown {
    id: u32,
    area: Area,
    /// Sent with fewer pixels than its cells cover, or from half a pixel: not sharp yet.
    coarse: bool,
    /// Since when newer pictures hide all of it.
    covered: Option<Instant>,
    /// Since when it is one clear pixel.
    cleared: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Page {
    pub cols: usize,
    pub rows: usize,
    pub cell: HostCell,
}
impl Page {
    pub fn pixels(self) -> (u32, u32) {
        let (w, h) = self.cell.at(self.cols, self.rows);
        (w.max(1), h.max(1))
    }
    fn whole(self) -> Area {
        Area {
            left: 0,
            top: 0,
            right: self.cols,
            bottom: self.rows,
        }
    }
    /// The pixels an area covers: left, top, right, bottom.
    fn span(self, area: Area) -> [usize; 4] {
        let (w, h) = self.pixels();
        let x = |col| match col {
            0 => 0,
            col if col >= self.cols => w as usize,
            col => self.cell.at(col, 0).0 as usize,
        };
        let y = |row| match row {
            0 => 0,
            row if row >= self.rows => h as usize,
            row => self.cell.at(0, row).1 as usize,
        };
        [x(area.left), y(area.top), x(area.right), y(area.bottom)]
    }
    /// The smallest block of cells that holds the pixels `[left, top, right, bottom]` and starts
    /// and ends on whole pixels, or at the panel's own edge.
    fn around(self, pixels: [usize; 4]) -> Area {
        let (across, down) = self.cell.grain();
        let (col, row) = self.cell.first();
        // The cells a cut may be made at: the first whole one, and every `grain` cells after it.
        let snap = |from: usize,
                    to: usize,
                    first: usize,
                    grain: Option<usize>,
                    end: usize,
                    at: &dyn Fn(usize) -> usize| {
            let Some(grain) = grain else {
                return (0, end);
            };
            let cuts = || (first..end).step_by(grain);
            let start = cuts().take_while(|n| at(*n) <= from).last();
            let stop = cuts().find(|n| *n > 0 && at(*n) >= to);
            (start.unwrap_or(0), stop.unwrap_or(end))
        };
        let x = |col| self.cell.at(col, 0).0 as usize;
        let y = |row| self.cell.at(0, row).1 as usize;
        let (left, right) = snap(pixels[0], pixels[2], col, across, self.cols, &x);
        let (top, bottom) = snap(pixels[1], pixels[3], row, down, self.rows, &y);
        Area {
            left,
            top,
            right,
            bottom,
        }
    }
    /// `area` in blocks that each start on a whole pixel, but for the narrow ones at the panel's
    /// left and top edge, where only the ground and its shade are. One block when it does already.
    /// The narrow ones go first and reach one cell under the others: they end half a pixel short
    /// of a whole one, and what is behind the panel would show there as a line.
    fn blocks(self, area: Area) -> Vec<Area> {
        let (col, row) = self.cell.first();
        let cut = |from: usize, to: usize, first: usize| {
            if from < first && first < to {
                vec![(from, first + 1), (first, to)]
            } else {
                vec![(from, to)]
            }
        };
        let across = cut(area.left, area.right, col);
        let mut blocks = Vec::new();
        for (top, bottom) in cut(area.top, area.bottom, row) {
            blocks.extend(across.iter().map(|&(left, right)| Area {
                left,
                top,
                right,
                bottom,
            }));
        }
        blocks
    }
}

/// The boxes around every pixel that differs, one for each run of such rows: left, top, right,
/// bottom.
fn changed(old: &[u8], new: &[u8], width: usize) -> Vec<[usize; 4]> {
    let stride = width * 4;
    let mut out: Vec<[usize; 4]> = Vec::new();
    for (y, (a, b)) in old
        .chunks_exact(stride)
        .zip(new.chunks_exact(stride))
        .enumerate()
    {
        if a == b {
            continue;
        }
        if out.last().is_none_or(|run| run[3] < y) {
            out.push([width, y, 0, y]);
        }
        let differs = |x: &usize| a[x * 4..x * 4 + 4] != b[x * 4..x * 4 + 4];
        let run = out.last_mut().expect("just made");
        run[0] = (0..run[0]).find(differs).unwrap_or(run[0]);
        let right = (run[2]..width).rev().find(differs);
        (run[2], run[3]) = (right.map_or(run[2], |x| x + 1), y + 1);
    }
    out
}

/// One block around all of them, or a few when most of that one would be what did not change: two
/// small things that move at the two ends of a page are not a page. Blocks less than two rows
/// apart stay together.
fn apart(mut areas: Vec<Area>) -> Vec<Area> {
    let Some(all) = areas.iter().copied().reduce(Area::and) else {
        return areas;
    };
    areas.sort_by_key(|area| area.top);
    let mut blocks: Vec<Area> = Vec::new();
    for area in areas {
        match blocks.last_mut() {
            Some(block) if area.top < block.bottom + 2 => *block = block.and(area),
            _ => blocks.push(area),
        }
    }
    while blocks.len() > 3 {
        let gap = |i: &usize| blocks[i + 1].top - blocks[*i].bottom;
        let near = (0..blocks.len() - 1).min_by_key(gap).expect("two or more");
        let next = blocks.remove(near + 1);
        blocks[near] = blocks[near].and(next);
    }
    if blocks.iter().map(|b| b.cells()).sum::<usize>() * 4 > all.cells() * 3 {
        return vec![all];
    }
    blocks
}
/// The parts that one picture is to replace. One that lies under others and holds a few of them
/// can stay, as the page below stays: something small that moves on it needs only its own place.
fn worth_joining(parts: Vec<Area>) -> Vec<Area> {
    let holds = |a: &Area| parts.iter().any(|b| a != b && a.covers(*b));
    let small: Vec<Area> = parts.iter().filter(|a| !holds(a)).copied().collect();
    if (parts.len() - small.len()) * 3 > PARTS {
        return parts;
    }
    small
}

/// The pixels of `[left, top, right, bottom]` without their alpha, each `step` by `step` block as
/// its mean. Returns the pixels, the width and the height.
fn cut(
    rgba: &[u8],
    width: usize,
    [left, top, right, bottom]: [usize; 4],
    step: usize,
) -> (Vec<u8>, usize, usize) {
    let (w, h) = ((right - left).div_ceil(step), (bottom - top).div_ceil(step));
    let mut out = vec![0; w * h * 3];
    if out.is_empty() {
        return (out, w, h);
    }
    let row = |y: usize| &rgba[(y * width + left) * 4..(y * width + right) * 4];
    // Rows first, then blocks of the sums: a motion does this to 5 million pixels for each page.
    let mut sums = vec![0_u16; if step == 1 { 0 } else { (right - left) * 4 }];
    for (block, line) in out.chunks_exact_mut(w * 3).enumerate() {
        let line = line.as_chunks_mut::<3>().0;
        if step == 1 {
            for (to, p) in line.iter_mut().zip(row(top + block).as_chunks::<4>().0) {
                *to = [p[0], p[1], p[2]];
            }
            continue;
        }
        sums.fill(0);
        for y in top + block * step..(top + (block + 1) * step).min(bottom) {
            for (sum, value) in sums.iter_mut().zip(row(y)) {
                *sum += u16::from(*value);
            }
        }
        // A block at the right or the bottom edge can be smaller.
        let down = step.min(bottom - top - block * step) as u32;
        for (to, pixels) in line.iter_mut().zip(sums.chunks(step * 4)) {
            let pixels = pixels.as_chunks::<4>().0;
            let n = pixels.len() as u32 * down;
            for (i, to) in to.iter_mut().enumerate() {
                let sum: u32 = pixels.iter().map(|p| u32::from(p[i])).sum();
                *to = ((sum + n / 2) / n) as u8;
            }
        }
    }
    (out, w, h)
}

/// A picture one pixel short, across or down, with its last column or row once more. Pixels moved
/// to meet the screen's (`HostCell::at`) leave it that short.
fn widen(
    rgb: Vec<u8>,
    (w, h): (usize, usize),
    (across, down): (usize, usize),
) -> (Vec<u8>, usize, usize) {
    if (across, down) == (w, h) || across < w || down < h || w == 0 || h == 0 {
        return (rgb, w, h);
    }
    let mut out = Vec::with_capacity(across * down * 3);
    for row in 0..down {
        let row = &rgb[row.min(h - 1) * w * 3..][..w * 3];
        out.extend_from_slice(row);
        for _ in w..across {
            out.extend_from_slice(&row[(w - 1) * 3..]);
        }
    }
    (out, across, down)
}

/// How many pixels, across and down, one pixel of a moving picture stands for.
fn step([left, top, right, bottom]: [usize; 4]) -> usize {
    let bytes = (right - left) * (bottom - top) * 3;
    (1..4)
        .find(|n| bytes / (n * n) <= MOVING_BYTES)
        .unwrap_or(4)
}

/// The terminal shows each pixel mixed with `lean` of the one on its left (`HostCell::lean`).
/// Change the picture so that the mix is the pixel that was drawn. Only a step from near white to
/// near black asks for more than a pixel can hold, and keeps a trace of the mix.
fn straighten(rgb: &mut [u8], width: usize, lean: f32) {
    if lean <= 0. || width == 0 {
        return;
    }
    let share = 1. / (1. - lean);
    for row in rgb.chunks_exact_mut(width * 3) {
        // The first pixel has none on its left and is mixed with itself.
        let mut left = [row[0], row[1], row[2]].map(f32::from);
        for pixel in row.as_chunks_mut::<3>().0 {
            for (value, left) in pixel.iter_mut().zip(&mut left) {
                *left = ((f32::from(*value) - lean * *left) * share)
                    .round()
                    .clamp(0., 255.);
                *value = *left as u8;
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Screen {
    page: Option<Page>,
    /// Bottom to top.
    shown: Vec<Shown>,
    /// Pictures placed so far: each new one goes one higher.
    placed: i32,
    /// The first id of this process, and the next one. 0: none yet.
    born: u32,
    next: u32,
    /// The page as the terminal shows it once every picture is in.
    last: Vec<u8>,
    /// `last` while the page rests, packed: 19 MB of pixels are well under one. Empty: `last`
    /// itself is there, or nothing is.
    packed: Vec<u8>,
    /// Pictures of an earlier process may be on screen since then.
    strangers: Option<Instant>,
    in_herdr: bool,
    /// When the whole page was last sent, and since when parts stand on it that went out only once.
    whole_at: Option<Instant>,
    patched: Option<Instant>,
}
/// How long parts may stand on a page before their place is sent again, and how long a page may
/// stand at all. The terminal can lose or misplace a picture, and it does not say so. A whole page
/// is up to 20 MB on its way out: with one a minute for a clock that moved, that was most of the
/// work of a panel at rest.
const REPAIR: Duration = Duration::from_secs(60);
const RENEW: Duration = Duration::from_secs(300);
impl Screen {
    pub fn new(in_herdr: bool) -> Self {
        Self {
            in_herdr,
            ..Self::default()
        }
    }
    /// The terminal may hold nothing of this panel, or something else: send it all again.
    pub fn forget(&mut self) {
        self.last = Vec::new();
        self.packed = Vec::new();
    }
    /// Whether the terminal has the whole page.
    pub fn holds(&self, page: Page) -> bool {
        self.page == Some(page) && !(self.last.is_empty() && self.packed.is_empty())
    }
    pub fn last(&mut self) -> &[u8] {
        self.unpack();
        &self.last
    }
    /// The page rests: keep its pixels packed until they are needed.
    pub fn pack(&mut self) {
        if self.last.is_empty() {
            return;
        }
        if let Ok(mut packed) = zstd::bulk::compress(&self.last, 1) {
            // It comes in a buffer for pixels that do not pack at all.
            packed.shrink_to_fit();
            self.packed = packed;
            self.last = Vec::new();
        }
    }
    /// The bytes it keeps of the page.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.last.capacity() + self.packed.capacity()
    }
    fn unpack(&mut self) {
        if self.packed.is_empty() {
            return;
        }
        let (w, h) = self.page.map_or((0, 0), Page::pixels);
        // Should it ever fail, the page is sent whole, as after `forget`.
        self.last =
            zstd::bulk::decompress(&self.packed, w as usize * h as usize * 4).unwrap_or_default();
        self.packed = Vec::new();
    }
    /// Whether the page is due to be sent whole once more, whatever is on screen.
    /// Inside herdr, an unpatched single whole-page picture is never dropped on its own,
    /// so skip 20 MB periodic full-screen wipes unless partial patches accumulated.
    pub fn worn(&self, now: Instant) -> bool {
        (!self.in_herdr || self.patched.is_some() || self.shown.len() > 1)
            && self
                .whole_at
                .is_some_and(|at| now.saturating_duration_since(at) >= RENEW)
    }
    /// The parts that have stood on the page for a while once more, as one picture. Empty: none.
    pub fn mend(&mut self, now: Instant) -> Vec<u8> {
        let old = |since: Instant| now.saturating_duration_since(since) >= REPAIR;
        let (Some(page), true) = (self.page, self.patched.is_some_and(old)) else {
            return Vec::new();
        };
        let base = page.blocks(page.whole());
        for part in &mut self.shown {
            part.coarse |= part.area != page.whole() && !base.contains(&part.area);
        }
        let out = self.finish(String::new(), page, false, now);
        self.patched = None;
        out
    }
    /// How long until `settle` has something to do. None: the page is sharp and nothing is under it.
    pub fn unfinished(&self, now: Instant) -> Option<Duration> {
        if self.shown.iter().any(|s| s.coarse && s.covered.is_none()) {
            return Some(Duration::ZERO);
        }
        self.shown
            .iter()
            // A clear pixel can wait for the next write.
            .filter_map(|s| s.covered.filter(|_| s.cleared.is_none()))
            .chain(self.strangers)
            .map(|since| (since + GRACE).saturating_duration_since(now))
            .min()
    }
    /// The bytes that turn what the terminal shows into `rgba`. `moving`: another picture follows
    /// at once, so this one may hold fewer pixels.
    pub fn show(&mut self, rgba: Vec<u8>, page: Page, moving: bool, now: Instant) -> Vec<u8> {
        self.unpack();
        let mut out = String::new();
        let width = page.pixels().0 as usize;
        let whole = page.whole();
        let mut areas = if self.holds(page) && self.last.len() == rgba.len() {
            let runs = changed(&self.last, &rgba, width).into_iter();
            apart(runs.map(|pixels| page.around(pixels)).collect())
        } else {
            // Rows a shell or a card wrote on. Clearing the screen would take the pictures too.
            for row in 1..=page.rows {
                let _ = write!(out, "\x1b[{row};1H\x1b[0m\x1b[2K");
            }
            self.strangers = Some(now);
            if self.next == 0 {
                // An earlier process of this pane counted from the same low marks.
                let now = clock();
                self.placed = i32::try_from(now % 900_000_000).unwrap_or(0);
                self.born = FIRST_ID + (now * 33 / 1000 % SECONDS * IDS_A_SECOND) as u32;
                self.next = self.born;
            }
            vec![whole]
        };
        self.page = Some(page);
        self.last = rgba;
        if !areas.is_empty() {
            // In many parts: pictures around them take the place of all but the whole page under.
            let base = page.blocks(whole);
            let parts = || {
                let shown = self.shown.iter().filter(|s| s.covered.is_none());
                let areas = shown.map(|s| s.area);
                areas.filter(|a| *a != whole && !base.contains(a))
            };
            if parts().count() >= PARTS {
                areas.extend(worth_joining(parts().collect()));
                areas = apart(areas);
            }
            // Most of the page, and all its pixels fit: the whole page. When they do not fit, what
            // stands still must stay out, or the title turns soft with every tab.
            let most = |area: Area| area.cells() * 5 > whole.cells() * 3;
            if areas.len() == 1 && most(areas[0]) && (!moving || step(page.span(whole)) == 1) {
                areas = vec![whole];
            }
            self.send_all(&mut out, areas, page, moving, now);
        }
        self.finish(out, page, moving, now)
    }
    /// With nothing new to show: sharpen what motion left coarse, and take away what is covered.
    pub fn settle(&mut self, moving: bool, now: Instant) -> Vec<u8> {
        match self.page {
            Some(page) if self.holds(page) => self.finish(String::new(), page, moving, now),
            _ => Vec::new(),
        }
    }
    fn finish(&mut self, mut out: String, page: Page, moving: bool, now: Instant) -> Vec<u8> {
        if !moving {
            let coarse = self
                .shown
                .iter()
                .filter(|s| s.coarse && s.covered.is_none())
                .map(|s| s.area)
                .collect::<Vec<_>>();
            if !coarse.is_empty() {
                self.unpack();
                self.send_all(&mut out, apart(coarse), page, false, now);
            }
        }
        self.retire(&mut out, now);
        if out.is_empty() {
            return Vec::new();
        }
        format!(
            "{}{out}\x1b[{};{}H{}",
            kitty::SYNC_ON,
            page.rows,
            page.cols,
            kitty::SYNC_OFF
        )
        .into_bytes()
    }
    fn send_all(
        &mut self,
        out: &mut String,
        areas: Vec<Area>,
        page: Page,
        moving: bool,
        now: Instant,
    ) {
        for area in areas {
            self.send(out, area, page, moving, now);
            if self.last.is_empty() {
                return; // Too many are up: the next frame sends it all.
            }
        }
    }
    /// `area` as it is in `last`. In motion one picture, so that no frame shows half a change; at
    /// rest one for each block that starts on a whole pixel.
    fn send(&mut self, out: &mut String, area: Area, page: Page, moving: bool, now: Instant) {
        let blocks = page.blocks(area);
        let split = blocks.len() > 1;
        let before = self.shown.len();
        if moving || !split {
            self.place(out, area, page, moving, split, now);
        } else {
            for block in blocks {
                self.place(out, block, page, false, false, now);
                if self.last.is_empty() {
                    return; // Too many are up: the next frame sends it all.
                }
            }
        }
        // A picture of a larger page, before a resize, reaches past this one's edge.
        let all = area == page.whole();
        if all {
            (self.whole_at, self.patched) = (Some(now), None);
        } else {
            self.patched.get_or_insert(now);
        }
        for old in &mut self.shown[..before] {
            if (all || area.covers(old.area)) && old.covered.is_none() {
                old.covered = Some(now);
            }
        }
    }
    /// One picture. `soft`: it starts off the pixels, and is sent again when the motion ends.
    fn place(
        &mut self,
        out: &mut String,
        area: Area,
        page: Page,
        moving: bool,
        soft: bool,
        now: Instant,
    ) {
        let mut span = page.span(area);
        let step = if moving { step(span) } else { 1 };
        let (width, height) = page.pixels();
        // The terminal gives this many cells this many pixels, and scales any other number.
        let (across, down) = page
            .cell
            .pixels(area.right - area.left, area.bottom - area.top);
        let (across, down) = (across as usize, down as usize);
        if step == 1 {
            span[2] = (span[0] + across).min(width as usize);
            span[3] = (span[1] + down).min(height as usize);
        }
        let (mut rgb, mut w, mut h) = cut(&self.last, width as usize, span, step);
        if step == 1 {
            straighten(&mut rgb, w, page.cell.lean());
            (rgb, w, h) = widen(rgb, (w, h), (across, down));
        }
        if self.shown.len() >= LIVE {
            // The terminal is far behind. The next frame shows the page.
            self.last.clear();
            return;
        }
        let id = self.next;
        self.next += 1;
        self.placed = (self.placed + 1) % 990_000_000;
        let _ = write!(out, "\x1b[{};{}H", area.top + 1, area.left + 1);
        transmit(
            out,
            &format!(
                "a=T,f=24,s={w},v={h},i={id},p=1,q=2,C=1,c={},r={},z={}",
                area.right - area.left,
                area.bottom - area.top,
                LOWEST + self.placed
            ),
            &rgb,
        );
        for old in &mut self.shown {
            if area.covers(old.area) && old.covered.is_none() {
                old.covered = Some(now);
            }
        }
        self.shown.push(Shown {
            id,
            area,
            coarse: step > 1 || soft,
            covered: None,
            cleared: None,
        });
    }
    /// Take out what newer pictures have hidden long enough: first its pixels, then its id.
    fn retire(&mut self, out: &mut String, now: Instant) {
        let over = |since: Instant| now.saturating_duration_since(since) >= GRACE;
        if self.strangers.is_some_and(over) {
            self.strangers = None;
            for id in OLD_IDS.into_iter().flatten() {
                let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\");
            }
            // And an earlier process's, whichever they were. Only herdr is asked for a range of
            // ids, and passes them on one by one: Warp takes a range for "delete all".
            if self.in_herdr && self.born > FIRST_ID {
                let to = self.born - 1;
                let _ = write!(out, "\x1b_Ga=d,d=R,x={FIRST_ID},y={to},q=2;\x1b\\");
            }
        }
        // Where a picture stood in a larger page, before a resize, there may be no cell now.
        let (rows, cols) = self.page.map_or((1, 1), |p| (p.rows, p.cols));
        self.shown.retain_mut(|s| {
            let id = s.id;
            if s.cleared.is_some_and(over) {
                let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\");
                return false;
            }
            if s.cleared.is_none() && s.covered.is_some_and(over) {
                // One clear pixel, below everything, at the picture's own first cell.
                let (row, col) = (s.area.top.min(rows - 1) + 1, s.area.left.min(cols - 1) + 1);
                let z = LOWEST - 1;
                let _ = write!(
                    out,
                    "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\\x1b[{row};{col}H\x1b_Ga=T,f=32,s=1,v=1,i={id},p=1,q=2,C=1,c=1,r=1,z={z};AAAAAA==\x1b\\",
                );
                s.cleared = Some(now);
            }
            true
        });
    }
}

/// Thirtieths of a second, so a later process always starts higher than an earlier one ended.
fn clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64 / 33)
}

fn transmit(out: &mut String, control: &str, data: &[u8]) {
    let data = STANDARD.encode(data);
    out.reserve(data.len() + data.len() / 256 + 128);
    let mut rest = data.as_str();
    let mut control = format!("{control},");
    loop {
        let (chunk, after) = rest.split_at(rest.len().min(4096));
        let more = u8::from(!after.is_empty());
        let _ = write!(out, "\x1b_G{control}m={more};{chunk}\x1b\\");
        control.clear();
        rest = after;
        if more == 0 {
            return;
        }
    }
}

#[cfg(test)]
#[path = "pane_screen_tests.rs"]
mod tests;

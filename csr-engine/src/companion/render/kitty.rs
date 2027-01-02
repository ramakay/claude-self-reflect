use base64::{engine::general_purpose::STANDARD, Engine};
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    ImageEncoder, RgbaImage,
};
use std::sync::Arc;

pub fn pixels_enabled() -> bool {
    let var = |key: &str| std::env::var(key).ok();
    pixels_for_host(
        &var("TERM_PROGRAM").unwrap_or_default(),
        var("CSR_COMPANION_PIXELS").as_deref(),
        var("__CFBundleIdentifier").as_deref(),
    )
}
pub fn pixels_for(program: &str, override_value: Option<&str>) -> bool {
    override_value != Some("0") && matches!(program, "herdr" | "kitty" | "ghostty" | "WezTerm")
}
/// macOS terminals that draw no kitty graphics. Under herdr nothing in-band tells the pane what
/// the outer terminal is: herdr strips the host's TERM_PROGRAM and answers a kitty `a=q` query
/// itself (OK, inside Terminal.app too), then hands the pictures to a host that prints them as
/// text. The bundle id the herdr server was started from still reaches its panes, so a known
/// host that cannot draw them gets the text cards. An unknown host (a server started over ssh
/// has none) keeps pictures, and `CSR_COMPANION_PIXELS=1` forces them back on.
pub const NO_PICTURE_HOSTS: [&str; 1] = ["com.apple.Terminal"];
/// `pixels_for`, knowing the macOS app the terminal (or herdr's server) was started from.
pub fn pixels_for_host(program: &str, override_value: Option<&str>, host: Option<&str>) -> bool {
    if override_value == Some("1") {
        return true;
    }
    let no_pictures = host.is_some_and(|host| NO_PICTURE_HOSTS.contains(&host));
    pixels_for(program, override_value) && !(program == "herdr" && no_pictures)
}
thread_local! {
    static CELL_OVERRIDE: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}
/// Make this thread see terminal cells of `cell` pixels (None: ask the terminal). A headless run
/// has no tty to ask, so a test or a screenshot run uses it to draw at a real pane's pixel size.
pub fn set_cell_override(cell: Option<(u32, u32)>) {
    CELL_OVERRIDE.with(|c| c.set(cell));
}
pub fn cell_size() -> (u32, u32) {
    if let Some(cell) = CELL_OVERRIDE.with(std::cell::Cell::get) {
        return cell;
    }
    cell_from_window(crossterm::terminal::window_size().ok().as_ref())
}
fn cell_from_window(size: Option<&crossterm::terminal::WindowSize>) -> (u32, u32) {
    if let Some(s) = size {
        if s.width > 0 && s.height > 0 && s.columns > 0 && s.rows > 0 {
            return (
                u32::from((s.width / s.columns).max(6)) * 2,
                u32::from((s.height / s.rows).max(12)) * 2,
            );
        }
    }
    (16, 34)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub row: usize,
    pub col: usize,
    pub cols: usize,
    pub rows: usize,
    pub png: Arc<[u8]>,
}
pub fn kitty(png: &[u8], row: usize, col: usize, cols: usize, rows: usize) -> String {
    transmit(png, row, col, cols, rows, None, -1)
}
/// `kitty` under image id `id`: sent again under the same id, a picture replaces the old one in
/// place, with no delete first. Negative z keeps it under the text: Warp paints a picture at z 0 or
/// above in a layer of its own, and that layer takes the click, so a tap on a card never arrives.
fn transmit(
    png: &[u8],
    row: usize,
    col: usize,
    cols: usize,
    rows: usize,
    id: Option<usize>,
    z: i32,
) -> String {
    let mut out = format!("\x1b[{};{}H", row + 1, col + 1);
    let id = id.map(|id| format!("i={id},")).unwrap_or_default();
    let data = STANDARD.encode(png);
    let chunks = data.as_bytes().chunks(4096);
    let count = chunks.len();
    for (index, chunk) in chunks.enumerate() {
        let more = usize::from(index + 1 < count);
        let ctrl = if index == 0 {
            format!("a=T,f=100,q=2,C=1,{id}c={cols},r={rows},z={z},m={more}")
        } else {
            format!("m={more}")
        };
        out.push_str(&format!(
            "\x1b_G{ctrl};{}\x1b\\",
            std::str::from_utf8(chunk).unwrap()
        ));
    }
    out
}
pub const SYNC_ON: &str = "\x1b[?2026h";
pub const SYNC_OFF: &str = "\x1b[?2026l";
pub const DELETE_ALL: &str = "\x1b_Ga=d,d=A\x1b\\";
/// `pictures` cut into one band per cell row. herdr sends a changed picture to the terminal as
/// raw pixels after deleting the old one, and the pane stays blank until they arrive: a whole
/// pane is about 2.7 MB. A band is one row of that, and an unchanged band is not sent at all.
pub fn bands(pictures: &[Placement]) -> Vec<Placement> {
    let mut out = vec![];
    for p in pictures {
        if p.rows < 2 {
            out.push(p.clone());
            continue;
        }
        let Ok(img) = image::load_from_memory_with_format(&p.png, image::ImageFormat::Png) else {
            out.push(p.clone());
            continue;
        };
        let img = img.to_rgba8();
        let (width, height) = img.dimensions();
        if height < p.rows as u32 {
            out.push(p.clone());
            continue;
        }
        let edge = |i: usize| (height as u64 * i as u64 / p.rows as u64) as u32;
        for i in 0..p.rows {
            let (top, bottom) = (edge(i), edge(i + 1));
            let band = image::imageops::crop_imm(&img, 0, top, width, bottom - top).to_image();
            let mut png = std::io::Cursor::new(Vec::new());
            if band.write_to(&mut png, image::ImageFormat::Png).is_err() {
                return pictures.to_vec();
            }
            out.push(Placement {
                row: p.row + i,
                col: p.col,
                cols: p.cols,
                rows: 1,
                png: Arc::from(png.into_inner()),
            });
        }
    }
    out
}

/// Bridge labels change in one part of a row. Cut that picture across columns too, and
/// keep the unchanged PNGs so only changed tiles are compressed and sent again.
#[derive(Default)]
pub struct BandCache {
    pictures: Vec<Placement>,
    bridge: bool,
    pixels: Option<RgbaImage>,
    placed: Vec<Placement>,
}

impl BandCache {
    pub fn update(&mut self, pictures: &[Placement], bridge: bool) -> &[Placement] {
        if self.pictures == pictures && self.bridge == bridge {
            return &self.placed;
        }
        let cut = match (bridge, pictures) {
            (true, [picture]) => bridge_tiles(picture, self.pixels.as_ref(), &self.placed),
            _ => None,
        };
        if let Some((pixels, placed)) = cut {
            self.pixels = Some(pixels);
            self.placed = placed;
        } else {
            self.pixels = None;
            self.placed = bands(pictures);
        }
        self.pictures = pictures.to_vec();
        self.bridge = bridge;
        &self.placed
    }
}

fn bridge_tiles(
    picture: &Placement,
    old: Option<&RgbaImage>,
    placed: &[Placement],
) -> Option<(RgbaImage, Vec<Placement>)> {
    const TILE_COLS: usize = 7;
    let pixels = image::load_from_memory_with_format(&picture.png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let (width, height) = pixels.dimensions();
    let old = old.filter(|old| old.dimensions() == (width, height));
    if picture.cols == 0
        || picture.rows == 0
        || (width as usize) < picture.cols
        || (height as usize) < picture.rows
    {
        return None;
    }
    let edge = |pos, cells, extent| (u64::from(extent) * pos as u64 / cells as u64) as u32;
    let mut tiles = Vec::new();
    for row in 0..picture.rows {
        let top = edge(row, picture.rows, height);
        let bottom = edge(row + 1, picture.rows, height);
        for col in (0..picture.cols).step_by(TILE_COLS) {
            let cols = TILE_COLS.min(picture.cols - col);
            let left = edge(col, picture.cols, width);
            let right = edge(col + cols, picture.cols, width);
            let unchanged = placed.get(tiles.len()).filter(|old_tile| {
                old_tile.row == picture.row + row
                    && old_tile.col == picture.col + col
                    && old_tile.cols == cols
                    && old_tile.rows == 1
                    && old.is_some_and(|old| tile_unchanged(old, &pixels, left..right, top..bottom))
            });
            if let Some(unchanged) = unchanged {
                tiles.push(unchanged.clone());
                continue;
            }
            let tile = image::imageops::crop_imm(&pixels, left, top, right - left, bottom - top)
                .to_image();
            let mut png = Vec::new();
            PngEncoder::new_with_quality(&mut png, CompressionType::Default, FilterType::Adaptive)
                .write_image(
                    &tile,
                    tile.width(),
                    tile.height(),
                    image::ExtendedColorType::Rgba8,
                )
                .ok()?;
            tiles.push(Placement {
                row: picture.row + row,
                col: picture.col + col,
                cols,
                rows: 1,
                png: Arc::from(png),
            });
        }
    }
    Some((pixels, tiles))
}

fn tile_unchanged(
    old: &RgbaImage,
    new: &RgbaImage,
    x: std::ops::Range<u32>,
    mut y: std::ops::Range<u32>,
) -> bool {
    let stride = 4 * new.width() as usize;
    y.all(|row| {
        let start = stride * row as usize;
        let bytes = start + 4 * x.start as usize..start + 4 * x.end as usize;
        old.as_raw()[bytes.clone()] == new.as_raw()[bytes]
    })
}

#[derive(Clone)]
pub struct Drawn {
    pub cols: usize,
    pub rows: usize,
    pub written: Vec<String>,
    pub placed: Vec<Placement>,
    /// The image id each placed picture is on screen under (`picture_ids`); empty: `first_id`.
    pub ids: Vec<usize>,
}
/// Slot `i` owns two image ids, `2i + 1` and `2i + 2`, and no other slot shares either: a slot
/// whose picture changes moves to its other one, however many slots there are.
fn first_id(i: usize) -> usize {
    2 * i + 1
}
fn other_id(i: usize, id: usize) -> usize {
    if id == first_id(i) {
        first_id(i) + 1
    } else {
        first_id(i)
    }
}
/// Whether slot `i` is sent again this frame: a new, moved or changed picture, or one whose text
/// row was rewritten over it.
fn resent(same: Option<&Drawn>, written: &[String], placed: &[Placement], i: usize) -> bool {
    let shown = same.map(|d| d.placed.as_slice()).unwrap_or_default();
    let changed = |row: usize| same.and_then(|d| d.written.get(row)) != written.get(row);
    let under = |p: &Placement| (p.row..p.row + p.rows).any(changed);
    let Some(p) = placed.get(i) else {
        return false;
    };
    let old = shown.get(i);
    old != Some(p) || under(p) || old.is_some_and(under)
}
fn same_size(drawn: Option<&Drawn>, cols: usize, rows: usize) -> Option<&Drawn> {
    drawn.filter(|d| d.cols == cols && d.rows == rows)
}
/// The image id of each picture after this frame. A picture sent again takes the other bank's id
/// for its slot, so the new one is placed before the old one is deleted: herdr shows the gap
/// between a delete and the pixels that follow as a blank band, and a page scroll changes every
/// band at once.
pub fn picture_ids(
    drawn: Option<&Drawn>,
    cols: usize,
    rows: usize,
    written: &[String],
    placed: &[Placement],
) -> Vec<usize> {
    let same = same_size(drawn, cols, rows);
    // The id a slot is on screen under, when it is on screen at all.
    let old_id = |i: usize| {
        same.filter(|d| i < d.placed.len())
            .map(|d| d.ids.get(i).copied().unwrap_or(first_id(i)))
    };
    (0..placed.len())
        .map(|i| match old_id(i) {
            Some(id) if resent(same, written, placed, i) => other_id(i, id),
            Some(id) => id,
            None => first_id(i),
        })
        .collect()
}
pub fn repaint(drawn: Option<&Drawn>, cols: usize, rows: usize, written: &[String]) -> String {
    repaint_pictures(drawn, cols, rows, written, &[])
}
pub fn repaint_pictures(
    drawn: Option<&Drawn>,
    cols: usize,
    rows: usize,
    written: &[String],
    placed: &[Placement],
) -> String {
    let ids = picture_ids(drawn, cols, rows, written, placed);
    repaint_frame(drawn, cols, rows, written, placed, &ids, 0)
}

/// Keep the base at z -2 even with no sprites, so a flash only updates the z -1 sprite slots.
pub fn repaint_layered(
    drawn: Option<&Drawn>,
    cols: usize,
    rows: usize,
    written: Vec<String>,
    base: &[Placement],
    overlays: &[Placement],
) -> (String, Drawn) {
    let mut placed = base.to_vec();
    placed.extend_from_slice(overlays);
    let ids = picture_ids(drawn, cols, rows, &written, &placed);
    let output = repaint_frame(drawn, cols, rows, &written, &placed, &ids, base.len());
    (
        output,
        Drawn {
            cols,
            rows,
            written,
            placed,
            ids,
        },
    )
}

fn repaint_frame(
    drawn: Option<&Drawn>,
    cols: usize,
    rows: usize,
    written: &[String],
    placed: &[Placement],
    ids: &[usize],
    overlay_start: usize,
) -> String {
    let same = same_size(drawn, cols, rows);
    let mut out = SYNC_ON.to_owned();
    let start = out.len();
    if same.is_none() {
        // A pane with no picture to show or to take down sends no graphics at all: a terminal
        // without them (Terminal.app, through herdr too) prints the command as text.
        if !placed.is_empty() || drawn.is_some_and(|d| !d.placed.is_empty()) {
            out.push_str(DELETE_ALL);
        }
        out.push_str("\x1b[H\x1b[2J");
    }
    let shown = same.map(|d| d.placed.as_slice()).unwrap_or_default();
    let shown_id = |i: usize| {
        same.and_then(|d| d.ids.get(i).copied())
            .unwrap_or(first_id(i))
    };
    for (i, line) in written.iter().enumerate() {
        if same.and_then(|d| d.written.get(i)) != Some(line) {
            out.push_str(&format!("\x1b[{};1H\x1b[0m\x1b[2K{line}", i + 1));
        }
    }
    // New pictures first, each under its slot's other-bank id, placed over the old one.
    for (i, p) in placed.iter().enumerate() {
        if resent(same, written, placed, i) {
            out.push_str(&transmit(
                &p.png,
                p.row,
                p.col,
                p.cols,
                p.rows,
                Some(ids[i]),
                if i < overlay_start { -2 } else { -1 },
            ));
        }
    }
    // Then the old ones go: a slot now under another id, or no longer drawn.
    for i in 0..shown.len() {
        if ids.get(i) != Some(&shown_id(i)) {
            out.push_str(&format!("\x1b_Ga=d,d=I,i={},q=2;\x1b\\", shown_id(i)));
        }
    }
    if out.len() == start {
        // Nothing changed. Any output at all makes herdr place every picture again.
        return String::new();
    }
    out.push_str(&format!("\x1b[{rows};{cols}H{SYNC_OFF}"));
    out
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    fn solid(width: u32, height: u32, bands: impl Fn(usize) -> u8, count: usize) -> Arc<[u8]> {
        let mut img = image::RgbaImage::new(width, height);
        for (y, row) in img.rows_mut().enumerate() {
            let level = bands(y * count / height as usize);
            row.for_each(|p| *p = image::Rgba([level, level, level, u8::MAX]));
        }
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        Arc::from(out.into_inner())
    }
    #[test]
    fn the_bridge_replaces_only_the_tile_with_changed_pixels() {
        let mut picture = Placement {
            row: 0,
            col: 0,
            cols: 8,
            rows: 3,
            png: solid(16, 6, |i| i as u8, 3),
        };
        let mut cache = BandCache::default();
        let start = cache.update(std::slice::from_ref(&picture), true).to_vec();
        let (_, drawn) = repaint_layered(None, 8, 4, vec![String::new(); 4], &start, &[]);
        let mut next = image::load_from_memory(&picture.png).unwrap().into_rgba8();
        let pixel = next.get_pixel_mut(15, 2);
        pixel.0[0] = !pixel.0[0];
        let mut png = std::io::Cursor::new(Vec::new());
        next.write_to(&mut png, image::ImageFormat::Png).unwrap();
        picture.png = Arc::from(png.into_inner());
        let finish = cache.update(&[picture], true);
        assert_eq!(finish.len(), 6);
        let changed: Vec<_> = start
            .iter()
            .zip(finish)
            .filter(|(before, after)| !Arc::ptr_eq(&before.png, &after.png))
            .map(|(_, after)| (after.row, after.col))
            .collect();
        assert_eq!(changed, [(1, 7)]);
        for tile in finish {
            let pixels = image::load_from_memory(&tile.png).unwrap().into_rgba8();
            let crop = image::imageops::crop_imm(
                &next,
                tile.col as u32 * 2,
                tile.row as u32 * 2,
                tile.cols as u32 * 2,
                2,
            );
            assert_eq!(pixels, crop.to_image());
        }
        let (output, _) = repaint_layered(Some(&drawn), 8, 4, drawn.written.clone(), finish, &[]);
        assert_eq!(output.matches("a=T").count(), 1);
        assert_eq!(output.matches("a=d").count(), 1);
    }
}

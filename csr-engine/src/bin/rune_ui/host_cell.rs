//! How many screen pixels a terminal cell really takes, and where on the pixel grid it starts.
//!
//! A terminal scales a picture to the cells it is placed on. Text in a picture is only sharp when
//! that scaling is nothing: the picture must hold exactly the pixels its cells cover, and start on
//! a whole pixel.
//!
//! Warp reports its cell in points before its own zoom (`zoom_level` in `~/.warp/settings.toml`),
//! and says nothing about the display. It draws a picture of `c` by `r` cells at
//! `trunc(c * width * zoom * display scale)` pixels, and scales it only when it has another size.
//! It starts the picture at `(edge + column * width) * zoom * display scale`, does not round that,
//! and mixes neighbours when it is not whole (`grid_renderer.rs` `render_image`, `shaders.metal`
//! `image_fragment_shader`; a capture of the Studio's Warp is that rule to the last level).
//! No other terminal is guessed at: its reported cell is counted twice, as before.
use super::host_place::Place;
use csr_engine::companion::render::kitty;
use std::cell::Cell;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HostCell {
    /// The cell as the terminal reports it.
    pub points: (u32, u32),
    pub host: Host,
    /// Where the panel starts in the terminal's window, when that is known.
    pub place: Option<Place>,
}
/// What is known of the terminal and its display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Host {
    /// Screen pixels per reported unit.
    pub scale: f32,
    /// Units the terminal keeps free left of its first column and above its first row.
    pub edge: (f32, f32),
    /// Screen pixels per point of the display: how large type looks.
    pub display: f32,
}
impl HostCell {
    /// This terminal's cell now.
    pub fn now(place: Option<Place>) -> Self {
        let (w, h) = kitty::cell_size();
        Self {
            // `cell_size` counts the reported cell twice.
            points: (w / 2, h / 2),
            host: host(),
            place,
        }
    }
    /// How far right of a whole pixel every picture starts, as a part of a pixel, where it is the
    /// same for every column. Warp keeps one point free at the window's left, 1.25 pixels at zoom
    /// 125: each pixel then shows a quarter of the one on its left. 0: none, or it depends on the
    /// column (`first`); or half a pixel and more, which cannot be undone.
    pub fn lean(self) -> f32 {
        let part = (self.host.edge.0 * self.host.scale).fract();
        if self.grain().0 == Some(1) && part <= 0.4 {
            part
        } else {
            0.
        }
    }
    /// The first column and the first row of the panel that start on a whole pixel, when the
    /// panel's own first cell does not but a later one does. (0, 0): there is nothing to mend, or
    /// it is not known where the panel is.
    pub fn first(self) -> (usize, usize) {
        let (across, down) = self.grain();
        let find = |at: Option<u32>, points: u32, edge: f32, grain: Option<usize>| {
            let (Some(at), Some(grain)) = (at, grain) else {
                return 0;
            };
            (0..grain)
                .find(|n| {
                    let cells = f64::from(at + *n as u32) * f64::from(points);
                    let start = (f64::from(edge) + cells) * f64::from(self.host.scale);
                    (start - start.round()).abs() < 1e-3
                })
                .unwrap_or(0)
        };
        let edge = self.host.edge;
        (
            find(self.place.map(|p| p.col), self.points.0, edge.0, across),
            find(self.place.and_then(|p| p.row), self.points.1, edge.1, down),
        )
    }
    /// How far the panel's pixels are moved left and up, a part of a pixel, so that its first
    /// whole column and row start on one of them.
    fn skew(self) -> (f32, f32) {
        let (col, row) = self.first();
        (
            Self::span(col, self.points.0, self.host.scale).fract(),
            Self::span(row, self.points.1, self.host.scale).fract(),
        )
    }
    fn span(count: usize, points: u32, scale: f32) -> f32 {
        (count as u32 * points) as f32 * scale
    }
    /// The pixels the terminal gives a picture of `cols` by `rows` cells.
    pub fn pixels(self, cols: usize, rows: usize) -> (u32, u32) {
        (
            (Self::span(cols, self.points.0, self.host.scale) as u32).max(1),
            (Self::span(rows, self.points.1, self.host.scale) as u32).max(1),
        )
    }
    /// The panel's pixel that column `col` and row `row` start at. The size of the panel, for
    /// the cell after its last.
    pub fn at(self, col: usize, row: usize) -> (u32, u32) {
        let (x, y) = self.skew();
        let start = |count, points, skew: f32| {
            // A hair over, so that a whole number stays one.
            (Self::span(count, points, self.host.scale) - skew + 1e-3).max(0.) as u32
        };
        (start(col, self.points.0, x), start(row, self.points.1, y))
    }
    /// The panel's pixel at the middle of a cell.
    pub fn middle(self, col: u16, row: u16) -> (f32, f32) {
        let (w, h) = self.exact();
        let (x, y) = self.skew();
        (
            (f32::from(col) + 0.5) * w - x,
            (f32::from(row) + 0.5) * h - y,
        )
    }
    /// One cell, with its part pixels.
    pub fn exact(self) -> (f32, f32) {
        (
            self.points.0 as f32 * self.host.scale,
            self.points.1 as f32 * self.host.scale,
        )
    }
    /// The smallest number of columns and of rows that is a whole number of pixels, so a part of
    /// the page that starts there meets the pixels around it. None: only the whole page does.
    pub fn grain(self) -> (Option<usize>, Option<usize>) {
        let whole = |points: u32| {
            (1..=4).find(|n| {
                let span = Self::span(*n, points, self.host.scale);
                (span - span.round()).abs() < 1e-3
            })
        };
        (whole(self.points.0), whole(self.points.1))
    }
}

/// How long a reading of Warp's zoom and the display holds. A new zoom gives a new grid too.
const HOLD: Duration = Duration::from_secs(5);
/// What a terminal that is not Warp gets: twice its reported cell.
const PLAIN: Host = Host {
    scale: 2.,
    edge: (0., 0.),
    display: 2.,
};
/// Warp's own padding around everything in a window (`WORKSPACE_PADDING`), and below it the row
/// of tabs with its line (`TOTAL_TAB_BAR_HEIGHT`). Warp's banner, when there is one, adds 40.
const WARP_EDGE: (f32, f32) = (1., 36.);

fn host() -> Host {
    thread_local! {
        static READ: Cell<Option<(Instant, Host)>> = const { Cell::new(None) };
    }
    if let Some((at, host)) = READ.get() {
        if at.elapsed() < HOLD {
            return host;
        }
    }
    let var = |key: &str| std::env::var(key).ok();
    let host = host_for(
        var("CSR_COMPANION_CELL_SCALE").as_deref(),
        var("__CFBundleIdentifier").as_deref(),
        || {
            let home = std::path::PathBuf::from(var("HOME")?);
            std::fs::read_to_string(home.join(".warp/settings.toml")).ok()
        },
        display_scale,
    );
    READ.set(Some((Instant::now(), host)));
    host
}

/// `forced`: `CSR_COMPANION_CELL_SCALE`, for tests: the scale, or `SCALE,LEFT,TOP` with the free
/// edge too. `host`: the app this terminal, or herdr's server, was started from.
fn host_for(
    forced: Option<&str>,
    host: Option<&str>,
    settings: impl Fn() -> Option<String>,
    display: impl Fn() -> Option<f32>,
) -> Host {
    let mut said = forced
        .unwrap_or_default()
        .split(',')
        .map(|v| v.trim().parse::<f32>().ok());
    if let Some(scale) = said.next().flatten().filter(|s| (0.5..=8.).contains(s)) {
        let mut edge = || said.next().flatten().unwrap_or(0.);
        return Host {
            scale,
            edge: (edge(), edge()),
            ..PLAIN
        };
    }
    if !host.is_some_and(|host| host.starts_with("dev.warp.")) {
        return PLAIN;
    }
    // Both are needed: half the sum is a guess.
    match display() {
        Some(display) => Host {
            scale: display * warp_zoom(settings().as_deref()),
            edge: WARP_EDGE,
            display,
        },
        None => PLAIN,
    }
}

/// Warp's zoom as a factor. Warp leaves the key out while it is 100.
fn warp_zoom(settings: Option<&str>) -> f32 {
    settings
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| {
            let level = t.get("appearance")?.get("window")?.get("zoom_level")?;
            level.as_integer()
        })
        .filter(|level| (25..=500).contains(level))
        .map_or(1., |level| level as f32 / 100.)
}

/// Pixels per point of the sharpest display that is on. Nothing in the terminal tells which one
/// the window is on; with two kinds, a picture for the sharper one is shrunk on the other.
#[cfg(target_os = "macos")]
fn display_scale() -> Option<f32> {
    use std::ffi::c_void;
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetOnlineDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
        fn CGDisplayModeGetPixelWidth(mode: *mut c_void) -> usize;
        fn CGDisplayModeGetWidth(mode: *mut c_void) -> usize;
        fn CGDisplayModeRelease(mode: *mut c_void);
    }
    let mut displays = [0_u32; 16];
    let mut count = 0_u32;
    // SAFETY: the list holds `max` ids and the call writes at most that many; a mode is released
    // once, after its last use, and never used when null.
    unsafe {
        if CGGetOnlineDisplayList(16, displays.as_mut_ptr(), &mut count) != 0 {
            return None;
        }
        displays[..(count as usize).min(16)]
            .iter()
            .filter_map(|display| {
                let mode = CGDisplayCopyDisplayMode(*display);
                if mode.is_null() {
                    return None;
                }
                let (pixels, points) = (
                    CGDisplayModeGetPixelWidth(mode),
                    CGDisplayModeGetWidth(mode),
                );
                CGDisplayModeRelease(mode);
                (points > 0).then_some(pixels as f32 / points as f32)
            })
            .max_by(f32::total_cmp)
    }
}
#[cfg(not(target_os = "macos"))]
fn display_scale() -> Option<f32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: &str =
        "[appearance.text]\nfont_size = 22.0\n\n[appearance.window]\nzoom_level = 125\n";
    fn warp_at(scale: f32, display: f32) -> Host {
        Host {
            scale,
            edge: WARP_EDGE,
            display,
        }
    }

    #[test]
    fn warp_is_the_only_terminal_whose_cell_is_worked_out() {
        let warp = Some("dev.warp.Warp-Stable");
        let settings = || Some(SETTINGS.to_owned());
        assert_eq!(
            host_for(None, warp, settings, || Some(1.)),
            warp_at(1.25, 1.)
        );
        assert_eq!(
            host_for(None, warp, settings, || Some(2.)),
            warp_at(2.5, 2.)
        );
        // No zoom in the file, or no file: Warp is at 100.
        assert_eq!(host_for(None, warp, || None, || Some(2.)), warp_at(2., 2.));
        let bare = || Some("[a]\n".to_owned());
        assert_eq!(host_for(None, warp, bare, || Some(1.)), warp_at(1., 1.));
        // No display to ask, another terminal, or none named: as before.
        assert_eq!(host_for(None, warp, settings, || None), PLAIN);
        for host in [
            Some("com.mitchellh.ghostty"),
            Some("net.kovidgoyal.kitty"),
            None,
        ] {
            assert_eq!(host_for(None, host, settings, || Some(1.)), PLAIN);
        }
        let forced = host_for(Some("1.5"), None, settings, || Some(1.));
        assert_eq!((forced.scale, forced.edge), (1.5, (0., 0.)));
        let forced = host_for(Some("2.5,1,36"), None, settings, || Some(1.));
        assert_eq!(forced, warp_at(2.5, 2.));
        assert_eq!(host_for(Some("none"), None, settings, || Some(1.)), PLAIN);
    }

    #[test]
    fn a_picture_holds_the_pixels_warp_gives_its_cells() {
        let warp = |points, scale| HostCell {
            points,
            host: warp_at(scale, 1.),
            place: None,
        };
        // The Studio: 8 by 16 at zoom 125 on a plain display.
        let studio = warp((8, 16), 1.25);
        assert_eq!(studio.pixels(54, 26), (540, 520));
        assert_eq!(studio.grain(), (Some(1), Some(1)));
        assert_eq!(studio.lean(), 0.25);
        // The laptop: 13 by 29 at zoom 125 on a Retina display, 32.5 by 72.5 pixels.
        let laptop = warp((13, 29), 2.5);
        assert_eq!(laptop.pixels(35, 30), (1137, 2175));
        assert_eq!(laptop.pixels(2, 2), (65, 145));
        assert_eq!(laptop.grain(), (Some(2), Some(2)));
        assert_eq!(laptop.lean(), 0.);
        // At zoom 110 no small number of cells is whole.
        let odd = warp((13, 29), 2.2);
        assert_eq!(odd.grain(), (None, None));
        assert_eq!(odd.lean(), 0.);
        // Zoom 100: whole pixels, nothing to undo.
        assert_eq!(warp((8, 16), 1.).lean(), 0.);
        assert_eq!(warp((8, 16), 2.).lean(), 0.);
    }

    /// Where Warp starts a picture on the panel's cell `(col, row)`, in screen pixels.
    fn start(cell: HostCell, col: usize, row: usize) -> (f64, f64) {
        let place = cell.place.expect("a place");
        let at = |edge: f32, before: u32, count: usize, points: u32| {
            (f64::from(edge) + f64::from(before + count as u32) * f64::from(points))
                * f64::from(cell.host.scale)
        };
        let row_before = place.row.unwrap_or(0);
        (
            at(cell.host.edge.0, place.col, col, cell.points.0),
            at(cell.host.edge.1, row_before, row, cell.points.1),
        )
    }

    #[test]
    fn the_first_whole_column_and_row_are_found() {
        let laptop = |col, row| HostCell {
            points: (13, 29),
            host: warp_at(2.5, 2.),
            place: Some(Place { col, row }),
        };
        // The owner's panel starts at column 86: half a pixel off. Its next column does not.
        assert_eq!(laptop(86, Some(2)).first(), (1, 0));
        assert_eq!(laptop(87, Some(2)).first(), (0, 0));
        assert_eq!(laptop(86, Some(3)).first(), (1, 1));
        assert_eq!(laptop(86, None).first(), (1, 0));
        for (col, row) in [(86, 2), (87, 3), (85, 2), (68, 1)] {
            let cell = laptop(col, Some(row));
            let (c, r) = cell.first();
            let (x, y) = start(cell, c, r);
            assert_eq!((x.fract(), y.fract()), (0., 0.), "{col},{row}");
            // The panel's pixels meet the screen's there, and at every second cell after.
            let (px, py) = cell.at(c, r);
            let (qx, qy) = cell.at(c + 2, r + 2);
            assert_eq!((qx - px, qy - py), (65, 145));
        }
        // 38 columns from column 86: the picture from the second one ends where the panel does.
        let owner = laptop(86, Some(2));
        assert_eq!(owner.at(38, 30), (1234, 2175));
        assert_eq!(owner.at(1, 0), (32, 0));
        assert_eq!(1234 - 32, owner.pixels(37, 1).0);
        // Not known where, or every column is alike: as it was.
        assert_eq!(
            HostCell {
                place: None,
                ..owner
            }
            .first(),
            (0, 0)
        );
        assert_eq!(
            HostCell {
                place: None,
                ..owner
            }
            .at(38, 30),
            (1235, 2175)
        );
        let studio = HostCell {
            points: (8, 16),
            host: warp_at(1.25, 1.),
            place: Some(Place {
                col: 43,
                row: Some(1),
            }),
        };
        assert_eq!((studio.first(), studio.lean()), ((0, 0), 0.25));
        assert_eq!(start(studio, 0, 0), (431.25, 65.));
    }
}

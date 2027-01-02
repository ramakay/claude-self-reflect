//! A stand-in for herdr and the terminal behind it: it holds the pictures the panel placed, and
//! hands them on as herdr does. Deletions go first, then the new pixels, one picture at a time.
use super::super::{host_cell::Host, host_place::Place};
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const fn cell(points: (u32, u32), scale: f32) -> HostCell {
    HostCell {
        points,
        host: Host {
            scale,
            edge: (0., 0.),
            display: 2.,
        },
        place: None,
    }
}

/// The laptop's cells: 32.5 by 72.5 pixels. Its page is too large to send whole on every frame.
const LAPTOP: Page = Page {
    cols: 35,
    rows: 31,
    cell: cell((13, 29), 2.5),
};
const STEP: Duration = Duration::from_millis(33);

#[derive(Clone, PartialEq)]
struct Pic {
    area: Area,
    z: i32,
    size: (usize, usize),
    data: Vec<u8>,
}
#[derive(Default)]
struct Rig {
    /// What the panel has placed, by id.
    pane: BTreeMap<u32, Pic>,
    /// What is on the glass.
    glass: BTreeMap<u32, Pic>,
    /// Bytes of pixels in the panel's last write.
    sent: usize,
}
impl Rig {
    /// The panel wrote `bytes`.
    fn read(&mut self, bytes: &[u8]) {
        let text = std::str::from_utf8(bytes).expect("text");
        let mut at = (0, 0);
        let mut open: Option<(u32, Pic, String)> = None;
        self.sent = 0;
        for part in text.split('\x1b').skip(1) {
            if let Some(place) = part.strip_prefix('[').and_then(|p| p.strip_suffix('H')) {
                let (row, col) = place.split_once(';').expect("a place");
                at = (
                    row.parse::<usize>().unwrap() - 1,
                    col.parse::<usize>().unwrap() - 1,
                );
            }
            let Some(command) = part.strip_prefix("_G") else {
                continue;
            };
            let (control, data) = command.split_once(';').expect("a payload");
            let get = |key: &str| {
                control
                    .split(',')
                    .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
            };
            let number = |key: &str| get(key).map_or(0, |v| v.parse::<i64>().expect("a number"));
            match get("a") {
                Some("d") if get("d") == Some("R") => {
                    let gone = number("x") as u32..=number("y") as u32;
                    self.pane.retain(|id, _| !gone.contains(id));
                    continue;
                }
                Some("d") => {
                    self.pane.remove(&(number("i") as u32));
                    continue;
                }
                Some("T") => {
                    let (cols, rows) = (number("c") as usize, number("r") as usize);
                    let area = Area {
                        left: at.1,
                        top: at.0,
                        right: at.1 + cols,
                        bottom: at.0 + rows,
                    };
                    let pic = Pic {
                        area,
                        z: number("z") as i32,
                        size: (number("s") as usize, number("v") as usize),
                        data: vec![],
                    };
                    assert!(pic.z < 0, "a picture over the text takes the clicks");
                    open = Some((number("i") as u32, pic, String::new()));
                }
                _ => {}
            }
            let (_, _, all) = open.as_mut().expect("a chunk belongs to a picture");
            all.push_str(data);
            if number("m") == 0 {
                let (id, mut pic, all) = open.take().unwrap();
                pic.data = STANDARD.decode(all).expect("base64");
                self.sent += pic.data.len();
                assert!(self.pane.insert(id, pic).is_none(), "{id} was on screen");
            }
        }
        assert!(open.is_none(), "a picture was cut off");
    }
    /// herdr passes the pictures on. Calls `look` after each thing the terminal could paint.
    fn pass(&mut self, mut look: impl FnMut(&BTreeMap<u32, Pic>)) {
        let pane = &self.pane;
        self.glass.retain(|id, pic| pane.get(id) == Some(pic));
        look(&self.glass);
        for (id, pic) in pane {
            if !self.glass.contains_key(id) {
                self.glass.insert(*id, pic.clone());
                look(&self.glass);
            }
        }
    }
}

/// The picture on top of each cell.
fn top(glass: &BTreeMap<u32, Pic>, page: Page) -> Vec<Option<u32>> {
    let mut cells = vec![];
    for row in 0..page.rows {
        for col in 0..page.cols {
            cells.push(
                glass
                    .iter()
                    .filter(|(_, p)| {
                        p.data.len() > 4
                            && (p.area.left..p.area.right).contains(&col)
                            && (p.area.top..p.area.bottom).contains(&row)
                    })
                    .max_by_key(|(_, p)| p.z)
                    .map(|(id, _)| *id),
            );
        }
    }
    cells
}
/// The page as the glass shows it, when every picture on top holds all its pixels.
fn seen(glass: &BTreeMap<u32, Pic>, page: Page) -> Option<Vec<u8>> {
    let (w, h) = page.pixels();
    let mut out = vec![0; (w * h * 4) as usize];
    let mut order: Vec<_> = glass.values().filter(|p| p.data.len() > 4).collect();
    order.sort_by_key(|p| p.z);
    let on_top: BTreeSet<_> = top(glass, page).into_iter().flatten().collect();
    let full = |p: &Pic| {
        let area = p.area;
        let (w, h) = page
            .cell
            .pixels(area.right - area.left, area.bottom - area.top);
        p.size == (w as usize, h as usize)
    };
    if !on_top.iter().all(|id| full(&glass[id])) {
        return None;
    }
    for p in order {
        let [left, top, ..] = page.span(p.area);
        if !full(p) {
            continue;
        }
        for (i, pixel) in p.data.as_chunks::<3>().0.iter().enumerate() {
            let (x, y) = (left + i % p.size.0, top + i / p.size.0);
            if x < w as usize && y < h as usize {
                let at = (y * w as usize + x) * 4;
                out[at..at + 3].copy_from_slice(pixel);
                out[at + 3] = 255;
            }
        }
    }
    Some(out)
}
fn picture(page: Page, shade: impl Fn(usize, usize) -> u8) -> Vec<u8> {
    let (w, h) = page.pixels();
    (0..h as usize)
        .flat_map(|y| (0..w as usize).map(move |x| (x, y)))
        .flat_map(|(x, y)| [shade(x, y), (x % 251) as u8, (y % 241) as u8, 255])
        .collect()
}
fn whole(glass: &BTreeMap<u32, Pic>, page: Page) {
    assert!(
        top(glass, page).iter().all(Option::is_some),
        "a part of the page is blank"
    );
}

#[test]
fn a_page_packed_while_it_rested_goes_on_as_one_that_was_not() {
    let mut screens = [Screen::default(), Screen::default()];
    let (mut rigs, mut now) = ([Rig::default(), Rig::default()], Instant::now());
    let tile = |x: usize, y: usize| x / 300 + y / 300;
    let draw = |i: usize| picture(LAPTOP, |x, y| if tile(x, y) == i { 9 } else { 0 });
    for i in 0..8 {
        now += Duration::from_secs(5);
        let want = draw(i);
        for (screen, rig) in screens.iter_mut().zip(&mut rigs) {
            rig.read(&screen.show(want.clone(), LAPTOP, i % 3 == 1, now));
            rig.pass(|_| {});
        }
        assert_eq!(rigs[0].sent, rigs[1].sent, "draw {i}");
        now += GRACE;
        let [packed, plain] = &mut screens;
        packed.pack();
        assert!(packed.holds(LAPTOP) && packed.last.is_empty());
        // The coarse picture of a motion is made sharp from what was packed.
        let settled = [packed.settle(false, now), plain.settle(false, now)];
        for (rig, bytes) in rigs.iter_mut().zip(settled) {
            rig.read(&bytes);
            rig.pass(|_| {});
        }
        assert_eq!(seen(&rigs[0].glass, LAPTOP).as_ref(), Some(&want));
        assert!(screens[0].last() == want && screens[1].last() == want);
        screens[0].pack();
    }
    screens[0].forget();
    assert!(!screens[0].holds(LAPTOP) && screens[0].held() == 0);
}

/// A pane in Warp whose first cell is at `(col, row)` of the window.
fn in_warp(col: u32, row: u32) -> Page {
    let mut cell = LAPTOP.cell;
    cell.host.edge = (1., 36.);
    cell.place = Some(Place {
        col,
        row: Some(row),
    });
    Page {
        cols: 38,
        rows: 30,
        cell,
    }
}
/// The window's pixel a cell of the panel starts at: Warp's own sum.
fn on_glass(page: Page, col: usize, row: usize) -> (f64, f64) {
    let (at, host) = (page.cell.place.unwrap(), page.cell.host);
    let sum = |edge: f32, cells: usize, points: u32| {
        (f64::from(edge) + cells as f64 * f64::from(points)) * f64::from(host.scale)
    };
    (
        sum(host.edge.0, at.col as usize + col, page.cell.points.0),
        sum(
            host.edge.1,
            at.row.unwrap() as usize + row,
            page.cell.points.1,
        ),
    )
}

#[test]
fn every_picture_at_rest_starts_on_a_whole_pixel_of_the_window() {
    // The owner's panel, then the other three ways a pane can fall on half pixels.
    for (col, row) in [(86, 2), (87, 2), (86, 3), (87, 3)] {
        let page = in_warp(col, row);
        let first = page.cell.first();
        assert_eq!(first, ((col as usize + 1) % 2, row as usize % 2));
        let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
        rig.read(&screen.show(picture(page, |_, _| 9), page, true, now));
        rig.pass(|_| {});
        for frame in 0..6_u8 {
            now += STEP;
            rig.read(&screen.show(picture(page, |_, _| frame), page, true, now));
            rig.pass(|glass| whole(glass, page));
        }
        while let Some(wait) = screen.unfinished(now) {
            now += wait;
            rig.read(&screen.settle(false, now));
            rig.pass(|glass| whole(glass, page));
        }
        // Then a small change at rest, at the left edge and in the middle.
        for x in [3, 600] {
            now += Duration::from_secs(1);
            let next = picture(page, |a, b| {
                u8::from(a.abs_diff(x) < 9 && b.abs_diff(700) < 9) * 90 + 5
            });
            rig.read(&screen.show(next.clone(), page, false, now));
            while let Some(wait) = screen.unfinished(now) {
                now += wait;
                rig.read(&screen.settle(false, now));
            }
            rig.pass(|glass| whole(glass, page));
            assert_eq!(seen(&rig.glass, page), Some(next), "{col},{row} at {x}");
        }
        // The panel's pixel 0 is a whole pixel of the window.
        let (x0, y0) = on_glass(page, first.0, first.1);
        let (px, py) = page.cell.at(first.0, first.1);
        let zero = (x0 - f64::from(px), y0 - f64::from(py));
        for pic in rig.glass.values().filter(|p| p.data.len() > 4) {
            // Warp scales a picture that has another size than its cells.
            let cells = (
                pic.area.right - pic.area.left,
                pic.area.bottom - pic.area.top,
            );
            let (w, h) = page.cell.pixels(cells.0, cells.1);
            assert_eq!(pic.size, (w as usize, h as usize), "{:?}", pic.area);
            let (x, y) = on_glass(page, pic.area.left, pic.area.top);
            let span = page.span(pic.area);
            if pic.area.left >= first.0 {
                assert_eq!(x - zero.0, span[0] as f64, "{:?}", pic.area);
            } else {
                // Only the strip of ground at the left edge is half a pixel off.
                assert!(pic.area.right <= first.0 + 1, "{:?}", pic.area);
                assert_eq!(x - zero.0, -0.5);
            }
            if pic.area.top >= first.1 {
                assert_eq!(y - zero.1, span[1] as f64, "{:?}", pic.area);
            } else {
                assert!(pic.area.bottom <= first.1 + 1, "{:?}", pic.area);
                assert_eq!(y - zero.1, -0.5);
            }
        }
        // No line of what is behind shows where the strips end: every pixel's middle is on one.
        let (w, h) = page.pixels();
        let on = |x: f64, y: f64| {
            rig.glass.values().filter(|p| p.data.len() > 4).any(|p| {
                let (left, top) = on_glass(page, p.area.left, p.area.top);
                let (dx, dy) = (x - (left - zero.0), y - (top - zero.1));
                (0. ..p.size.0 as f64).contains(&dx) && (0. ..p.size.1 as f64).contains(&dy)
            })
        };
        for x in 0..w {
            assert!(
                on(f64::from(x) + 0.5, 900.5),
                "{col},{row}: a line at x {x}"
            );
        }
        for y in 0..h {
            assert!(
                on(600.5, f64::from(y) + 0.5),
                "{col},{row}: a line at y {y}"
            );
        }
    }
}

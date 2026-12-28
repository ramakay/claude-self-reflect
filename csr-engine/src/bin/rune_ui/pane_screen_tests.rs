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
const PAGE: Page = Page {
    cols: 10,
    rows: 6,
    cell: cell((8, 16), 1.25),
};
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
/// Warp behind herdr, with Warp's fault: a picture placed somewhere new is kept at its old spot
/// too, until its id goes, and shows whatever its id holds by then (`ImageMap::place`).
#[derive(Default)]
struct Warp {
    held: BTreeMap<u32, (Pic, (usize, usize))>,
    /// Every spot of the window an id was placed at. Only the newest is taken out with it.
    spots: BTreeMap<u32, BTreeSet<(usize, usize)>>,
}
impl Warp {
    fn evict(&mut self, id: u32) {
        if let Some((_, newest)) = self.held.remove(&id) {
            self.spots.get_mut(&id).unwrap().remove(&newest);
        }
    }
    /// herdr brings the window up to `pane`, which starts at the cell `origin`. `folded`: it saw
    /// only the last of several writes, so an id with new pixels is not deleted first.
    fn take(&mut self, pane: &BTreeMap<u32, Pic>, origin: (usize, usize), folded: bool) {
        let gone: Vec<u32> = self.held.keys().copied().collect();
        for id in gone.into_iter().filter(|id| !pane.contains_key(id)) {
            self.evict(id);
        }
        for (id, pic) in pane {
            let new = self
                .held
                .get(id)
                .is_some_and(|(old, _)| old.data != pic.data);
            if new && !folded {
                self.evict(*id);
            }
            let spot = (origin.0 + pic.area.left, origin.1 + pic.area.top);
            self.spots.entry(*id).or_default().insert(spot);
            self.held.insert(*id, (pic.clone(), spot));
        }
    }
    /// Every spot a picture shows at, and the picture.
    fn shown(&self) -> Vec<((usize, usize), &Pic)> {
        let held = self.held.iter();
        held.flat_map(|(id, (pic, _))| self.spots[id].iter().map(move |spot| (*spot, pic)))
            .collect()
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
fn no_cell_goes_blank_while_the_page_moves_however_herdr_folds_the_frames() {
    // herdr passes on every frame, every second one, or one in eight.
    for fold in [1, 2, 8] {
        let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
        rig.read(&screen.show(picture(PAGE, |_, _| 0), PAGE, true, now));
        rig.pass(|_| {});
        for frame in 1..200_usize {
            now += STEP;
            // The whole page, then only its lower part, as a tab change and the dock do.
            let from = if frame % 50 < 25 { 0 } else { 60 };
            let next = picture(PAGE, |_, y| if y >= from { frame as u8 } else { 7 });
            rig.read(&screen.show(next, PAGE, true, now));
            if frame % fold == 0 {
                rig.pass(|glass| whole(glass, PAGE));
            }
            assert!(rig.pane.len() <= LIVE);
        }
    }
}

#[test]
fn one_change_is_one_picture_and_it_goes_on_top() {
    let (mut screen, mut rig, now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(PAGE, |_, _| 1), PAGE, false, now));
    assert_eq!(rig.pane.len(), 1);
    // Every row changes, and one picture holds them all.
    rig.read(&screen.show(picture(PAGE, |_, _| 2), PAGE, true, now + STEP));
    assert_eq!(rig.pane.len(), 2);
    let on_top: BTreeSet<_> = top(&rig.pane, PAGE).into_iter().collect();
    assert_eq!(on_top.len(), 1);
    assert_eq!(rig.pane[&on_top.first().unwrap().unwrap()].data[0], 2);
    // The same page again is no bytes at all.
    assert!(screen
        .show(picture(PAGE, |_, _| 2), PAGE, true, now + STEP)
        .is_empty());
}

#[test]
fn a_small_change_sends_only_its_own_cells() {
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(PAGE, |_, _| 0), PAGE, false, now));
    rig.pass(|_| {});
    let base = rig.sent;
    for i in 1..30_u8 {
        now += Duration::from_secs(1);
        let spot = picture(PAGE, |x, y| {
            if (30..38).contains(&x) && (45..55).contains(&y) {
                i
            } else {
                0
            }
        });
        rig.read(&screen.show(spot.clone(), PAGE, false, now));
        rig.pass(|glass| whole(glass, PAGE));
        // Columns 3 and rows 2: one cell of 10 by 20 pixels.
        // The clear pixels of those that left are 4 bytes each.
        let near = |bytes: usize| (bytes..=bytes + 4 * PARTS).contains(&rig.sent);
        assert!(near(600) || near(base), "{}", rig.sent);
        assert_eq!(seen(&rig.glass, PAGE), Some(spot));
    }
}

#[test]
fn a_moving_picture_holds_the_mean_of_every_block() {
    let width = 41;
    let value = |x: usize, y: usize, c: usize| ((x * 73 + y * 151 + c * 89) % 256) as u8;
    let page: Vec<u8> = (0..29 * width)
        .flat_map(|i| [0, 1, 2, 3].map(|c| value(i % width, i / width, c)))
        .collect();
    for step in 1..=4 {
        for [left, top, right, bottom] in [[0, 0, 41, 29], [3, 5, 40, 28], [7, 7, 8, 8]] {
            let (out, w, h) = cut(&page, width, [left, top, right, bottom], step);
            assert_eq!((w * step).abs_diff(right - left) / step, 0);
            assert_eq!(out.len(), w * h * 3);
            for (i, got) in out.iter().enumerate() {
                let (bx, by, c) = (i / 3 % w, i / 3 / w, i % 3);
                let across = (left + bx * step)..(left + (bx + 1) * step).min(right);
                let down = (top + by * step)..(top + (by + 1) * step).min(bottom);
                let n = (across.len() * down.len()) as u32;
                let sum: u32 = down
                    .flat_map(|y| across.clone().map(move |x| u32::from(value(x, y, c))))
                    .sum();
                assert_eq!(u32::from(*got), (sum + n / 2) / n, "step {step}, {i}");
            }
        }
    }
    assert!(cut(&page, width, [4, 4, 4, 9], 2).0.is_empty());
}

/// The Duck's countdown on Home: a ring in its card and a ring under the dream, each a step
/// further 28 times in five seconds. One block around both was most of the page every time.
#[test]
fn two_small_things_that_move_far_apart_do_not_send_the_page_between_them() {
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(LAPTOP, |_, _| 0), LAPTOP, false, now));
    rig.pass(|_| {});
    let (all, mut sent) = (rig.sent, 0);
    for i in 1..=28_usize {
        now += Duration::from_millis(180);
        // A dot that goes around a ring, and a digit beside it that changes now and then.
        let turn = i as f32 / 28. * std::f32::consts::TAU;
        let (dx, dy) = ((turn.cos() * 30.) as isize, (turn.sin() * 30.) as isize);
        let on = |x: usize, y: usize, cx: isize, cy: isize| {
            let (x, y) = (x as isize - cx, y as isize - cy);
            let dot = (x - dx).abs() < 5 && (y - dy).abs() < 5;
            let digit = (50..60).contains(&x) && y.abs() < 9;
            u8::from(dot) + u8::from(digit) * (i / 6) as u8
        };
        let want = picture(LAPTOP, |x, y| on(x, y, 900, 400) + on(x, y, 200, 1800));
        rig.read(&screen.show(want.clone(), LAPTOP, false, now));
        sent += rig.sent;
        rig.pass(|glass| whole(glass, LAPTOP));
        assert!(seen(&rig.glass, LAPTOP) == Some(want), "step {i}");
    }
    assert!(sent < all, "{sent} bytes of pixels, and a page has {all}");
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

#[test]
fn at_rest_every_pixel_is_the_one_drawn_and_nothing_is_left_under_it() {
    let page = LAPTOP;
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(page, |_, _| 0), page, false, now));
    rig.pass(|_| {});
    for frame in 1..12_u8 {
        now += STEP;
        rig.read(&screen.show(picture(page, |_, _| frame), page, true, now));
        assert!(rig.sent <= MOVING_BYTES + 4, "{}", rig.sent);
        rig.pass(|glass| whole(glass, page));
    }
    assert_eq!(
        seen(&rig.glass, page),
        None,
        "motion is coarse at this size"
    );
    let last = picture(page, |_, _| 11);
    let mut steps = 0;
    while let Some(wait) = screen.unfinished(now) {
        now += wait;
        rig.read(&screen.settle(false, now));
        rig.pass(|glass| whole(glass, page));
        steps += 1;
        assert!(steps < 20, "it never comes to rest");
    }
    assert_eq!(seen(&rig.glass, page), Some(last));
    let pages = rig.pane.values().filter(|p| p.data.len() > 4).count();
    assert_eq!(pages, 1);
    // The next write takes the clear pixels too, and then there is nothing more to say.
    rig.read(&screen.settle(false, now + GRACE));
    assert_eq!(rig.pane.len(), 1);
    assert!(screen.settle(false, now + GRACE * 2).is_empty());
}

#[test]
fn a_title_that_stands_still_stays_sharp_while_the_page_under_it_moves() {
    let page = LAPTOP;
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(page, |_, _| 0), page, false, now));
    // Four rows of title, then a page whose lower edge comes and goes.
    let title = page.span(Area {
        bottom: 4,
        ..page.whole()
    });
    for frame in 1..40_usize {
        now += STEP;
        let end = 1500 + frame * 37 % 700;
        let next = picture(page, |_, y| {
            if y >= title[3] && y < end {
                frame as u8
            } else {
                0
            }
        });
        rig.read(&screen.show(next, page, true, now));
        for id in top(&rig.pane, page)[..4 * page.cols].iter().flatten() {
            let pic = &rig.pane[id];
            assert_eq!(pic.size.0, page.pixels().0 as usize, "frame {frame}");
        }
    }
}

#[test]
fn a_part_starts_and_ends_on_whole_pixels() {
    let laptop = LAPTOP;
    // A cell is 32.5 by 72.5 pixels, so only every second edge is whole.
    let area = laptop.around([40, 80, 41, 81]);
    assert_eq!((area.left, area.right, area.top, area.bottom), (0, 2, 0, 2));
    assert_eq!(laptop.span(area), [0, 0, 65, 145]);
    // The last column and row are odd and take what is left.
    let (w, h) = laptop.pixels();
    let area = laptop.around([w as usize - 1, h as usize - 1, w as usize, h as usize]);
    assert_eq!(
        (area.left, area.right, area.top, area.bottom),
        (34, 35, 30, 31)
    );
    // At a zoom with no whole edge the page is never cut.
    let odd = Page {
        cell: cell((13, 29), 2.2),
        ..laptop
    };
    assert_eq!(odd.around([40, 80, 41, 81]), odd.whole());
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

#[test]
fn a_quarter_pixel_shift_shows_the_pixels_that_were_drawn() {
    // Type on the panel's ground: soft edges between 60 and 200.
    let drawn: Vec<u8> = (0..90_u32)
        .flat_map(|x| [60 + (x * x * 7 % 141) as u8; 3])
        .collect();
    let mut sent = drawn.clone();
    straighten(&mut sent, 30, 0.25);
    assert_ne!(sent, drawn);
    let rows = sent.as_chunks::<90>().0.iter();
    for (row, want) in rows.zip(drawn.as_chunks::<90>().0) {
        for x in 0..30 {
            let left = f32::from(row[x.max(1) * 3 - 3]);
            let left = if x == 0 { f32::from(row[0]) } else { left };
            let shown = 0.75 * f32::from(row[x * 3]) + 0.25 * left;
            let off = (shown - f32::from(want[x * 3])).abs();
            assert!(off <= 17., "{x}: {shown} for {}", want[x * 3]);
            // Exact, but for a step that needs more than white or less than black.
            if (1..255).contains(&row[x * 3]) {
                assert!(off <= 0.5, "{x}: {shown} for {}", want[x * 3]);
            }
        }
    }
    let mut same = drawn.clone();
    straighten(&mut same, 30, 0.);
    assert_eq!(same, drawn);
}

#[test]
fn a_smaller_page_after_a_resize_leaves_nothing_of_the_larger_one() {
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(PAGE, |_, _| 1), PAGE, false, now));
    rig.pass(|_| {});
    let small = Page { cols: 7, ..PAGE };
    now += STEP;
    rig.read(&screen.show(picture(small, |_, _| 2), small, false, now));
    rig.pass(|glass| whole(glass, small));
    while let Some(wait) = screen.unfinished(now) {
        now += wait;
        rig.read(&screen.settle(false, now));
    }
    let left: Vec<_> = rig.pane.values().filter(|p| p.data.len() > 4).collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].area, small.whole());
}

#[test]
fn a_page_is_sent_whole_again_after_a_while_whatever_is_on_screen() {
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(PAGE, |_, _| 0), PAGE, false, now));
    assert!(!screen.worn(now + REPAIR));
    assert!(screen.worn(now + RENEW));
    now += RENEW;
    // The panel then forgets what it sent, and a picture the terminal lost is back.
    rig.pane.clear();
    screen.forget();
    let page = picture(PAGE, |_, _| 0);
    rig.read(&screen.show(page.clone(), PAGE, false, now));
    assert_eq!(seen(&rig.pane, PAGE), Some(page));
    assert!(!screen.worn(now + REPAIR));
}

#[test]
fn a_part_the_terminal_lost_is_back_in_a_minute_without_the_whole_page() {
    let (mut screen, mut rig, mut now) = (Screen::default(), Rig::default(), Instant::now());
    rig.read(&screen.show(picture(LAPTOP, |_, _| 0), LAPTOP, false, now));
    let all = rig.sent;
    assert!(screen.mend(now + REPAIR).is_empty(), "a page without parts");
    // Two parts, and the terminal loses one of them.
    let one = |x: usize, y: usize| (400..500).contains(&x) && (300..400).contains(&y);
    let two = |x: usize, y: usize| (600..700).contains(&x) && (500..600).contains(&y);
    now += STEP;
    rig.read(&screen.show(
        picture(LAPTOP, |x, y| u8::from(one(x, y))),
        LAPTOP,
        false,
        now,
    ));
    let lost: Vec<u32> = rig.pane.keys().copied().collect();
    let page = picture(LAPTOP, |x, y| u8::from(one(x, y)) + 2 * u8::from(two(x, y)));
    now += STEP;
    rig.read(&screen.show(page.clone(), LAPTOP, false, now));
    rig.pane.remove(lost.last().unwrap());
    assert!(seen(&rig.pane, LAPTOP).is_some_and(|seen| seen != page));
    assert!(screen.mend(now + REPAIR / 2).is_empty(), "too soon");
    screen.pack();
    now += REPAIR;
    assert!(!screen.worn(now));
    rig.read(&screen.mend(now));
    assert!(rig.sent * 5 < all, "{} of {all} bytes", rig.sent);
    assert!(seen(&rig.pane, LAPTOP) == Some(page.clone()));
    // Once is enough, and what it covers leaves as always.
    now += REPAIR;
    assert!(screen.mend(now).is_empty());
    while let Some(wait) = screen.unfinished(now) {
        now += wait;
        rig.read(&screen.settle(false, now));
    }
    assert!(seen(&rig.pane, LAPTOP) == Some(page));
}

#[test]
fn the_warp_model_shows_a_reused_id_at_its_old_spot() {
    // The fault itself, so that the test below can be trusted: an id parked in the first cell,
    // herdr moves the pane by a column, and the id comes back as a tile elsewhere.
    let pic = |left, top, size: usize| Pic {
        area: Area {
            left,
            top,
            right: left + size,
            bottom: top + size,
        },
        z: -9,
        size: (size, size),
        data: vec![7; size * size * 3],
    };
    let mut warp = Warp::default();
    warp.take(&BTreeMap::from([(5, pic(0, 0, 1))]), (86, 2), false);
    warp.take(&BTreeMap::from([(5, pic(0, 0, 1))]), (85, 2), false);
    warp.take(&BTreeMap::from([(5, pic(20, 9, 8))]), (85, 2), false);
    let spots: Vec<_> = warp.shown().into_iter().map(|(spot, _)| spot).collect();
    assert_eq!(spots, [(86, 2), (105, 11)]);
}

#[test]
fn nothing_old_is_left_in_warp_whatever_herdr_does_with_the_pane() {
    let small = |col| Page {
        cols: 12,
        rows: 8,
        ..in_warp(col, 2)
    };
    // herdr may pass every write on, or fold several into one.
    for fold in [1, 3, 12] {
        let (mut screen, mut rig) = (Screen::new(true), Rig::default());
        let (mut warp, mut now, mut writes) = (Warp::default(), Instant::now(), 0);
        let mut run = |screen: &mut Screen, rig: &mut Rig, page: Page, want: Vec<u8>, moving| {
            now += STEP;
            rig.read(&screen.show(want.clone(), page, moving, now));
            writes += 1;
            if !moving {
                while let Some(wait) = screen.unfinished(now) {
                    now += wait;
                    rig.read(&screen.settle(false, now));
                }
            }
            (!moving || writes % fold == 0, want)
        };
        let check = |warp: &mut Warp, rig: &Rig, page: Page, want: &[u8], what: &str| {
            let place = page.cell.place.unwrap();
            let origin = (place.col as usize, place.row.unwrap() as usize);
            warp.take(&rig.pane, origin, fold > 1);
            // Every spot Warp still shows is where the panel has that picture now.
            for ((x, y), pic) in warp.shown() {
                let here = (origin.0 + pic.area.left, origin.1 + pic.area.top);
                let clear = pic.data.len() == 4;
                assert!(
                    clear || (x, y) == here,
                    "{what}, folded {fold}: a ghost at {x},{y}"
                );
            }
            assert_eq!(seen(&rig.pane, page).as_deref(), Some(want), "{what}");
        };
        let mut shade = 0_u8;
        let mut page = small(86);
        // Small changes here and there, as a quota figure, an icon or a status dot makes them.
        let mut tiles = |page: Page, light: u8| {
            shade = shade.wrapping_add(1);
            let (at, up) = (usize::from(shade) * 37 % 300, usize::from(shade) * 53 % 500);
            let mark = shade;
            picture(page, move |x, y| {
                let tile = x.abs_diff(at) < 30 && y.abs_diff(up) < 40;
                if tile {
                    mark
                } else {
                    light
                }
            })
        };
        for (what, col, light) in [
            ("start", 86, 200),
            ("after another workspace", 86, 200),
            ("a column to the left", 85, 200),
            ("dark", 85, 20),
            ("back again", 86, 20),
            ("light", 86, 200),
        ] {
            if what == "after another workspace" {
                // herdr takes every picture away and places it again.
                warp.take(&BTreeMap::new(), (86, 2), false);
                warp.take(&rig.pane, (86, 2), false);
            }
            if col as usize != page.cell.place.unwrap().col as usize {
                // herdr moves what is up before the panel knows.
                warp.take(&rig.pane, (col as usize, 2), false);
                page = small(col);
            }
            for n in 0..45 {
                let want = tiles(page, light);
                let (look, want) = run(&mut screen, &mut rig, page, want, n % 9 > 5);
                if look && n % 9 <= 5 {
                    check(&mut warp, &rig, page, &want, what);
                }
            }
        }
    }
}

#[test]
fn pictures_of_an_earlier_process_go_after_the_first_page_is_up() {
    let mut rig = Rig::default();
    let old = Pic {
        area: PAGE.whole(),
        z: -2,
        size: (1, 9),
        data: vec![1; 27],
    };
    rig.pane.insert(7, old);
    rig.pass(|_| {});
    let (mut screen, mut now) = (Screen::default(), Instant::now());
    let first = screen.show(picture(PAGE, |_, _| 3), PAGE, false, now);
    assert!(!String::from_utf8_lossy(&first).contains("\x1b[2J"));
    rig.read(&first);
    rig.pass(|glass| whole(glass, PAGE));
    assert!(rig.pane.contains_key(&7));
    now += screen.unfinished(now).expect("the old one is still there");
    rig.read(&screen.settle(false, now));
    rig.pass(|glass| whole(glass, PAGE));
    assert!(!rig.pane.contains_key(&7));
    assert_eq!(screen.unfinished(now), None);
}

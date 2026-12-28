//! Transparent, resolution-independent chart marks. Labels and values live in Rune.
use super::Chart;
use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

type Point = (f32, f32);
type Ink = (u32, u8);

struct Plot {
    pm: Pixmap,
    transform: Transform,
    width: f32,
    accent: u32,
    other: u32,
    ink: u32,
    gold: u32,
    warning: u32,
}

pub(super) fn draw(kind: &Chart, w: u32, h: u32, p: super::theme::Palette, light: bool) -> Vec<u8> {
    let Some(pm) = Pixmap::new(w, h) else {
        return Vec::new();
    };
    let scale = h as f32 / 50.;
    let mut plot = Plot {
        pm,
        transform: Transform::from_scale(scale, scale),
        width: w as f32 / scale,
        accent: p.accent,
        other: p.other,
        ink: p.fg,
        gold: if light { 0xa45c00 } else { 0xffcd76 },
        warning: if light { 0xa32618 } else { 0xff9379 },
    };
    match kind {
        Chart::Compare {
            baseline,
            current,
            total,
        } if *total > 0 && baseline <= total && current <= total => {
            plot.compare(*baseline, *current, *total)
        }
        Chart::Size { bytes, limit } if *limit > 0 => plot.size(*bytes, *limit),
        Chart::Quota { left } => plot.quota(*left),
        Chart::Transfer { moved } => plot.transfer(*moved),
        _ => plot.missing(),
    }
    plot.pm.take_demultiplied()
}

fn paint((rgb, a): Ink) -> Paint<'static> {
    let mut brush = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    let [_, r, g, b] = rgb.to_be_bytes();
    brush.set_color_rgba8(r, g, b, a);
    brush
}

impl Plot {
    fn stroke(&mut self, path: PathBuilder, width: f32, color: Ink) {
        let Some(path) = path.finish() else { return };
        let style = Stroke {
            width,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        self.pm
            .stroke_path(&path, &paint(color), &style, self.transform, None);
    }
    fn line(&mut self, p: Point, q: Point, width: f32, color: Ink) {
        let mut path = PathBuilder::new();
        path.move_to(p.0, p.1);
        path.line_to(q.0, q.1);
        self.stroke(path, width, color);
    }
    fn dot(&mut self, (x, y): Point, r: f32, color: Ink) {
        if let Some(path) = PathBuilder::from_circle(x, y, r) {
            self.pm.fill_path(
                &path,
                &paint(color),
                FillRule::Winding,
                self.transform,
                None,
            );
        }
    }
    fn arc(&mut self, (x, y): Point, r: f32, start: f32, end: f32, width: f32, color: Ink) {
        let mut path = PathBuilder::new();
        let steps = ((end - start).abs() / 5.).ceil() as usize;
        for i in 0..=steps {
            let a = (start + (end - start) * i as f32 / steps.max(1) as f32).to_radians();
            let (xx, yy) = (x + r * a.cos(), y + r * a.sin());
            if i == 0 {
                path.move_to(xx, yy)
            } else {
                path.line_to(xx, yy)
            }
        }
        self.stroke(path, width, color);
    }
    // Centerline endpoints are the two values; a sliver keeps its real width.
    fn bar(&mut self, l: f32, r: f32, y: f32, height: f32, color: Ink) {
        if r <= l {
            return;
        }
        if r - l < height {
            self.line(
                ((l + r) / 2., y - (height - r + l) / 2.),
                ((l + r) / 2., y + (height - r + l) / 2.),
                r - l,
                color,
            );
        } else if r - l == height {
            self.dot(((l + r) / 2., y), height / 2., color);
        } else {
            self.line((l + height / 2., y), (r - height / 2., y), height, color);
        }
    }
    fn compare(&mut self, baseline: u32, current: u32, total: u32) {
        let w = (self.width - 6.).max(1.);
        // Unordered tallies. Highlight only the excess count in the longer row.
        let delta = if current > baseline {
            self.gold
        } else {
            self.warning
        };
        let shared = current.min(baseline);
        let longer = current.max(baseline);
        let cell = w / total as f32;
        for (y, count, k, alpha) in [
            (12.5, baseline, self.other, 180),
            (37.5, current, self.accent, 255),
        ] {
            if total > 160 || cell * self.transform.sx < 2. {
                let end = 3. + cell * count as f32;
                self.bar(3., 3. + w, y, 12., (self.ink, 42));
                self.bar(3., 3. + cell * shared as f32, y, 12., (k, alpha));
                self.bar(3. + cell * shared as f32, end, y, 12., (delta, 255));
                continue;
            }
            for i in 0..total {
                let x = 3. + (i as f32 + 0.5) * cell;
                let sw = (cell * 0.67).min(10.);
                let extra = i >= shared && i < count;
                let half = if extra { 7.5 } else { 5.5 };
                let ink = if i >= count {
                    (self.ink, 46)
                } else if extra {
                    (delta, 255)
                } else {
                    (k, alpha)
                };
                self.line((x, y - half), (x, y + half), sw, ink);
            }
        }
        if longer != shared {
            let a = 3. + cell * shared as f32;
            let b = 3. + cell * longer as f32;
            self.line((a, 25.), (b, 25.), 1.2, (delta, 215));
            self.line((a, 23.), (a, 27.), 1., (delta, 215));
            self.line((b, 23.), (b, 27.), 1., (delta, 215));
        }
    }
    fn size(&mut self, bytes: u64, limit: u64) {
        // Above: full scale. Below: zoom around the limit, expanding to include
        // the actual value and clipping the lower bound at zero.
        let ratio = bytes as f64 / limit as f64;
        let (low, high) = super::size_range(bytes, limit);
        let context = (ratio + 0.04).max(1.06);
        let w = (self.width - 12.).max(1.);
        let px = |v: f64| 6. + w * (v / context).clamp(0., 1.) as f32;
        let limit_x = px(1.);
        let end = px(ratio);
        let k = if bytes >= limit {
            self.warning
        } else {
            self.accent
        };
        self.bar(6., 6. + w, 8., 5., (self.ink, 65));
        self.bar(6., end, 8., 5., (k, 228));
        self.line((limit_x, 2.), (limit_x, 14.), 1.6, (self.gold, 255));
        for (index, v) in [low, high].into_iter().enumerate() {
            self.line(
                (px(v), 13.),
                (6. + w * index as f32, 25.),
                0.9,
                (self.other, 124),
            );
        }
        let zoom_px = |v: f64| 6. + w * ((v - low) / (high - low)).clamp(0., 1.) as f32;
        let mid = zoom_px(1.);
        let actual = zoom_px(ratio);
        self.bar(6., w + 6., 34., 10., (self.ink, 33));
        for tick in 0..=10 {
            let x = 6. + w * tick as f32 / 10.;
            self.line(
                (x, 41.),
                (x, if tick % 5 == 0 { 46. } else { 43. }),
                1.,
                (self.ink, 115),
            );
        }
        self.bar(mid.min(actual), mid.max(actual), 34., 10., (k, 188));
        self.dot((actual, 34.), 7.2, (k, 58));
        self.dot((actual, 34.), 4.1, (k, 255));
        self.dot((actual, 34.), 1.7, (self.ink, 237));
        self.line((mid, 24.), (mid, 45.), 1.8, (self.gold, 255));
    }
    fn quota(&mut self, left: [Option<u8>; 3]) {
        let w = (self.width - 12.).max(1.);
        for (i, value) in left.into_iter().enumerate() {
            let y = 50. * (2 * i + 1) as f32 / 6.;
            let k = [self.gold, self.accent, self.other][i];
            let Some(percent) = value.filter(|v| *v <= 100) else {
                self.line((6., y - 3.25), (6. + w, y - 3.25), 0.85, (self.ink, 105));
                self.line((6., y + 3.25), (6. + w, y + 3.25), 0.85, (self.ink, 105));
                self.arc((6., y), 3.25, 90., 270., 0.85, (self.ink, 105));
                self.arc((6. + w, y), 3.25, -90., 90., 0.85, (self.ink, 105));
                for j in 0..(w / 10.) as usize {
                    let x = 9. + j as f32 * 10.;
                    self.line((x, y + 2.), (x + 3., y - 2.), 1., (self.ink, 90));
                }
                continue;
            };
            let end = 6. + w * percent as f32 / 100.;
            self.bar(6., 6. + w, y, 7., (self.ink, 46));
            self.bar(6., end, y, 7., (k, 237));
            for j in 1..10 {
                let x = 6. + w * j as f32 / 10.;
                self.line((x, y - 2.), (x, y + 2.), 0.8, (self.ink, 119));
            }
            if percent > 0 {
                self.dot((end, y), 5.2, (k, 62));
                self.dot((end, y), 3.6, (k, 255));
                self.dot((end, y), 1.4, (self.ink, 237));
            }
        }
    }
    fn missing(&mut self) {
        let center = (self.width / 2., 25.);
        for i in 0..8 {
            let a = 15. + i as f32 * 35.;
            self.arc(center, 16., a, a + 20., 3., (self.other, 90 + i * 18));
        }
        self.arc(center, 10., 45., 260., 1., (self.ink, 95));
        self.line(
            (center.0 - 4., 25.),
            (center.0 + 4., 25.),
            2.5,
            (self.ink, 180),
        );
    }
    fn transfer(&mut self, moved: bool) {
        let x = self.width / 2.;
        let gap = 16_f32.min(self.width * 0.24);
        let source = (x - gap, 27.);
        let dest = (x + gap, 27.);
        let holder = if moved { dest } else { source };
        self.dot(source, 4., (self.other, 255));
        self.dot(dest, 4., (self.accent, 255));
        self.arc(holder, 8., 0., 360., 1.7, (self.gold, 242));
        if moved {
            let mut arc = PathBuilder::new();
            arc.move_to(source.0, 17.);
            arc.cubic_to(x - 9., 6., x + 8., 6., dest.0, 16.);
            self.stroke(arc, 1.6, (self.gold, 222));
            self.line((dest.0 - 6., 15.5), (dest.0, 16.), 1.5, (self.gold, 222));
            self.line((dest.0, 16.), (dest.0 - 0.6, 10.5), 1.5, (self.gold, 222));
        } else {
            self.arc(dest, 8., 0., 360., 1., (self.other, 114));
        }
        self.line(
            (holder.0 - 5., 43.),
            (holder.0 + 5., 39.),
            4.5,
            (self.gold, 249),
        );
        self.line(
            (holder.0 - 5., 42.3),
            (holder.0 + 4., 38.7),
            1.,
            (self.ink, 170),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(kind: &Chart) -> Vec<u8> {
        draw(
            kind,
            512,
            100,
            super::super::theme::Look::Tide.palette(),
            false,
        )
    }
    fn pixel(bytes: &[u8], x: usize, y: usize) -> &[u8] {
        let p = (y * 512 + x) * 4;
        &bytes[p..p + 4]
    }
    #[test]
    fn compare_cells_count_the_aggregate_difference_in_both_directions() {
        for (base, now) in [(21, 24), (24, 21), (0, 0), (50, 50)] {
            let bytes = picture(&Chart::Compare {
                baseline: base,
                current: now,
                total: 50,
            });
            for (y, n) in [(25, base), (75, now)] {
                let mut count = 0;
                let mut changes = 0;
                for i in 0..50 {
                    let px = pixel(&bytes, 11 + i * 10, y);
                    if px[3] > 128 {
                        count += 1;
                    }
                    if px[3] > 240 && px[0] > 245 {
                        changes += 1;
                    }
                }
                assert_eq!(count, n);
                assert_eq!(changes, n - base.min(now));
            }
        }
    }
    #[test]
    fn no_reading_does_not_draw_an_empty_meter_or_a_zero_count() {
        let empty = picture(&Chart::Quota {
            left: [Some(0), Some(0), Some(0)],
        });
        let unknown = picture(&Chart::Quota {
            left: [None, Some(0), Some(0)],
        });
        assert_ne!(empty, unknown);
        assert_eq!(&empty[512 * 4 * 33..], &unknown[512 * 4 * 33..]);
        assert_eq!(
            picture(&Chart::Missing),
            picture(&Chart::Size { bytes: 0, limit: 0 })
        );
        assert_eq!(
            picture(&Chart::Missing),
            picture(&Chart::Compare {
                baseline: 4,
                current: 0,
                total: 3
            })
        );
    }
    #[test]
    fn near_limit_marks_are_on_the_correct_side_of_the_gold_rule() {
        let under = picture(&Chart::Size {
            bytes: 99,
            limit: 100,
        });
        let over = picture(&Chart::Size {
            bytes: 101,
            limit: 100,
        });
        assert!(pixel(&under, 208, 68)[3] > 200);
        assert!(pixel(&under, 304, 68)[3] < 100);
        assert!(pixel(&over, 304, 68)[3] > 200);
        assert!(pixel(&over, 208, 68)[3] < 100);
    }
    #[test]
    fn holder_changes_side_and_pixels_have_transparent_corners() {
        for moved in [false, true] {
            let img = draw(
                &Chart::Transfer { moved },
                210,
                150,
                super::super::theme::Look::Folio.palette(),
                true,
            );
            assert_eq!(img.len(), 210 * 150 * 4);
            assert_eq!(img[3], 0);
            let left = img[4 * (210 * 123 + 57) + 3];
            let right = img[4 * (210 * 123 + 153) + 3];
            assert_eq!(left > 200, !moved);
            assert_eq!(right > 200, moved);
        }
    }
}

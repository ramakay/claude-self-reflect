//! Search totals on a shared clockwise scale. The caller owns the center label.
use std::f32::consts::TAU;
use tiny_skia::{
    Color, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

const SIDE: u32 = 312;
const C: f32 = SIDE as f32 / 2.;
const OUTER: f32 = 132.;
const INNER: f32 = 88.;
const BAND: f32 = 38.;

pub(super) fn draw(baseline: u32, current: u32, total: u32, accent: u32, other: u32) -> Vec<u8> {
    if total == 0 || baseline > total || current > total {
        return Vec::new();
    }
    let mut image = Pixmap::new(SIDE, SIDE).expect("fixed ring image");
    ring(&mut image, OUTER, current, total, rgb(accent));
    ring(&mut image, INNER, baseline, total, rgb(other));
    image.take_demultiplied()
}

fn rgb(value: u32) -> [u8; 3] {
    let [_, r, g, b] = value.to_be_bytes();
    [r, g, b]
}

fn ring(pm: &mut Pixmap, radius: f32, count: u32, total: u32, rgb: [u8; 3]) {
    let [r, g, b] = rgb;
    let tip = rgb.map(|v| v.saturating_add((255 - v) / 5));
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(r, g, b, 39);
    let stroke = Stroke {
        width: BAND,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    let circle = PathBuilder::from_circle(C, C, radius).unwrap();
    let id = Transform::identity();
    pm.stroke_path(&circle, &paint, &stroke, id, None);
    if count == 0 {
        return;
    }
    let sweep = TAU * (count as f32 / total as f32);
    let top = C - radius;
    let [tr, tg, tb] = tip;
    paint.shader = LinearGradient::new(
        Point::from_xy(C, top),
        Point::from_xy(C, C + radius),
        vec![
            GradientStop::new(0., Color::from_rgba8(r, g, b, 255)),
            GradientStop::new(1., Color::from_rgba8(tr, tg, tb, 255)),
        ],
        SpreadMode::Pad,
        id,
    )
    .unwrap();
    if count == total {
        pm.stroke_path(&circle, &paint, &stroke, id, None);
    } else {
        // Cubic pieces of at most 45 degrees, joined as one stroke to avoid seams.
        let n = (sweep / (TAU / 8.)).ceil().max(1.) as usize;
        let step = sweep / n as f32;
        let k = 4. * radius / 3. * (step / 4.).tan();
        let mut path = PathBuilder::new();
        path.move_to(C, top);
        for i in 0..n {
            let (s0, c0) = (step * i as f32).sin_cos();
            let (s1, c1) = (step * (i + 1) as f32).sin_cos();
            let (x, y) = (C + radius * s1, C - radius * c1);
            path.cubic_to(
                C + radius * s0 + k * c0,
                C - radius * c0 + k * s0,
                x - k * c1,
                y - k * s1,
                x,
                y,
            );
        }
        if let Some(arc) = path.finish() {
            pm.stroke_path(&arc, &paint, &stroke, id, None);
        }
    }
    if radius * sweep >= BAND {
        let mut arrow = PathBuilder::new();
        arrow.move_to(C - 8., top);
        arrow.line_to(C + 11., top);
        arrow.move_to(C + 4., top - 7.);
        arrow.line_to(C + 11., top);
        arrow.line_to(C + 4., top + 7.);
        let pen = Stroke {
            width: 4.,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        let luminance = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
        let arrow_ink = if luminance > 155. { 24 } else { 255 };
        paint.set_color_rgba8(arrow_ink, arrow_ink, arrow_ink, 255);
        pm.stroke_path(&arrow.finish().unwrap(), &paint, &pen, id, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(a: u32, b: u32, n: u32) -> Vec<u8> {
        draw(a, b, n, 0xfa2c63, 0x007aff)
    }
    fn pixel(image: &[u8], x: usize, y: usize) -> &[u8] {
        let p = (y * SIDE as usize + x) * 4;
        &image[p..p + 4]
    }

    #[test]
    fn invalid_totals_are_absent_and_zero_has_tracks_only() {
        for (a, b, n) in [(0, 0, 0), (5, 1, 4), (1, 5, 4)] {
            assert!(picture(a, b, n).is_empty());
        }
        let blank = picture(0, 0, 50);
        assert_eq!(blank.len(), 312 * 312 * 4);
        for y in [24, 68] {
            assert_eq!(pixel(&blank, 156, y)[3], 39);
        }
        assert!(blank.as_chunks::<4>().0.iter().all(|p| p[3] <= 39));
    }

    #[test]
    fn clockwise_sweeps_are_independent_and_leave_room_for_the_label() {
        let image = picture(1, 3, 4);
        let pink = pixel(&image, 156, 288);
        let blue = pixel(&image, 244, 156);
        assert!(pink[0] > 240 && pink[1] < 90 && pink[3] == 255);
        assert!(blue[0] < 80 && blue[2] == 255 && blue[3] == 255);
        assert_eq!(pixel(&image, 156, 244)[3], 39);
        assert_eq!(pixel(&image, 63, 63)[3], 39);
        for (x, y) in [(0, 0), (156, 156), (156, 46)] {
            assert_eq!(pixel(&image, x, y)[3], 0);
        }
        for y in [24, 68] {
            assert_eq!(pixel(&image, 156, y)[3], 255);
        }
        assert_eq!(pixel(&picture(4, 4, 4), 63, 63)[3], 255);
    }
}

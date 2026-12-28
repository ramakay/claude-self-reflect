//! Cached, resolution-independent lighting samples for the Home controls.
//! Only the field is textured. Glyphs, labels and hit regions stay native Rune elements.
use super::*;
use std::cell::RefCell;
thread_local! {
    static MAPS:RefCell<std::collections::HashMap<(bool,bool),Pixels>>=RefCell::new(Default::default());
}
pub(super) fn field(w: f32, h: f32, wide: bool, dark: bool) -> El {
    MAPS.with(|maps| {
        let mut maps = maps.borrow_mut();
        let pixels = maps
            .entry((wide, dark))
            .or_insert_with(|| paint(wide, dark));
        area(0., 0., w, h).pixels(pixels).a11y_hidden()
    })
}
// Two static surfaces. Shader-like height field, with light on the lower lip
// and the top and side walls casting an occlusion shadow into the recess.
pub(super) fn well(s: &State, w: f32, h: f32, dark: bool, solid: bool, reduced: bool) -> El {
    let base = el()
        .size(w, h)
        .radius(23.)
        .continuous_corners()
        .clip_rounded(23.)
        .fill(c(if dark { 0x172632 } else { 0xdce7ec }, 1.));
    if solid {
        return base;
    }
    thread_local! {static WELLS:RefCell<[Option<Pixels>;2]>=const {RefCell::new([None,None])};}
    WELLS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let img = cache[dark as usize].get_or_insert_with(|| {
            let mut buf = Vec::with_capacity(1048 * 364 * 4);
            for y in 0..364 {
                let v = y as f32 * 0.5 - 91.;
                for x in 0..1048 {
                    let u = x as f32 * 0.5 - 262.;
                    let a = u.abs() - 239.;
                    let b = v.abs() - 68.;
                    let depth = (23. - (a.max(0.).hypot(b.max(0.)) + a.max(b).min(0.))).max(0.);
                    let lip = (v / 91.).clamp(-1., 1.);
                    let shade = (1. - lip) * (-depth / 5.).exp();
                    let light = (1. + lip) * (-depth / 1.25).exp();
                    let d = (v + 4. + 30. * (u / 195.).clamp(-1., 1.).cos()).abs();
                    let grain = ((x * 23 + y * 373 + x * y * 11) % 41) as f32 / 41. - 0.5;
                    let stipple = if x % 10 == 5 && y % 10 == 5 { 8. } else { 0. };
                    let l = grain * 6. + light * 32. - shade * if dark { 21. } else { 43. };
                    let band = (-d * d / 1150.).exp();
                    let rgb = if dark {
                        let i = l + band * 11. + stipple;
                        [19. + i, 32. + i + 4. * band, 43. + i + 3. * band]
                    } else {
                        let i = l - band * 10. - stipple;
                        [217. + i - 7. * band, 230. + i, 237. + i]
                    };
                    buf.extend([rgb[0] as u8, rgb[1] as u8, rgb[2] as u8, 255]);
                }
            }
            Pixels::from_rgba(1048, 364, buf)
        });
        let field = s.artwork(
            rune::ElementShader::new(include_str!("bridge.wgsl")).uniform_f32(if dark {
                1.
            } else {
                0.
            }),
            !reduced,
        );
        base.child(area(0., 0., w, h).pixels(img).shader(field).a11y_hidden())
            .child(
                area(0., 0., w, h)
                    .radius(23.)
                    .continuous_corners()
                    .border_gradient(1.4, c(0x040e18, 0.72), c(0xffffff, 0.77))
                    .a11y_hidden(),
            )
    })
}
fn paint(wide: bool, dark: bool) -> Pixels {
    let (w, h) = if wide {
        (784usize, 326usize)
    } else {
        (384, 312)
    };
    let mut rgba = Vec::with_capacity(w * h * 4);
    let mut seed = 13281u32;
    let bell = |d: f32| (-d * d).exp();
    for y in 0..h {
        let t = y as f32 / h as f32;
        let dy = t - if wide { 0.465 } else { 0.437 };
        for x in 0..w {
            let dx = (x as f32 - w as f32 * 0.5) / h as f32;
            let r = dx.hypot(dy);
            let q = if wide {
                (dx.abs() - 0.60).max(0.).hypot(dy)
            } else {
                r
            };
            let dusk = bell(q / 0.31);
            let beam = bell(dx / (0.008 + 0.027 * t)) * bell((dy + 0.25) / 0.19);
            let light = bell(dx / 0.103) * bell((dy + 0.20) / 0.053);
            let rim = bell((q - 0.216) / 0.027) * bell((dy + 0.134) / 0.145);
            let dust =
                bell((((x % 10) as f32 - 5.).hypot((y % 10) as f32 - 5.)) / 1.26) * bell(q / 0.38);
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let grain = (seed as f32 / u32::MAX as f32 - 0.5) * 9.;
            let l = 18. * dusk + 42. * dust + 41. * rim + 99. * light + 90. * beam + grain;
            let col = if dark {
                [10. + l, 17. + l * 1.03, 24. + l * 1.07]
            } else {
                let shade = 30. * dusk + 47. * dust + grain - 36. * rim - 55. * light - 60. * beam;
                [229. - shade, 236. - shade, 242. - shade]
            };
            rgba.extend_from_slice(&[
                col[0] as u8,
                col[1] as u8,
                col[2] as u8,
                if wide { 216 } else { 165 },
            ]);
        }
    }
    Pixels::from_rgba(w as u32, h as u32, rgba)
}

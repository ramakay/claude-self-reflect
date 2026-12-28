//! Two cached editorial covers painted directly into Rune pixel surfaces.
use super::*;
use std::cell::OnceCell;
thread_local! {
    // One replaceable paint surface for each cover in each size class.
    static ART:[std::cell::RefCell<Option<(u32,Pixels)>>;4]=std::array::from_fn(|_|std::cell::RefCell::new(None));
}
/// Keep a single texture for both the sharp scene and its out-of-focus continuation.
/// The caption measures itself. Its height never stretches the sun or the moon.
pub(super) fn cover(s: &State, w: f32, horizon: f32, sky: bool, opaque: bool) -> El {
    let h = horizon + 26.;
    let mut scene = el().absolute(0., 0.).w(w).h_full().a11y_hidden();
    let base = |pixels: &Pixels| {
        let backdrop = el().absolute(0., 0.).w(w).h_full().pixels(pixels);
        let detail = area(0., 0., w, h).pixels(pixels);
        (backdrop, detail)
    };
    let aspect = ((w / h.max(1.)).clamp(1., 6.) * 32.).round() as u32;
    let (backdrop, detail) = ART.with(|cache| {
        let mut slot = cache[usize::from(sky) + 2 * usize::from(w > 360.)].borrow_mut();
        if slot.as_ref().map(|t| t.0) != Some(aspect) {
            *slot = Some((aspect, paint(sky, aspect as f32 / 32.)));
        }
        base(&slot.as_ref().unwrap().1)
    });
    let ink = if sky { 0x0c1837 } else { 0x281626 };
    if opaque {
        scene = scene.fill(c(ink, 1.));
    } else {
        // Start the blur behind the still-opaque part of the scene, so there is
        // no horizontal seam even while the cover grows to fit a long question.
        let scrim = el()
            .absolute(0., horizon - 35.)
            .w(w)
            .h_full()
            .backdrop_blur(17.0)
            .gradient(c(ink, if sky { 0.48 } else { 0.62 }), c(ink, 0.26));
        scene = scene.child(backdrop).child(scrim);
    }
    let mut art = area(0., 0., w, h).clip_rounded(0.).child(detail);
    if std::env::var_os("CSR_RUNE_STILL").is_none() {
        art = animate(s, art, w, h, sky);
    }
    scene.child(art.mask_fade_y(0., 57. / h))
}
fn animate(s: &State, mut art: El, w: f32, h: f32, sky: bool) -> El {
    thread_local! {
        static LAYERS:[OnceCell<Pixels>;4]=std::array::from_fn(|_|OnceCell::new());
    }
    LAYERS.with(|layers| {
        for i in if sky { 0..3 } else { 3..4 } {
            let (time, start, end) = match i {
                0 => (17., -0.5, 0.),
                1 => (11., 0., -0.5),
                2 => (8.5, -0.5, 0.),
                _ => (8., -1., 1.),
            };
            let width = if sky { w * 2. } else { w };
            let image = area(0., 0., width, h).pixels(layers[i].get_or_init(|| film(i)));
            let layer = if crate::art_hz() == 0 {
                image.looping(
                    rune::LoopSpec::slide(time, [start, 0.], [end, 0.])
                        .easing(rune::Easing::LINEAR)
                        .fps(20.),
                )
            } else {
                s.art_requested.set(true);
                let phase = (s.art_epoch.elapsed().as_secs_f64() / time).fract() as f32;
                image.absolute(width * (start + (end - start) * phase), 0.)
            };
            art = art.child(layer);
        }
        art
    })
}
fn film(i: usize) -> Pixels {
    let (w, h) = (640, 160);
    let mut buf = Vec::with_capacity(w * h * 4);
    for j in 0..h {
        let y = j as f32 / h as f32;
        for k in 0..w {
            let x = k as f32 / w as f32;
            if i == 3 {
                let u = x - 0.54 + (y - 0.46) * 0.31;
                let f = glow(u / 0.115)
                    + 0.49 * glow((u - 0.134) / 0.026)
                    + 0.3 * glow((u + 0.19) / 0.038);
                let a = glow((y - 0.44) / 0.27) * f;
                buf.extend([255, 222, 137, (a * 87.) as u8]);
            } else {
                let n = i as f32;
                let phase = x * std::f32::consts::TAU * 2.;
                let d = y
                    - (0.69
                        + n * 0.093
                        + 0.071 * (phase + n).sin()
                        + 0.018 * (phase * 2. - n).cos());
                let glow = glow(d / 0.007);
                let rgb = mix(
                    [18. + n * 3., 42. + 26. * (1. - n * 0.5), 86. + n * 7.],
                    [167., 225., 253.],
                    glow,
                );
                let a = ((d + 0.004) * 130.).clamp(0., 1.) * (0.47 + 0.22 * n) + glow * 0.28;
                buf.extend([rgb[0] as u8, rgb[1] as u8, rgb[2] as u8, (255. * a) as u8]);
            }
        }
    }
    Pixels::from_rgba(w as u32, h as u32, buf)
}
type Rgb = [f32; 3];
fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    let t = k.clamp(0., 1.);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
fn glow(d: f32) -> f32 {
    (-d * d).exp()
}
fn ridge(x: f32, k: f32) -> f32 {
    0.43 + 0.091 * k
        + 0.067 * (8. * x + 2.4 * k).sin()
        + 0.039 * (19. * x - k).cos()
        + 0.014 * (58. * x + k).sin()
        + 0.006 * (121. * x - k).sin()
        + 0.003 * (290. * x + 4. * k).cos()
}
fn summit(x: f32) -> f32 {
    0.28 + 1.04 * (x - 0.60).abs()
        + 0.02 * (45. * x).sin()
        + 0.014 * (93. * x).cos()
        + 0.003 * (220. * x).cos()
}
fn paint(sky: bool, aspect: f32) -> Pixels {
    let (w, h) = (568usize, 292usize);
    let mut raw = Vec::with_capacity(w * h * 4);
    let mut seed = 7901u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    for j in 0..h {
        let y = j as f32 / h as f32;
        for i in 0..w {
            let x = i as f32 / w as f32;
            let grit = random() - 0.5;
            let mut col = if sky {
                let dx = (x - 0.70) * aspect;
                #[allow(clippy::approx_constant)] // a height in the picture, not one over pi
                let dy = y - 0.318;
                let r = dx.hypot(dy);
                let mut c = mix([14., 16., 52.], [84., 68., 135.], y);
                let band = y - 0.28 - 0.22 * (3.55 * x - 0.30).cos() - 0.20 * x;
                c = mix(c, [85., 121., 207.], glow(band / 0.26) * 0.76);
                c = mix(c, [122., 214., 211.], glow((band - 0.11) / 0.066) * 0.44);
                c = mix(c, [217., 204., 251.], glow(r / 0.29) * 0.53);
                if random() > 0.996 && y < 0.71 {
                    c = mix(c, [249., 246., 255.], random());
                }
                if r < 0.15 {
                    c = mix([194., 197., 240.], [255., 240., 209.], (r / 0.15).powi(4));
                    let shade = (dx - 0.059).hypot(dy + 0.041);
                    c = mix(
                        c,
                        [85., 89., 154.],
                        ((0.163 - shade) * 180.).clamp(0., 0.93),
                    );
                }
                for (xx, yy) in [(0.19, 0.23), (0.81, 0.54), (0.49, 0.14)] {
                    let a = (x - xx) * aspect;
                    let b = y - yy;
                    c = mix(
                        c,
                        [226., 249., 255.],
                        glow(a / 0.003) * glow(b / 0.032) + glow(b / 0.003) * glow(a / 0.025),
                    );
                }
                for k in 0..4 {
                    let f = k as f32;
                    let wave = 0.67
                        + f * 0.088
                        + 0.09 * (5.6 * x + 0.71 * f).sin()
                        + 0.025 * (11. * x - f).cos();
                    let d = y - wave;
                    if d > 0. {
                        c = mix(
                            [21., 31., 75.],
                            [76., 124., 175.],
                            (1. - d * 5.) * (1. - f * 0.2),
                        );
                        c = mix(c, [156., 222., 231.], glow(d / 0.005) * 0.75);
                    }
                }
                c
            } else {
                let r = ((x - 0.39) * aspect).hypot(y - 0.394);
                let mut c = mix([180., 85., 67.], [255., 199., 113.], y * 1.8);
                c = mix(c, [255., 221., 146.], glow(r / 0.40));
                c = mix(c, [255., 245., 204.], (0.237 - r) * 190.);
                for k in 0..3 {
                    if y > ridge(x, k as f32) {
                        c = [[220., 131., 90.], [179., 97., 75.], [119., 72., 76.]][k as usize];
                    }
                }
                let d = y - summit(x);
                if d >= 0. {
                    let side = x - 0.60 + 0.095 * d + 0.016 * (y * 26.).cos();
                    c = if side < 0. {
                        mix([226., 147., 85.], [124., 65., 67.], d * 2.)
                    } else {
                        mix([57., 56., 78.], [112., 75., 81.], d)
                    };
                    let cuts =
                        0.5 + 0.5 * (97. * x + 38. * y + 2. * (32. * x + 11. * y).sin()).cos();
                    if d < 0.055 + cuts * 0.071 && y < 0.53 {
                        c = mix(c, [255., 232., 175.], if side < 0. { 0.93 } else { 0.5 });
                    } else {
                        c = mix(c, [57., 46., 67.], cuts * 0.30);
                    }
                }
                for k in 0..3 {
                    let d = y - ridge(x, 3. + k as f32);
                    if d > 0. {
                        c = [[99., 63., 72.], [56., 50., 71.], [28., 35., 54.]][k];
                    }
                }
                if (x - 0.60).abs() < 0.0023 && (0.15..0.32).contains(&y) {
                    c = [32., 33., 43.];
                }
                if (0.60..0.667).contains(&x)
                    && y > 0.15 + (x - 0.60) * 0.43
                    && y < 0.228 - (x - 0.60) * 0.66
                {
                    c = [161., 44., 29.];
                }
                c
            };
            for v in &mut col {
                *v += grit * 14.;
            }
            raw.extend_from_slice(&[col[0] as u8, col[1] as u8, col[2] as u8, 255]);
        }
    }
    Pixels::from_rgba(w as u32, h as u32, raw)
}

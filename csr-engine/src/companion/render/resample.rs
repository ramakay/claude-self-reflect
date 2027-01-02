//! The pane's Lanczos3 resize, following `image::imageops::resize` a row at a time.
//!
//! `image` samples the columns of the whole picture into an `f32` image first (16 bytes a pixel:
//! about 31 MB for a 35-column pane), then the rows of that. Each output row needs only its own
//! row of the first pass, so here the first pass is one row long and is used again for every row.
//! The weights and accumulation order follow image 0.25 (`imageops/sample.rs`), with `libm` sine
//! for identical rounding across system math libraries.
use image::RgbaImage;

/// The Lanczos window of 3, as `image` computes it.
fn lanczos3(x: f32) -> f32 {
    fn sinc(t: f32) -> f32 {
        let a = t * std::f32::consts::PI;
        if t == 0.0 {
            1.0
        } else {
            libm::sinf(a) / a
        }
    }
    if x.abs() < 3.0 {
        sinc(x) * sinc(x / 3.0)
    } else {
        0.0
    }
}

/// For each output place along one axis of `from` source places: the first source place it reads
/// and the normalised weights of those it reads, as `image`'s `vertical_sample` and
/// `horizontal_sample` find them.
fn weights(from: u32, to: u32) -> Vec<(u32, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let sratio = if ratio < 1.0 { 1.0 } else { ratio };
    let support = 3.0 * sratio;
    (0..to)
        .map(|out| {
            let input = (out as f32 + 0.5) * ratio;
            let left = ((input - support).floor() as i64).clamp(0, i64::from(from) - 1) as u32;
            let right = ((input + support).ceil() as i64)
                .clamp(i64::from(left) + 1, i64::from(from)) as u32;
            let input = input - 0.5;
            let mut ws = Vec::with_capacity((right - left) as usize);
            let mut sum = 0.0;
            for i in left..right {
                let w = lanczos3((i as f32 - input) / sratio);
                ws.push(w);
                sum += w;
            }
            for w in ws.iter_mut() {
                *w /= sum;
            }
            (left, ws)
        })
        .collect()
}

/// `image`'s clamp, which lets a NaN through as the crate's does.
fn clamp(a: f32, min: f32, max: f32) -> f32 {
    if a < min {
        min
    } else if a > max {
        max
    } else {
        a
    }
}

thread_local! {
    static UNSEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub(crate) fn page_unseen() -> bool {
    UNSEEN.with(std::cell::Cell::get)
}
/// Draw a page nobody sees: another view shows its facts and takes its click rows, so its
/// picture comes out empty instead of being fitted to the pane.
#[cfg(feature = "rune-native")]
pub fn unseen_page<T>(unseen: bool, draw: impl FnOnce() -> T) -> T {
    let before = UNSEEN.with(|u| u.replace(unseen));
    let out = draw();
    UNSEEN.with(|u| u.set(before));
    out
}
/// The pixels of a page nobody sees, `None` for one that is seen. The same ones for every draw of
/// a size: they are megabytes, and a holder that compares them sees that nothing changed.
#[cfg(feature = "rune-native")]
pub(crate) fn unseen_pixels(width: u32, height: u32) -> Option<std::sync::Arc<[u8]>> {
    use std::{cell::RefCell, sync::Arc};
    thread_local! {
        static EMPTY: RefCell<Arc<[u8]>> = RefCell::new(Arc::from([]));
    }
    if !page_unseen() {
        return None;
    }
    let bytes = width as usize * height as usize * 4;
    Some(EMPTY.with_borrow_mut(|empty| {
        if empty.len() != bytes {
            *empty = vec![0; bytes].into();
        }
        empty.clone()
    }))
}
/// The page's canvas fitted to the pane.
pub fn fit_page(src: &[u8], from: (u32, u32), to: (u32, u32)) -> Option<RgbaImage> {
    if page_unseen() {
        // Laid over the backdrop next, where a clear page of the full size takes milliseconds.
        return Some(RgbaImage::new(0, 0));
    }
    lanczos3_resize(src, from, to)
}

/// Resize RGBA with Lanczos3, using one row of `f32` scratch space.
pub fn lanczos3_resize(
    src: &[u8],
    (width, height): (u32, u32),
    (to_width, to_height): (u32, u32),
) -> Option<RgbaImage> {
    if src.len() != width as usize * height as usize * 4 {
        return None;
    }
    if width == 0 || height == 0 {
        return Some(RgbaImage::new(to_width, to_height));
    }
    if (to_width, to_height) == (width, height) {
        return RgbaImage::from_raw(width, height, src.to_vec());
    }
    let columns = weights(width, to_width);
    let stride = to_width as usize * 4;
    // Every byte of it is written below, so a buffer kept from the last frame needs no clearing.
    let mut out = super::bufpool::take(stride * to_height as usize);
    let mut row = vec![[0f32; 4]; width as usize];
    let pixel = |x: u32, y: u32| {
        let at = (y as usize * width as usize + x as usize) * 4;
        &src[at..at + 4]
    };
    for (outy, (top, ws)) in weights(height, to_height).into_iter().enumerate() {
        for (x, sum) in row.iter_mut().enumerate() {
            let mut t = (0.0, 0.0, 0.0, 0.0);
            for (i, w) in ws.iter().enumerate() {
                let p = pixel(x as u32, top + i as u32);
                t.0 += f32::from(p[0]) * w;
                t.1 += f32::from(p[1]) * w;
                t.2 += f32::from(p[2]) * w;
                t.3 += f32::from(p[3]) * w;
            }
            *sum = [t.0, t.1, t.2, t.3];
        }
        let line = &mut out[outy * stride..][..stride];
        for ((left, ws), dst) in columns.iter().zip(line.as_chunks_mut::<4>().0) {
            let mut t = (0.0, 0.0, 0.0, 0.0);
            for (i, w) in ws.iter().enumerate() {
                let p = row[*left as usize + i];
                t.0 += p[0] * w;
                t.1 += p[1] * w;
                t.2 += p[2] * w;
                t.3 += p[3] * w;
            }
            for (d, v) in dst.iter_mut().zip([t.0, t.1, t.2, t.3]) {
                // `FloatNearest`: round, then the cast `NumCast` makes of a value in range.
                *d = clamp(v, 0.0, 255.0).round() as u8;
            }
        }
    }
    RgbaImage::from_raw(to_width, to_height, out)
}

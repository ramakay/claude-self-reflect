//! The panel's type. This file is the one place that names a face, makes a text style, or says how
//! wide words are. To change the face, change `FILES` and `FAMILIES`.
//!
//! Two rules keep text as macOS draws it:
//! - A style carries the size it has on the screen, not only its size in the view. The pane's view
//!   is about 1.5 times larger on the screen than its points say. Inter spaces and shapes its
//!   letters by that size (its `opsz` axis): set for 13 points and shown at 20, a line is 2 to 4
//!   percent too wide.
//! - Widths come from the face (`width`, `lines`), in the very style the words are drawn in.
use rune::TextStyle;
use std::cell::Cell;

type File = &'static [u8];
/// Inter, and JetBrains Mono for the old page's grid. Both are under the Open Font License.
pub(super) const FILES: &[File] = &[
    include_bytes!("../../../assets/fonts/InterVariable-subset.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-subset.ttf"),
];
pub(super) const FAMILIES: (&str, &str) = ("Inter Variable", "JetBrains Mono");
/// JetBrains Mono's one advance, in ems.
const MONO: f32 = 0.6;

/// The files and the names to start Rune with. For a comparison of faces only, `CSR_RUNE_FACE`
/// names others: `Family=file,file`.
pub(super) fn faces() -> (&'static [File], (&'static str, &'static str)) {
    type Other = Option<(Vec<File>, &'static str)>;
    static OTHER: std::sync::OnceLock<Other> = std::sync::OnceLock::new();
    let other = OTHER.get_or_init(|| {
        let set = std::env::var("CSR_RUNE_FACE").ok()?;
        let (family, files) = set.split_once('=')?;
        let mut read: Vec<File> = Vec::new();
        for file in files.split(',') {
            read.push(std::fs::read(file).ok()?.leak());
        }
        read.extend(FILES);
        Some((read, family.to_owned().leak() as &'static str))
    });
    match other {
        Some((files, family)) => (files, (*family, FAMILIES.1)),
        None => (FILES, FAMILIES),
    }
}

thread_local! {
    static ON_SCREEN: Cell<f32> = const { Cell::new(1.) };
}
/// How many points of the screen one point of the view takes. 1 in a window. Say it before the
/// view is built: it is part of every style.
pub(super) fn set_on_screen(points: f32) {
    if points.is_finite() && points > 0. {
        ON_SCREEN.set(points);
    }
}

/// Words `size` points of the view tall.
pub(super) fn style(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).optical_size(size * ON_SCREEN.get())
}
/// One row of the old page's grid: letters at most `tall` points high, each `pitch` points wide.
pub(super) fn grid_style(pitch: f32, tall: f32, weight: f32) -> TextStyle {
    let size = (pitch / MONO).min(tall);
    TextStyle::new(size, weight)
        .mono()
        .tracking(pitch - size * MONO)
}

/// How wide `text` is on one line, in points of the view.
pub(super) fn width(text: &str, style: TextStyle) -> f32 {
    rune::text::measure(text, &[], style, None).0
}
/// How many lines `text` takes in a box `room` points wide, broken as Rune breaks it.
pub(super) fn lines(text: &str, style: TextStyle, room: f32) -> usize {
    rune::text::measure_lines(text, style, Some(room.max(1.)))
        .len()
        .max(1)
}
/// `style`, made smaller when `text` would not fit in `room` on one line. At most a fifth.
pub(super) fn fitted(text: &str, style: TextStyle, room: f32) -> TextStyle {
    const LEAST: f32 = 0.8;
    let (mut set, mut share) = (style, 1_f32);
    // The letters open up a little as they shrink, so once is not always enough.
    for _ in 0..4 {
        let wide = width(text, set);
        if wide <= room || share <= LEAST {
            break;
        }
        share = (share * room / wide * 0.998).max(LEAST);
        set = self::style(style.size * share, style.weight).lh(style.line_height);
    }
    set
}

/// Run `f` as a part of the view does: `width` and `lines` read the panel's own faces.
#[cfg(test)]
pub(super) fn in_panel_type<R>(f: impl FnOnce() -> R) -> R {
    let mut rt = rune::App::new(rune::AppSpec {
        fonts: FILES,
        families: FAMILIES,
        ..rune::AppSpec::new("Letters", (100., 100.), || (), |_, _| rune::el())
    })
    .headless_runtime((100., 100.), rune::Env::new(false, 2.));
    rt.frame(0.);
    rune::text::lend(&mut rt.core_mut().text, f)
}
#[cfg(test)]
#[path = "letters_tests.rs"]
mod tests;

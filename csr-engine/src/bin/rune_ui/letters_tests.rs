//! What the panel says words are wide, against what macOS itself says.
use super::*;

/// The panel on the owner's laptop: 1234 pixels for 402 points, two pixels to a point.
#[cfg(target_os = "macos")]
const LAPTOP: f32 = 1234. / 402. / 2.;
/// Words the panel shows, with their size and weight.
#[cfg(target_os = "macos")]
const WORDS: [(&str, f32, f32); 9] = [
    ("What Self-Reflect told Claude", 12., 600.),
    ("Weekly quota", 20., 600.),
    ("Resets in 3d 22h", 12., 600.),
    ("What if one of the three prototypes", 16., 620.),
    ("No measurement available", 13., 400.),
    ("2 participants", 11., 500.),
    ("Fixture: the pane stays still while", 18., 650.),
    ("48%", 20., 600.),
    ("Type. AVATAR, To, We, y.", 14., 520.),
];

/// CoreText's width of a line, in points.
#[cfg(target_os = "macos")]
#[allow(non_upper_case_globals)]
mod coretext {
    use std::ffi::c_void;
    type Ref = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFDataCreate(a: Ref, bytes: *const u8, len: isize) -> Ref;
        fn CFNumberCreate(a: Ref, kind: isize, value: *const c_void) -> Ref;
        fn CFStringCreateWithBytes(a: Ref, b: *const u8, n: isize, enc: u32, ext: u8) -> Ref;
        fn CFDictionaryCreate(
            a: Ref,
            keys: *const Ref,
            values: *const Ref,
            count: isize,
            on_key: *const c_void,
            on_value: *const c_void,
        ) -> Ref;
        fn CFAttributedStringCreate(a: Ref, text: Ref, attributes: Ref) -> Ref;
        fn CFRelease(what: Ref);
    }
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        static kCTFontVariationAttribute: Ref;
        static kCTFontAttributeName: Ref;
        fn CTFontManagerCreateFontDescriptorFromData(data: Ref) -> Ref;
        fn CTFontDescriptorCreateCopyWithAttributes(from: Ref, attributes: Ref) -> Ref;
        fn CTFontCreateWithFontDescriptor(from: Ref, size: f64, matrix: Ref) -> Ref;
        fn CTLineCreateWithAttributedString(text: Ref) -> Ref;
        fn CTLineGetTypographicBounds(line: Ref, a: Ref, d: Ref, l: Ref) -> f64;
    }
    /// The face at `size` points and `weight`; CoreText picks the optical size.
    pub fn width(file: &[u8], text: &str, size: f64, weight: f64) -> f64 {
        // SAFETY: every object is made here by a Create call, checked, used while it lives and
        // released once; the keys are constants of the frameworks.
        unsafe {
            let none = std::ptr::null();
            let mut made: Vec<Ref> = Vec::new();
            let mut keep = |what: Ref| {
                assert!(!what.is_null(), "CoreText refused");
                made.push(what);
                what
            };
            let pair = |key: Ref, value: Ref| {
                CFDictionaryCreate(
                    none,
                    &key,
                    &value,
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )
            };
            let data = keep(CFDataCreate(none, file.as_ptr(), file.len() as isize));
            let face = keep(CTFontManagerCreateFontDescriptorFromData(data));
            let tag = i64::from(u32::from_be_bytes(*b"wght"));
            let axis = keep(CFNumberCreate(none, 4, (&raw const tag).cast()));
            let at = keep(CFNumberCreate(none, 6, (&raw const weight).cast()));
            let axes = keep(pair(axis, at));
            let set = keep(pair(kCTFontVariationAttribute, axes));
            let face = keep(CTFontDescriptorCreateCopyWithAttributes(face, set));
            let font = keep(CTFontCreateWithFontDescriptor(face, size, none));
            const UTF8: u32 = 0x0800_0100;
            let len = text.len() as isize;
            let words = keep(CFStringCreateWithBytes(none, text.as_ptr(), len, UTF8, 0));
            let look = keep(pair(kCTFontAttributeName, font));
            let words = keep(CFAttributedStringCreate(none, words, look));
            let line = keep(CTLineCreateWithAttributedString(words));
            let width = CTLineGetTypographicBounds(line, none, none, none);
            for what in made {
                CFRelease(what);
            }
            width
        }
    }
}

/// How far off CoreText each line is, in percent, when the view is `on_screen` times as large on
/// the screen and styles are made for `told`.
#[cfg(target_os = "macos")]
fn errors(on_screen: f32, told: f32) -> Vec<f64> {
    in_panel_type(|| {
        set_on_screen(told);
        let off = WORDS.map(|(text, size, weight)| {
            let ours = f64::from(width(text, style(size, weight)) * on_screen);
            let points = f64::from(size * on_screen);
            let theirs = coretext::width(FILES[0], text, points, f64::from(weight));
            (ours / theirs - 1.) * 100.
        });
        set_on_screen(1.);
        off.to_vec()
    })
}

#[test]
#[cfg(target_os = "macos")]
fn words_are_as_wide_as_macos_sets_them() {
    for on_screen in [LAPTOP, 1., 540. / 402.] {
        for (off, (text, ..)) in errors(on_screen, on_screen).iter().zip(WORDS) {
            assert!(off.abs() < 0.3, "{text} at {on_screen}: {off:+.2}%");
        }
    }
}

#[test]
#[cfg(target_os = "macos")]
fn type_set_for_another_size_is_caught() {
    // What the panel did: styles for the view's points, shown half as large again.
    let off = errors(LAPTOP, 1.);
    let (least, most) = off.iter().fold((f64::MAX, 0_f64), |(a, b), v| {
        (a.min(v.abs()), b.max(v.abs()))
    });
    assert!(most > 3., "{off:?}");
    assert!(
        off.iter().filter(|v| **v > 1.).count() >= 7,
        "{least} {off:?}"
    );
}

#[test]
fn lines_break_where_the_words_end() {
    in_panel_type(|| {
        let set = style(16., 620.);
        let line = "What if one of the three prototypes";
        let wide = width(line, set);
        // A wrong face would be far off this: Inter, 16 points, on the screen as in the view.
        assert!((262. ..272.).contains(&wide), "{wide}");
        assert_eq!(lines(line, set, wide + 0.1), 1);
        assert_eq!(lines(line, set, wide - 1.), 2);
        assert_eq!(lines("", set, 100.), 1);
    });
}

#[test]
fn a_line_that_does_not_fit_is_set_smaller_and_then_does() {
    in_panel_type(|| {
        let set = style(16., 600.).lh(20.);
        let line = "Where the work stands";
        let wide = width(line, set);
        assert_eq!(fitted(line, set, wide + 1.), set);
        let small = fitted(line, set, wide * 0.9);
        assert!(small.size < 16. && small.line_height == 20.);
        assert!(width(line, small) <= wide * 0.9);
        // Not without end: it is cut at last.
        assert!((fitted(line, set, 10.).size - 16. * 0.8).abs() < 0.01);
    });
}

#[test]
fn a_row_of_the_old_grid_takes_its_cells() {
    in_panel_type(|| {
        for (pitch, tall) in [(10.8, 17.), (10.8, 12.), (7., 17.)] {
            let set = grid_style(pitch, tall, 490.);
            let row = "render/instrument.rs  +12 -3 0123456789";
            let cells = row.chars().count() as f32 * pitch;
            assert!((width(row, set) - cells).abs() < 0.2, "{pitch} {tall}");
            assert!(set.size <= tall);
        }
    });
}

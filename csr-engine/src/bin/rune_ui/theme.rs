//! Materials for the isolated Rune pane. The pane remains the layout and input authority.
use super::*;
pub(super) use csr_engine::companion::render::instrument::tide_type as typeface;
use rune::LoopSpec;
/// Use the same optical scale for overlays and text measured inside a fitted card.
pub(super) fn styled_label(value: impl Into<String>, role: typeface::Style, ink: u32) -> El {
    text(value.into()).font(set_in(role)).color(c(ink, 1.))
}
fn set_in(role: typeface::Style) -> rune::TextStyle {
    letters::style(role.size, role.weight).lh(role.line)
}
/// A line that ends at `right`, `y` from the top. Its box is as wide as its words are, at most
/// `room`.
fn ends_at(
    value: impl Into<String>,
    role: typeface::Style,
    ink: u32,
    right: f32,
    y: f32,
    room: f32,
) -> El {
    let value = value.into();
    let wide = letters::width(&value, set_in(role));
    let line = styled_label(value, role, ink);
    if wide <= room {
        line.absolute(right - wide, y)
    } else {
        line.absolute(right - room, y)
            .size(room, role.line)
            .truncate()
    }
}
use super::glass::{pigment, Pigment};
use csr_engine::companion::render::instrument::{Metrics, LAYOUT_WIDTH};
#[path = "bento.rs"]
pub(super) mod bento;
#[cfg(test)]
#[path = "theme_cases.rs"]
mod cases;
#[path = "chat.rs"]
pub(super) mod chat;
#[cfg(test)]
#[path = "pages_tests.rs"]
pub(crate) mod pages_tests;
#[path = "pulse.rs"]
mod pulse;
#[cfg(test)]
#[path = "bridge_room_export.rs"]
pub(super) mod room_export;
#[path = "soft.rs"]
pub(super) mod soft;

/// Home studies on dark Night, chosen once by CSR_RUNE_STUDY=tide|ember.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Study {
    Tide,
    Ember,
}
impl Study {
    pub(super) fn get() -> Option<Self> {
        static S: std::sync::OnceLock<Option<Study>> = std::sync::OnceLock::new();
        *S.get_or_init(|| {
            match env::var("CSR_RUNE_STUDY")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "tide" => Some(Study::Tide),
                "ember" => Some(Study::Ember),
                _ => None,
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Look {
    Classic,
    Tide,
    Folio,
    Orbit,
    Neon,
    Pulse,
    Night,
    Foam,
    Ink,
    Dawn,
    Clay,
    /// The default: soft UI on sage with one tangerine accent.
    Sage,
    /// Sage after dark.
    Moss,
}

impl Look {
    /// One ground colour, depth from light and shade, liquid arrivals.
    pub(super) fn soft(self) -> bool {
        matches!(self, Self::Sage | Self::Moss)
    }
    /// Looks that carry the journal layout and the bento Home.
    pub(super) fn journal(self) -> bool {
        matches!(self, Self::Pulse | Self::Night) || self.soft()
    }
    pub(super) fn from_env() -> Self {
        let look = Self::parse(&env::var("CSR_RUNE_THEME").unwrap_or_default());
        if pigment() == Some(Pigment::Silk) {
            Self::Pulse
        } else if look == Self::Pulse && Study::get().is_some() {
            Self::Night
        } else {
            look
        }
    }
    pub(super) fn study(self) -> Option<Study> {
        if self == Self::Night || (self == Self::Pulse && pigment() == Some(Pigment::Silk)) {
            Study::get()
        } else {
            None
        }
    }
    fn parse(v: &str) -> Self {
        match v.trim().to_ascii_lowercase().as_str() {
            "night" | "pulse-dark" => Self::Night,
            "tide-light" => Self::Foam,
            "folio-dark" => Self::Ink,
            "orbit-light" => Self::Dawn,
            "kiln-light" => Self::Clay,
            "pulse" => Self::Pulse,
            "tide" => Self::Tide,
            "folio" => Self::Folio,
            "orbit" => Self::Orbit,
            "kiln" | "neon" => Self::Neon,
            "" | "sage" => Self::Sage,
            "moss" | "sage-dark" => Self::Moss,
            "classic" => Self::Classic,
            _ => Self::Classic,
        }
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Tide => "Tide",
            Self::Folio => "Folio",
            Self::Pulse => "Pulse",
            Self::Orbit => "Orbit",
            Self::Neon => "Kiln",
            Self::Night => "Night",
            Self::Foam => "Foam",
            Self::Ink => "Ink",
            Self::Dawn => "Dawn",
            Self::Clay => "Clay",
            Self::Sage => "Sage",
            Self::Moss => "Moss",
        }
    }
    pub(super) fn next(self) -> Self {
        match self {
            Self::Classic => Self::Tide,
            Self::Tide => Self::Folio,
            Self::Folio => Self::Orbit,
            Self::Orbit => Self::Neon,
            Self::Neon => Self::Pulse,
            Self::Pulse => Self::Sage,
            Self::Sage => Self::Classic,
            Self::Night => Self::Classic,
            Self::Foam => Self::Ink,
            Self::Ink => Self::Dawn,
            Self::Dawn => Self::Clay,
            Self::Clay => Self::Moss,
            Self::Moss => Self::Night,
        }
    }
    pub(super) fn flip(self) -> Self {
        match self {
            Self::Classic => Self::Classic,
            Self::Pulse => Self::Night,
            Self::Night => Self::Pulse,
            Self::Tide => Self::Foam,
            Self::Foam => Self::Tide,
            Self::Folio => Self::Ink,
            Self::Ink => Self::Folio,
            Self::Orbit => Self::Dawn,
            Self::Dawn => Self::Orbit,
            Self::Neon => Self::Clay,
            Self::Clay => Self::Neon,
            Self::Sage => Self::Moss,
            Self::Moss => Self::Sage,
        }
    }
    pub(super) fn light(self) -> bool {
        matches!(
            self,
            Self::Folio | Self::Pulse | Self::Dawn | Self::Clay | Self::Foam | Self::Sage
        )
    }
    pub(super) fn palette(self) -> Palette {
        let (bg, fg, dim, accent, other, chip, radius) = match self {
            // `accent` is read as text, so it is a deep rust. The bright
            // tangerine (`soft::TANGERINE`) only fills.
            Self::Sage => (
                0xdee5e0, 0x1b231f, 0x444f49, 0x8c2f0b, 0x2c5344, 0xd0d8d4, 22.,
            ),
            Self::Moss => (
                0x252d2a, 0xeef4f1, 0xbac7c1, 0xffa27a, 0x9fceb9, 0x1d2421, 22.,
            ),
            Self::Pulse if typeface::journal() => (
                0xdde6ed, 0x17212a, 0x465462, 0x085f63, 0x798b99, 0xc3d1da, 17.,
            ),
            Self::Night if typeface::journal() => (
                0x0b1922, 0xf2f6fa, 0xc2ccd5, 0x87dbce, 0x8d9ca9, 0x34404b, 17.,
            ),
            Self::Pulse if pigment() == Some(Pigment::Silk) => (
                0xfff9f7, 0x201529, 0x534156, 0xa00845, 0x6310ba, 0xffe4e9, 24.,
            ),
            Self::Night if pigment() == Some(Pigment::Aura) => (
                0x080b27, 0xffffff, 0xe0e5ff, 0x88f8ff, 0xffa8d9, 0x272b64, 24.,
            ),
            Self::Night => match Study::get() {
                Some(Study::Tide) => (
                    0x041a30, 0xf2ffff, 0xb4d8e6, 0x4de8ff, 0x7fb2ff, 0x0f3a55, 20.,
                ),
                Some(Study::Ember) => (
                    0x0b0705, 0xfff4e2, 0xd2b898, 0xffb03a, 0xff7a2a, 0x3a2410, 14.,
                ),
                None => (
                    0x0c101d, 0xf8f9ff, 0xc4cbe2, 0x85c5ff, 0xff8ea7, 0x243450, 23.,
                ),
            },
            Self::Foam => (
                0xd4f3fb, 0x0c2534, 0x365568, 0x005f76, 0x145494, 0xc0e4ef, 18.,
            ),
            Self::Ink => (
                0x182122, 0xfff6e2, 0xd0c8b8, 0xffb996, 0x78ebbf, 0x36403d, 10.,
            ),
            Self::Dawn => (
                0xeee8ff, 0x251739, 0x55456e, 0x562da2, 0x91245b, 0xe3d8fa, 16.,
            ),
            Self::Clay => (
                0xffefde, 0x301b19, 0x61473a, 0x97341c, 0x884205, 0xf5ddc8, 12.,
            ),
            Self::Pulse => (
                0xf1f2f7, 0x101117, 0x595d69, 0x0067d9, 0xf32660, 0xe6effd, 23.,
            ),
            Self::Tide => (
                0x062541, 0xf6ffff, 0xd0efef, 0x78ffe9, 0x95cbff, 0x174f67, 18.,
            ),
            Self::Folio => (
                0xf2eee5, 0x202522, 0x48554e, 0xa22e14, 0x005941, 0xe7ded0, 3.,
            ),
            Self::Neon => (
                0x161517, 0xfff3df, 0xe0c6ac, 0xffce86, 0xee9769, 0x583628, 10.,
            ),
            _ => (
                0x090917, 0xfcfaff, 0xd2cbe9, 0xceb1ff, 0xfa92ce, 0x39285a, 12.,
            ),
        };
        Palette {
            look: self,
            opaque: false,
            bg,
            fg,
            dim,
            accent,
            other,
            chip,
            radius,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) look: Look,
    opaque: bool,
    bg: u32,
    pub(super) fg: u32,
    pub(super) dim: u32,
    pub(super) accent: u32,
    pub(super) other: u32,
    pub(super) chip: u32,
    radius: f32,
}
fn c(code: u32, a: f32) -> Color {
    Color::srgb(code).alpha(a)
}
fn area(x: f32, y: f32, w: f32, h: f32) -> El {
    el().absolute(x, y).size(w.max(0.), h.max(0.))
}
fn stroke(x: f32, y: f32, d: f32, k: u32, opacity: f32) -> El {
    area(x - d / 2., y - d / 2., d, d)
        .radius(d / 2.)
        .border(1., c(k, opacity))
}
fn badge(p: Palette, size: f32, x: f32, y: f32, moving: bool) -> El {
    let d = size;
    let r = d / 2.;
    let mut b = area(x - r, y - r, d, d);
    match p.look {
        Look::Folio => {
            for i in 0..3 {
                b = b.child(rect(
                    i as f32 * d * 0.31,
                    d * (0.55 - i as f32 * 0.2),
                    d * 0.22,
                    d * (0.4 + i as f32 * 0.2),
                    0.,
                    if i == 2 { p.accent } else { p.fg },
                ));
            }
        }
        Look::Neon => {
            b = b.radius(4.).border(1., c(p.other, 0.85)).child(
                rect(r - d * 0.23, r - d * 0.23, d * 0.46, d * 0.46, 2., p.other)
                    .rotate(0.785)
                    .gradient(c(p.accent, 1.), c(p.other, 1.))
                    .shadow(0., 9., c(p.other, 0.7)),
            );
        }
        _ => {
            for i in 0..3 {
                let a = i as f32 * 2.094;
                b = b.child(stroke(
                    r + r * 0.24 * a.cos(),
                    r + r * 0.24 * a.sin(),
                    d * 0.74,
                    if i == 1 { p.other } else { p.accent },
                    0.95,
                ));
            }
            b = b.child(rect(r - 1.8, r - 1.8, 3.6, 3.6, 1.8, p.fg));
            if moving {
                b = b.looping(LoopSpec::rotation(22.).fps(20.));
            }
        }
    }
    b
}

// A single moving point follows its parent ring on Rune's presentation clock. No pane
// refresh, polling thread, synthetic session activity or moving target is involved.
fn orbit(x: f32, y: f32, d: f32, k: u32, period: f64, moving: bool, alpha: f32) -> El {
    let node = rect(d / 2. - 2.5, 0., 5., 5., 2.5, k).shadow(0., 8., c(k, 0.9));
    let ring = stroke(x, y, d, k, alpha).child(node);
    if moving {
        ring.looping(LoopSpec::rotation(period).fps(24.))
    } else {
        ring
    }
}
// Each window thread retains one small immutable texture. It changes only with the look.
// The decoration is silent and never encodes state. Foreground text is composed separately.
fn material_field(look: Look, study: Option<Study>) -> Pixels {
    let (base, first, second, third): (u32, u32, u32, u32) = match (look, study) {
        (Look::Night, Some(Study::Tide)) => (0x031526, 0x0a6c88, 0x16409a, 0x0a8c94),
        (Look::Night, Some(Study::Ember)) => (0x0b0705, 0x7a3408, 0x42200a, 0x9a6414),
        _ => match look {
            Look::Pulse => (0xf1f4fd, 0xffc8d9, 0xc7dcff, 0xd5c4fb),
            Look::Night => (0x101524, 0x69264d, 0x164e78, 0x362e79),
            Look::Tide => (0x04243c, 0x007884, 0x174f8f, 0x0b7884),
            Look::Foam => (0xe1f6ff, 0x80dcd8, 0x91cbf3, 0xbff0dc),
            Look::Folio => (0xf4f0e6, 0xe4d6c2, 0xdedace, 0xe9e4d3),
            Look::Ink => (0x162125, 0x3c3931, 0x203b38, 0x393731),
            Look::Dawn => (0xf5f1ff, 0xe1c6ff, 0xb5cdfa, 0xffc6df),
            Look::Clay => (0xfff4e5, 0xf6c5aa, 0xffdbab, 0xeac5b7),
            Look::Neon => (0x160f16, 0x703129, 0x54271c, 0x46302a),
            _ => (0x090b21, 0x402264, 0x122759, 0x5d235a),
        },
    };
    let mut buf = Vec::with_capacity(192 * 384 * 4);
    let mut noise = 23491258u32;
    for j in 0..384 {
        let y = j as f32 / 384.;
        for i in 0..192 {
            let x = i as f32 / 192.;
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            let grain = (noise >> 24) as f32 / 255. - 0.5;
            let field = |a: f32, b: f32| (-((x - a).powi(2) * 2.7 + (y - b).powi(2) * 13.)).exp();
            let (a, b, d) = (field(0.03, 0.3), field(0.79, 0.79), field(1.05, 0.27));
            let texture = match look {
                Look::Night if study == Some(Study::Tide) => {
                    let crest = (y * 38. + (x * 5. + y * 7.).sin() * 3. + x * 3.)
                        .sin()
                        .max(0.);
                    12. * crest.powi(10) + grain * 2.
                }
                Look::Night if study == Some(Study::Ember) => {
                    let beam = ((x * 9. - y * 3.).sin() * 0.5 + 0.5).powi(8);
                    10. * beam + grain * 2.
                }
                Look::Tide | Look::Foam => {
                    let crest = (y * 46. + (x * 4. + y * 6.).sin() * 2.6 + x * 2.)
                        .sin()
                        .max(0.);
                    15. * crest.powi(14) + grain * 2.
                }
                Look::Ink | Look::Folio => grain * 10. + if j % 4 == 0 { 1.8 } else { 0. },
                Look::Neon | Look::Clay => grain * 3. + (x * 68. + y * 4.).cos() * 2.5,
                Look::Orbit | Look::Dawn => {
                    if noise >> 24 == 255 {
                        32.
                    } else {
                        grain * 3.
                    }
                }
                _ => grain * 2.4,
            };
            for shift in [16u32, 8, 0] {
                let v = |rgb: u32| ((rgb >> shift) & 255) as f32;
                let mix = |u: f32, rgb: u32, k: f32| u + (v(rgb) - u) * k;
                buf.push(
                    (mix(mix(mix(v(base), first, a), second, b), third, d) + texture)
                        .clamp(0., 255.) as u8,
                );
            }
            buf.push(255);
        }
    }
    Pixels::from_rgba(192, 384, buf)
}

fn backdrop(root: El, w: f32, h: f32, p: Palette, _moving: bool) -> El {
    type Tile = Option<((Look, Option<Study>), Pixels)>;
    thread_local! {static TILE:std::cell::RefCell<Tile>=const {std::cell::RefCell::new(None)};}
    // Sage is one material: light and shade need an even ground.
    if p.look.soft() || (pigment().is_some() && p.look.study().is_some()) {
        return root.fill(c(p.bg, 1.)).clip_rounded(0.);
    }
    let key = (p.look, p.look.study());
    let art = TILE.with(|v| {
        let mut tile = v.borrow_mut();
        if tile.as_ref().map(|v| v.0) != Some(key) {
            *tile = Some((key, material_field(p.look, key.1)));
        }
        area(0., 0., w, h).pixels(&tile.as_ref().unwrap().1)
    });
    let mut root = root.fill(c(p.bg, 1.)).clip_rounded(0.).child(art);
    if matches!(p.look, Look::Orbit | Look::Dawn) {
        for (x, y, d, k) in [
            (0.92, 0.33, 1.12, p.other),
            (0.07, 0.61, 1.52, p.accent),
            (0.87, 0.74, 1.04, p.other),
        ] {
            root = root.child(orbit(w * x, h * y, w * d, k, 21., false, 0.28));
        }
    }
    root
}

pub(super) fn tile(
    p: Palette,
    w: f32,
    h: f32,
    hero: bool,
    goals: bool,
    slot: usize,
    moving: bool,
) -> El {
    let r = p.radius.min(h / 2.);
    let face = el().size(w, h).radius(r).continuous_corners();
    if p.look.soft() {
        return soft::raised(face, p, 1.);
    }
    if typeface::journal() {
        let light = p.look.light();
        if p.opaque {
            return face
                .fill(c(if light { 0xffffff } else { 0x27323c }, 1.))
                .border(1., c(p.dim, 0.35));
        }
        let a = if light {
            0.66
        } else if hero || goals {
            0.104
        } else {
            0.084
        };
        return face
            .gradient(c(0xffffff, a + 0.018), c(0xf0f7ff, a))
            .border_gradient(
                1.,
                c(0xffffff, if light { 0.71 } else { 0.085 }),
                c(0xffffff, if light { 0.28 } else { 0.018 }),
            )
            .shadow(2., 7., c(0x05121e, if light { 0.045 } else { 0.09 }));
    }
    if p.opaque {
        return face
            .fill(c(if p.look.light() { 0xffffff } else { 0x141823 }, 1.))
            .border(1., c(p.dim, 0.65));
    }
    if let (Some(_), Some(kind)) = (p.look.study(), pigment()) {
        let light = kind == Pigment::Silk;
        let a = if hero || goals { 0.56 } else { 0.72 };
        let (base, veil, ink) = if light {
            (0xffffff, 0xfff6fa, 0x55052c)
        } else {
            (0x080c32, 0x151338, 0x060423)
        };
        return face
            .linear_gradient(
                2.32,
                [
                    (0., c(veil, a + 0.09)),
                    (0.52, c(base, a)),
                    (1., c(base, a - 0.1)),
                ],
            )
            .border_linear_gradient(
                1.,
                2.6,
                [
                    (0., c(0xffffff, if light { 1. } else { 0.68 })),
                    (0.38, c(0xffffff, 0.14)),
                    (0.76, c(0xffffff, 0.15)),
                    (1., c(0xffffff, 0.64)),
                ],
            )
            .shadow(4., 15., c(ink, if light { 0.065 } else { 0.15 }));
    }
    if let Some(st) = p.look.study() {
        return study_tile(p, st, w, h, hero || goals, slot, face);
    }
    let k = if slot.is_multiple_of(2) {
        p.accent
    } else {
        p.other
    };
    match p.look {
        Look::Night | Look::Ink | Look::Foam | Look::Dawn | Look::Clay => {
            let body = if p.look.light() {
                0xffffff
            } else if p.look == Look::Ink {
                0x242c2b
            } else {
                0x151c30
            };
            let lip = if hero || goals { p.other } else { p.dim };
            face.gradient(c(body, 0.94), c(body, 0.82))
                .border_gradient(
                    1.,
                    c(0xffffff, if p.look.light() { 0.95 } else { 0.22 }),
                    c(lip, 0.14),
                )
                .shadow(
                    4.,
                    13.,
                    c(0x020716, if p.look.light() { 0.08 } else { 0.20 }),
                )
        }
        Look::Pulse => face
            .linear_gradient(
                2.35,
                [
                    (0., c(0xffffff, 0.95)),
                    (0.5, c(0xffffff, 0.74)),
                    (1., c(0xffffff, 0.66)),
                ],
            )
            .border_gradient(1., c(0xffffff, 1.), c(0xffffff, 0.46))
            .shadow(3., 12., c(0x56537b, 0.065)),
        Look::Tide => {
            let mut glass = face
                .fill(c(0x061e3b, 0.90))
                .linear_gradient(
                    2.15,
                    [
                        (0., c(0x229598, 0.46)),
                        (0.32, c(0x104860, 0.34)),
                        (0.69, c(0x092646, 0.46)),
                        (1., c(0x4076ab, 0.4)),
                    ],
                )
                .border_linear_gradient(
                    1.15,
                    2.4,
                    [
                        (0., c(0xe0ffff, 0.98)),
                        (0.28, c(p.accent, 0.38)),
                        (0.55, c(p.other, 0.22)),
                        (0.86, c(0xb9fbff, 0.81)),
                        (1., c(p.other, 0.3)),
                    ],
                )
                .shadow(4., 10., c(0x021531, 0.44))
                .child(
                    area(1.5, 1.5, w - 3., h - 3.)
                        .radius(r - 1.5)
                        .border_gradient(0.8, c(0xc5f8ff, 0.23), c(0x032b4f, 0.35)),
                );
            if hero || goals {
                let mut caustic = area(0., 0., w, h).clip_rounded(r);
                for j in 0..7 {
                    let t = j as f32;
                    caustic = caustic.child(stroke(
                        w * 1.1 + t * 6.,
                        h * 0.08 - t * 1.7,
                        h * 1.96 + t * 3.,
                        p.accent,
                        0.12 + t * 0.02,
                    ));
                }
                glass = glass.child(caustic).child(
                    area(12., 1.5, w - 24., 4.).radius(2.).linear_gradient(
                        1.57,
                        [
                            (0., c(p.fg, 0.)),
                            (0.16, c(p.fg, 0.29)),
                            (0.46, c(p.fg, 0.)),
                        ],
                    ),
                );
            }
            glass
        }
        Look::Folio => {
            let ink = if hero {
                0xa62f11
            } else if goals {
                0x005941
            } else {
                0x817769
            };
            let mut stock = face
                .fill(c(
                    if hero {
                        0xffe2b5
                    } else if goals {
                        0xe0ebe1
                    } else {
                        0xfffdf7
                    },
                    1.,
                ))
                .child(rect(
                    0.,
                    0.,
                    w,
                    if hero || goals { 2.5 } else { 1. },
                    0.,
                    ink,
                ));
            if hero || goals {
                for i in 0..6 {
                    stock = stock.child(rect(w - 8., h - 10. - i as f32 * 4., 5., 1.4, 0., ink));
                }
            }
            stock
        }
        Look::Neon => {
            let mut ceramic = face
                .linear_gradient(
                    2.4,
                    [
                        (0., c(0x393331, 1.)),
                        (0.53, c(0x262324, 1.)),
                        (1., c(0x1c1b1d, 1.)),
                    ],
                )
                .border_linear_gradient(
                    if hero { 1.8 } else { 1.1 },
                    1.89,
                    [
                        (0., c(0x896855, 0.91)),
                        (
                            0.32,
                            c(if hero || goals { p.accent } else { 0xa2896f }, 0.96),
                        ),
                        (0.72, c(0x724935, 0.88)),
                        (1., c(0xd69668, 0.77)),
                    ],
                )
                .shadow(4., 8., c(0x000000, 0.72));
            if hero || goals {
                ceramic =
                    ceramic.child(area(4., 4., w - 8., h - 8.).radius(r - 3.).border_gradient(
                        1.,
                        c(0xfdddac, 0.4),
                        c(0xe47244, 0.22),
                    ));
                for u in [0.13, 0.18, 0.82, 0.87] {
                    let strand = w * u;
                    let k = if u < 0.5 { p.other } else { p.accent };
                    ceramic = ceramic
                        .child(area(strand, h, 1., 8.).fill(c(k, 0.52)))
                        .child(rect(strand - 1., h + 3., 3., 3., 1.5, k).shadow(0., 6., c(k, 0.8)));
                }
            }
            ceramic
        }
        _ => {
            let mut card = face
                .linear_gradient(
                    2.42,
                    [
                        (0., c(if hero { 0x322151 } else { 0x211933 }, 0.99)),
                        (0.65, c(0x171427, 0.97)),
                        (1., c(0x111326, 0.97)),
                    ],
                )
                .border_gradient(1., c(k, if hero { 0.73 } else { 0.34 }), c(p.other, 0.15));
            if hero || goals {
                let mut space = area(0., 0., w, h).clip_rounded(r);
                for j in 0..3 {
                    let t = j as f32;
                    space = space.child(orbit(
                        w + 3.,
                        h * 0.51,
                        w * 0.25 + t * 25.,
                        if j == 1 { p.accent } else { p.other },
                        13. + j as f64 * 3.,
                        moving,
                        0.15,
                    ));
                }
                card = card.child(space);
            }
            card
        }
    }
}
fn goals(s: &State, w: f32, p: Palette, moving: bool) -> El {
    use csr_engine::companion::render::text::one_line;
    let (list, index, opened) = s.pane.native_goals();
    let room = s.pane.native_goal_room();
    let frame = s.stamp;
    let (fg, dim, wash, iris) = (p.fg, p.dim, p.chip, p.accent);
    let current = list.and_then(|l| l.get(index));
    let dense = w < 475.;
    let meta = match current {
        Some(g) => {
            let scope = g.scope.strip_prefix("release-").unwrap_or(&g.scope);
            let pos = format!("{} of {}", index + 1, list.unwrap_or_default().len());
            format!("{}  ·  {}", one_line(scope, 9), pos)
        }
        None if !room => "Bridge".into(),
        None if list.is_none() => "Unavailable".into(),
        None => "No goals yet".into(),
    };
    let title = match current {
        Some(g) => g.title.as_str(),
        None if !room => "Open Bridge to check your connection",
        None if list.is_none() => "Couldn’t read this room’s goals",
        None => "Open the sheet to declare a goal",
    };
    let busy = s.pane.editing_goal() || (!opened && s.pane.click_target(0, 0)["popup"] == true);
    let hint = if opened {
        "Esc"
    } else if !room {
        "g"
    } else {
        "⇧G"
    };
    let side = if dense { 40. } else { 55. };
    let mut card = tile(p, w - 24., 73., false, true, 0, moving)
        .absolute(12., GOAL_Y)
        .key("derived-goals")
        .role(if busy { "group" } else { "button" })
        .label(format!("Derived goals, {meta}, {}", one_line(title, 160)));
    if !busy {
        card = card
            .hover_border(Color::srgb(iris))
            .on_pressing_change(move |s: &mut State, down, _| {
                if down {
                    s.pressed = Some(frame)
                }
            })
            .on_press(move |s: &mut State| {
                if s.pressed.take().is_none() || s.pane.editing_goal() {
                    return;
                }
                if !s.pane.native_goal_context_current() {
                    s.draw("goal source changed");
                    return;
                }
                s.key(if opened {
                    "escape"
                } else if !room {
                    "g"
                } else {
                    "G"
                });
            })
            .child(
                rect(w - 66., 9., 30., 21., 6., wash)
                    .center()
                    .child(label(hint, 11., 650., iris)),
            );
    }
    card = card.child(badge(
        p,
        if dense { 22. } else { 29. },
        side / 2.,
        34.,
        moving,
    ));
    card = card
        .child(
            styled_label(
                "Derived goals",
                if dense {
                    typeface::VALUE
                } else {
                    typeface::HEADING
                },
                fg,
            )
            .absolute(side, if dense { 5. } else { 10. }),
        )
        .child(
            label(meta, if dense { 11. } else { 12. }, 590., iris)
                .absolute(
                    if dense { side } else { side + 114. },
                    if dense { 22. } else { 12. },
                )
                .size(
                    if dense {
                        w - 170. - side
                    } else {
                        w - 284. - side
                    },
                    18.,
                )
                .truncate(),
        );
    if let Some(g) = current {
        let status = match g.status.words() {
            "Unknown" => "Build not verified".to_owned(),
            v => format!("Build · {v}"),
        };
        let x = w - 168.;
        card = card.child(
            label(status, 11., 570., dim)
                .absolute(x, 12.)
                .size(100., 17.)
                .truncate(),
        );
    }
    // Let Rune shape and elide full graphemes to the visible width, including fallback fonts.
    card.child(
        label(
            one_line(title, 240),
            if dense { 12.5 } else { 13.5 },
            510.,
            fg,
        )
        .absolute(side, if dense { 41. } else { 36. })
        .size(w - 40. - side, 22.)
        .truncate(),
    )
}
// Use only the visible Monologue message runs (11.5 pt at IX + 88 or farther).
// The spine sits in the existing 16 pt icon gutter. All text and hit rows remain
// above the highlight, including cut handoff rows and the scroll footer.
#[allow(clippy::too_many_arguments)]
fn thread_path(
    mut page: El,
    m: &Metrics,
    p: Palette,
    left: f32,
    top: f32,
    height: f32,
    sx: f32,
    sy: f32,
    moving: bool,
) -> El {
    let x = left + 104. * sx;
    let mut nodes = Vec::new();
    for (a, b, _, d, _) in &m.text_runs {
        if *a < 119.5 || *b < top || *d > top + height || (*d - *b - 11.5 * 0.92).abs() > 0.1 {
            continue;
        }
        let mid = *d - 11.5 * 0.2 - 4.;
        let handoff = m
            .cuts
            .iter()
            .any(|cut| cut.lost.is_some() && (cut.y - mid).abs() < 0.1);
        nodes.push((mid * sy, handoff));
    }
    if nodes.is_empty() {
        return page;
    }
    let first = nodes[0].0;
    let last = nodes[nodes.len() - 1].0;
    let plain = if p.look.light() { p.other } else { p.accent };
    let hand = if p.look.light() { p.accent } else { p.other };
    // The compact strip mirrors the order of the visible timeline. Diamonds represent
    // openable handoffs, as determined by the pane's actual click targets.
    let map_x = left + 240. * sx;
    let map_w = (LAYOUT_WIDTH - 240. - 32.) * sx;
    let map_y = (top + 42.) * sy;
    let pitch = map_w / nodes.len() as f32;
    let n = nodes.iter().filter(|(_, handoff)| *handoff).count();
    let caption = format!(
        "On screen   {} {}    {} {}",
        nodes.len(),
        if nodes.len() == 1 { "event" } else { "events" },
        n,
        if n == 1 { "handoff" } else { "handoffs" }
    );
    page = page.child(
        label(caption, 13.5 * sx, 610., p.fg)
            .absolute(map_x, (top + 12.) * sy)
            .size(map_w, 20. * sy)
            .truncate(),
    );
    if !p.look.light() && nodes.len() > 1 {
        page = page
            .child(area(map_x + pitch / 2., map_y - 0.5, map_w - pitch, 1.).fill(c(plain, 0.52)));
    }
    for (i, &(mid, handoff)) in nodes.iter().enumerate() {
        let k = if handoff { hand } else { plain };
        let d = (pitch * 0.58).min(8. * sx);
        let mx = map_x + (i as f32 + 0.5) * pitch;
        let marker = if handoff {
            rect(mx - d / 2., map_y - d / 2., d, d, 0., k).rotate(std::f32::consts::FRAC_PI_4)
        } else {
            match p.look {
                Look::Folio => rect(mx - d / 2., map_y - 3. * sy, d, 6. * sy, 0., k),
                Look::Orbit => stroke(mx, map_y, d, k, 0.92).fill(c(p.bg, 1.)),
                Look::Neon => area(mx - d / 2., map_y - d / 2., d, d)
                    .radius(1.)
                    .gradient(c(p.accent, 1.), c(p.other, 1.)),
                _ => rect(mx - d / 2., map_y - d / 2., d, d, d / 2., k),
            }
        };
        page = page.child(marker);
        let halo = match p.look {
            Look::Folio => {
                area(x - 10. * sx, mid - 10. * sy, 20. * sx, 20. * sy).border(1., c(k, 0.54))
            }
            Look::Neon => area(x - 10. * sx, mid - 10. * sy, 20. * sx, 20. * sy)
                .radius(3. * sx)
                .border_gradient(1., c(k, 0.9), c(p.other, 0.45)),
            Look::Orbit => stroke(x, mid, 21. * sx, k, 0.6).child(rect(
                8.5 * sx,
                if i % 2 == 0 { 0. } else { 17. * sx },
                4. * sx,
                4. * sx,
                2. * sx,
                k,
            )),
            _ => stroke(x, mid, 21. * sx, k, 0.66).fill(c(k, 0.09)),
        };
        page = page.child(halo);
        if handoff {
            // Branch into the outside margin, clear of the time label and handoff title.
            let bx = left + 15. * sx;
            page = page
                .child(area(bx, mid - 0.5, 9. * sx, 1.).fill(c(k, 0.8)))
                .child(
                    rect(bx - 4. * sx, mid - 4. * sx, 8. * sx, 8. * sx, 0., k)
                        .rotate(std::f32::consts::FRAC_PI_4),
                );
        }
    }
    if last > first {
        let ht = last - first;
        let mut path = area(x - 5., first, 10., ht).clip_rounded(0.);
        // Leave the centers of icons empty. The travelling highlight is behind the icons.
        for pair in nodes.windows(2) {
            let (y0, from) = pair[0];
            let (y1, to) = pair[1];
            path = path.child(
                area(4.25, y0 - first + 10. * sy, 1.5, y1 - y0 - 20. * sy).gradient(
                    c(if from { hand } else { plain }, 0.7),
                    c(if to { hand } else { plain }, 0.54),
                ),
            );
        }
        if moving {
            let tail = ht.min(42.);
            let ember = area(3.5, 0., 3., tail)
                .radius(1.5)
                .gradient(c(p.other, 0.), c(p.accent, 0.7))
                .child(rect(-1., tail - 5., 5., 5., 2.5, p.accent).shadow(0., 6., c(p.other, 0.68)))
                .looping(
                    LoopSpec::slide(4.8, [0., -1.], [0., ht / tail + 0.2])
                        .easing(rune::Easing::LINEAR)
                        .fps(24.),
                );
            path = path.child(ember);
        }
        page = page.child(path);
    }
    page
}
fn panels(mut page: El, s: &State, m: &Metrics, w: f32, h: f32, p: Palette, moving: bool) -> El {
    let sx = m.content_width * w / LAYOUT_WIDTH;
    let left = m.content_left * w;
    let x = left + 16. * sx;
    let sw = (LAYOUT_WIDTH - 32.) * sx;
    let sy = s
        .layers
        .first()
        .map_or(sx, |l| l.rect[3] * h / m.height.max(1.));
    let popup = s.pane.click_target(0, 0)["popup"] == true;
    for (i, &(top, height)) in m.panels.iter().enumerate() {
        let hero = m
            .cards
            .iter()
            .any(|a| a.title == "hero" && (a.top - top).abs() < 0.1);
        let y = top * sy;
        let th = height * sy;
        page = page.child(tile(p, sw, th, hero, false, i, moving && !popup).absolute(x, y));
        if s.pane.instrument_open.threads
            && !popup
            && m.cards
                .iter()
                .any(|a| a.title == "Monologue" && (a.top - top).abs() < 0.1)
        {
            page = thread_path(page, m, p, left, top, height, sx, sy, moving);
        } else if p.look == Look::Orbit || p.look == Look::Neon {
            let tx = x * 0.5;
            if i > 0 {
                let dot = c(p.accent, 1.);
                let lead = (y - 12. * sy).max(0.);
                page = page.child(area(tx - 0.5, lead, 1., th + y - lead).fill(c(p.accent, 0.46)));
                page = page.child(
                    rect(tx - 2.5, y + th * 0.5 - 2.5, 5., 5., 2.5, p.accent).shadow(0., 6., dot),
                );
            }
        }
        if !hero || popup {
            continue;
        }
        if let Some(baseline) = m.answer_y {
            for (a, b, action) in &m.answer_spans {
                let hot = action == "ask_claude";
                if typeface::journal() {
                    let (width, tint) = if hot {
                        (*b - *a + 9., p.accent)
                    } else {
                        (16., p.fg)
                    };
                    page = page.child(
                        area(
                            left + (*a - 4.) * sx,
                            (baseline - 14.) * sy,
                            width * sx,
                            19. * sy,
                        )
                        .radius(4.)
                        .fill(c(tint, if hot { 0.125 } else { 0.075 })),
                    );
                    continue;
                }
                let col = if p.look == Look::Neon {
                    0x8c4026
                } else {
                    p.accent
                };
                page = page.child(
                    area(
                        left + (*a - 4.) * sx,
                        (baseline - 14.) * sy,
                        (*b - *a + 8.) * sx,
                        19. * sy,
                    )
                    .radius((5. * sx).min(p.radius))
                    .fill(c(col, if hot { 0.17 } else { 0.055 })),
                );
            }
        }
        // Reuse the exact lines and coordinates the pane composed for this frame.
        let mut lines = m.question_lines.iter().peekable();
        for (a, b, _, d, value) in &m.text_runs {
            if *b < top || *d > top + height || lines.peek().copied() != Some(value) {
                continue;
            }
            if ((*d - *b) - m.question_size * 0.92).abs() > 0.2 {
                continue;
            }
            lines.next();
            let fs = m.question_size * sx.min(sy);
            let line = m.question_line_height * sy;
            let font = if p.look.study() == Some(Study::Tide) {
                letters::style(fs, typeface::BODY.weight)
            } else {
                letters::style((fs * 0.97).min(22.), 600.)
            };
            // The old renderer broke the lines for its own type: keep each one whole.
            let room = (LAYOUT_WIDTH - 32. - *a) * sx;
            let font = letters::fitted(value, font.lh(line), room);
            page = page.child(
                text(value.clone())
                    .font(font)
                    .color(c(p.fg, 1.))
                    .absolute(left + *a * sx, *b * sy - line * 0.18)
                    .size(room, line)
                    .truncate(),
            );
        }
    }
    for &idx in &m.heading_runs {
        if let Some((x, y, right, _, words)) = m.text_runs.get(idx) {
            if words == "What CSR can do"
                && typeface::journal()
                && s.look.journal()
                && !s.help_open
                && s.active() == 0
                && s.pane.pixels
                && !popup
                && m.cards.iter().any(|a| a.title == "help" && *y >= a.top)
            {
                continue;
            }
            let lh = typeface::HEADING.line;
            // Up to what stands to the right of it, else the card's edge. The old type was
            // smaller: its own width cuts these words.
            let next = m
                .text_runs
                .iter()
                .filter(|r| r.0 >= *right && r.1 < y + lh / sy.max(0.1) && r.3 > *y);
            let end = next.map(|r| r.0 - 8.).fold(LAYOUT_WIDTH - 24., f32::min);
            let room = (end - *x) * sx;
            let font = letters::fitted(words, set_in(typeface::HEADING), room);
            page = page.child(
                text(words.clone())
                    .font(font)
                    .color(c(p.fg, 1.))
                    .absolute(left + x * sx, y * sy - lh * 0.18)
                    .size(room, lh)
                    .truncate(),
            );
        }
    }
    page
}
pub(super) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let (window_w, h) = cx.window_size();
    let journal = typeface::journal() && s.look.journal();
    let mosaic = journal && bento::enabled();
    let w = if mosaic {
        window_w.min(484.)
    } else if journal {
        window_w - 72.
    } else {
        window_w
    };
    let explanation = s.visual.as_ref().filter(|_| h >= 690. && w >= 320.);
    let pulse = journal || (matches!(s.look, Look::Pulse | Look::Night) && h >= 740.);
    let offset = if journal {
        -30.
    } else if pulse {
        25.
    } else {
        0.
    };
    let sheet = journal && s.pane.native_goals().2;
    let feature = pulse
        && explanation.is_some_and(|v| story::is_comparison(v) || (journal && s.active() == 0))
        && !s.pane.native_goals().2;
    // The Edition cover already owns the goals route. Keep answer and review
    // coordinates on the pane itself when opening an observation.
    let focus = mosaic && bento::edition_enabled() && s.active() == 0;
    let top = if sheet || focus {
        41.
    } else if feature && journal {
        248.
    } else if feature {
        364.
    } else if explanation.is_some() {
        243. + offset
    } else {
        TOP + offset
    };
    let bottom = if mosaic {
        82.
    } else if journal {
        0.
    } else if pulse {
        72.
    } else {
        0.
    };
    let feed =
        pulse && s.active() == 0 && s.pane.pixels && s.pane.click_target(0, 0)["popup"] != true;
    let height = (h - top - bottom).max(if feed {
        (w * 1.65).clamp(620., 1080.)
    } else {
        1.
    });
    let mut p = s.look.palette();
    let reduced = cx.is_reduced_motion();
    let opaque = cx.system_reduced_transparency() || cx.system_increased_contrast();
    p.opaque = opaque;
    if cx.system_increased_contrast() {
        p.dim = p.fg;
    }
    let moving = !cx.is_reduced_motion() && s.fixed.is_none() && !s.look.soft();
    let (fg, dim, chip, accent) = (p.fg, p.dim, p.chip, p.accent);
    let frame = s.stamp;
    // Sage only: the running arrival, if this page or look has just changed.
    let liquid = soft::progress(s, cx);
    // Whatever is open, the cards draw it: the old page is on no way through this panel.
    if mosaic && bento::edition_enabled() {
        return bento::home(s, window_w, h, p, reduced, liquid);
    }
    if mosaic && !bento::edition_enabled() && feed && !s.discovering {
        return bento::home(s, window_w, h, p, reduced, liquid);
    }
    let mut root = if journal {
        area(if mosaic { (window_w - w) * 0.5 } else { 72. }, 0., w, h).clip_rounded(0.)
    } else if opaque {
        el().w_full().h_full().fill(c(p.bg, 1.))
    } else {
        backdrop(el().w_full().h_full(), w, h, p, moving)
    };
    if let (Some(st), false) = (s.look.study(), opaque || journal) {
        root = root.child(glass::field(w, h, reduced, s.study_seconds));
        if pulse && pigment().is_none() {
            root = root.child(hero_art(w, p, st));
        }
    }
    let status = if let Some(msg) = s.notice {
        msg
    } else if s.copied {
        "Copied"
    } else if bento::in_pane() {
        ""
    } else if env::var_os("CSR_RUNE_SNAPSHOT").is_some() {
        "Snapshot"
    } else if s.fixed.is_some() {
        "Studio test"
    } else {
        "Studio"
    };
    let bar = if journal {
        area(0., 0., w, 41.)
            .window_drag()
            .child(
                styled_label(
                    if mosaic { "‹ Home" } else { "Self-Reflect" },
                    typeface::VALUE,
                    p.fg,
                )
                .absolute(
                    // A window keeps clear of its three buttons.
                    match (mosaic, bento::in_pane()) {
                        (true, true) => 16.,
                        (true, false) => 61.,
                        _ => 56.,
                    },
                    11.,
                ),
            )
            .children((!mosaic).then(|| soft::mark(28., p.look.light()).absolute(22., 6.)))
            .child(
                styled_label(status, typeface::CAPTION, p.dim)
                    .absolute(if mosaic { 132. } else { 147. }, 13.)
                    .size(w - if mosaic { 222. } else { 252. }, 16.)
                    .truncate(),
            )
            .child(
                area(w - 88., 5., 72., 30.)
                    .role("button")
                    .label("Switch appearance")
                    .radius(6.)
                    .hover_fill(c(p.chip, 1.))
                    .center()
                    .on_press(move |s: &mut State| {
                        if frame == s.stamp && !s.pane.editing_goal() {
                            s.key("b")
                        }
                    })
                    .child(styled_label(
                        if p.look.light() {
                            "Dark mode"
                        } else {
                            "Light mode"
                        },
                        typeface::CAPTION,
                        p.dim,
                    )),
            )
            .child(area(0., 40., w, 1.).fill(c(p.fg, 0.10)))
    } else {
        area(0., 0., w, 41.)
            .window_drag()
            .child(soft::mark(28., p.look.light()).absolute(75., 6.))
            .child(
                styled_label(
                    if w < 370. { "CSR" } else { "Self-Reflect" },
                    typeface::HEADING,
                    fg,
                )
                .absolute(108., 10.),
            )
            .child(
                styled_label(status, typeface::CAPTION, dim)
                    .absolute(w - 157., 13.)
                    .size(76., 17.)
                    .truncate(),
            )
            .child(
                rect(w - 82., 7., 70., 27., p.radius.min(12.), chip)
                    .role("button")
                    .focusable(true)
                    .focus_ring(2., 1., c(accent, 1.))
                    .label(format!(
                        "{} style. Switch to {} · Shift B",
                        p.look.name(),
                        p.look.next().name()
                    ))
                    .on_press(move |s: &mut State| {
                        if frame == s.stamp {
                            s.set_look(s.look.next())
                        }
                    })
                    .center()
                    .child(styled_label(
                        format!(
                            "{}  ↻",
                            match p.look.study() {
                                Some(Study::Tide) => match pigment() {
                                    Some(Pigment::Silk) => "Silk",
                                    Some(Pigment::Aura) => "Aura",
                                    None => "Tide",
                                },
                                Some(Study::Ember) => "Ember",
                                _ => p.look.name(),
                            }
                        ),
                        typeface::ACTION,
                        accent,
                    )),
            )
    };
    root = root.child(bar);
    if mosaic {
        root = root.child(
            area(57., 3., 67., 34.)
                .role("button")
                .label("Back to Home")
                .focusable(true)
                .on_press(move |s: &mut State| {
                    if frame == s.stamp {
                        s.navigate(0, "escape")
                    }
                }),
        );
    }
    if !pulse {
        root = root.child(if p.look.soft() {
            soft::sunk(area(7., 40., w - 14., 36.).radius(18.), p)
        } else {
            glass::lens(w - 14., 36., 18., !s.look.light(), opaque).absolute(7., 40.)
        });
        let width = (w - 16.) / NAV.len() as f32;
        for (i, (title, key)) in NAV.into_iter().enumerate() {
            let selected = s.active() == i;
            let x = 8. + width * i as f32;
            let mut tab = area(x, 43., width - 2., 30.)
                .radius(p.radius.min(13.))
                .key(title)
                .focusable(true)
                .focus_ring(2., 0., c(accent, 1.))
                .role("button")
                .label(if i == 5 { "Bridge · g" } else { title })
                .hover_fill(c(chip, 1.))
                .center()
                .on_press(move |s: &mut State| {
                    if s.stamp != frame || s.pane.editing_goal() {
                        return;
                    }
                    s.navigate(i, key)
                });
            // Sage pours tangerine into the chosen tab; the word sits on top.
            let filled = p.look.soft() && selected && liquid.is_none_or(|t| t > 0.66);
            if p.look.soft() && selected {
                tab = tab.child(soft::pour(width - 2., 30., liquid).radius(p.radius.min(13.)));
            }
            tab = tab.child(label(
                title,
                if w < 395. { 10. } else { 12. },
                630.,
                if filled {
                    soft::INK_ON_TANGERINE
                } else if p.look.soft() {
                    fg
                } else if selected {
                    accent
                } else {
                    dim
                },
            ));
            if selected && !p.look.soft() {
                tab = tab.fill(c(chip, 1.)).border(0.8, c(accent, 0.42));
                if matches!(p.look, Look::Folio | Look::Neon) {
                    root = root.child(rect(x + 4., 74., width - 10., 2.5, 0., accent));
                }
            }
            root = root.child(tab);
        }
    }
    let hero = if sheet || focus {
        el()
    } else if let Some(v) = explanation {
        story::view(s, v, w, p, moving, feature)
    } else {
        goals(s, w, p, moving)
    };
    let hero = if pulse {
        area(0., offset, w, top - offset).child(hero)
    } else {
        hero
    };
    // In a pane the old page takes the whole pixels its picture has, so that it is not stretched.
    let scale = cx.env().scale;
    let exact = (
        s.cols as f32 * s.page_cell.0 as f32 / scale,
        s.rows as f32 * s.page_cell.1 as f32 / scale,
    );
    let near = |a: f32, b: f32| a <= b + 0.01 && a > b * 0.95;
    let (page_w, page_h) = if bento::in_pane() && near(exact.0, w) && near(exact.1, height) {
        exact
    } else {
        (w, height)
    };
    let mut page_x = ((w - page_w) / 2. * scale).round() / scale;
    let mut page = el()
        .key("csr-page")
        .absolute(page_x, top)
        .size(page_w, page_h)
        .role("group")
        .label("Self-Reflect companion")
        // A tab, goal sheet or summary can change the available grid without a window resize.
        .on_layout(move |s: &mut State, _| {
            let size = grid(w, height + TOP);
            let cell = page_cell(size, w, height, scale);
            if size != (s.cols, s.rows) || (bento::in_pane() && cell != s.page_cell) {
                (s.cols, s.rows) = size;
                s.page_cell = cell;
                s.draw("resize")
            }
        })
        .on_pressing_change(move |s: &mut State, down, _| {
            if down {
                s.pressed = Some(frame)
            }
        })
        .on_press(move |s: &mut State, tx: &mut Tx| s.release_page(frame, tx))
        .on_wheel(move |s: &mut State, e: WheelEvent, _| {
            if feed || frame != s.stamp || e.cancelled {
                return false;
            }
            s.wheel -= e.dy / 20.;
            let by = s.wheel.trunc().clamp(-8., 8.) as isize;
            if by != 0 {
                s.wheel -= by as f32;
                s.pane.scroll(by);
                s.finish("scroll")
            }
            true
        });
    if let Some(m) = s
        .pane
        .instrument_metrics
        .as_ref()
        .filter(|_| s.pane.surface.is_some())
    {
        page = panels(page, s, m, page_w, page_h, p, moving);
    }
    for l in &s.layers {
        let [x, y, ww, hh] = l.rect;
        page = page.child(
            el().absolute(x * page_w, y * page_h)
                .size(ww * page_w, hh * page_h)
                .pixels(&l.pixels),
        );
    }
    let line_h = page_h / s.rows as f32;
    let pitch = page_w / s.cols as f32;
    for (i, t) in s.lines.iter().enumerate().take(s.rows) {
        if t.trim().is_empty() {
            continue;
        }
        let y = i as f32 * line_h;
        let legend = s.pane.acts.get(&i).filter(|a| a["key"] == "legend");
        // The cards' own bar is the one navigation: the old page's row of keys goes under it.
        if (sheet || mosaic) && legend.is_some() {
            continue;
        }
        if let Some(parts) = legend
            .and_then(|a| a["keys"].as_array())
            .filter(|parts| !parts.is_empty() && t.is_ascii())
        {
            page = page.child(
                area(5., y, page_w - 10., line_h)
                    .radius(line_h * 0.5)
                    .fill(c(chip, if opaque { 1. } else { 0.82 }))
                    .border(0.6, c(dim, 0.22)),
            );
            for span in parts {
                let (Some(lo), Some(hi)) = (span[0].as_u64(), span[1].as_u64()) else {
                    continue;
                };
                let (lo, hi) = (lo as usize, (hi as usize).min(t.len()));
                if lo >= hi {
                    continue;
                }
                let chunk = t[lo..hi].trim();
                page = page.child(
                    area(lo as f32 * pitch, y, (hi - lo) as f32 * pitch, line_h)
                        .center()
                        .child(label(chunk, 11.5, 550., fg).truncate()),
                );
            }
            continue;
        }
        for run in &s.runs[i] {
            let left = run.col as f32 * pitch;
            // The terminal's dark title bands are not Sage's: their words take the page's ink.
            let band = run.ink.bg.filter(|_| !p.look.soft());
            if let Some(back) = band {
                page = page.child(rect(left, y, pitch * run.cells as f32, line_h, 0., back));
            }
            if run.value.trim().is_empty() {
                continue;
            }
            let own = run
                .ink
                .fg
                .filter(|_| band.is_some() == run.ink.bg.is_some());
            let color = own.unwrap_or(if run.ink.dim || i + 1 == s.rows {
                dim
            } else {
                fg
            });
            let wt = if run.ink.bold { 600. } else { 460. };
            page = page.child(
                text(run.value.clone())
                    .absolute(left, y)
                    .font({
                        let grid = letters::grid_style(pitch, line_h * 0.85, wt);
                        if i + 1 == s.rows {
                            letters::style((grid.size * 0.83).min(13.), 500.)
                        } else {
                            grid
                        }
                    })
                    .color(Color::srgb(color)),
            );
        }
    }
    if feed {
        let viewport = if journal { 41. } else { 97. };
        let mut visible_height = height;
        if let Some(m) = s
            .pane
            .instrument_metrics
            .as_ref()
            .filter(|_| journal && s.pane.surface.is_some())
        {
            // Keep the full-size surface for coordinate mapping. Clip only the static help,
            // never the repository recap that can occupy this same region.
            if let Some(help) = m.cards.iter().find(|a| {
                a.title == "help"
                    && m.heading_runs.iter().any(|&i| {
                        m.text_runs
                            .get(i)
                            .is_some_and(|r| r.1 >= a.top && r.4 == "What CSR can do")
                    })
            }) {
                let sy = s
                    .layers
                    .first()
                    .map_or(w / LAYOUT_WIDTH, |l| l.rect[3] * page_h / m.height.max(1.));
                let y = help.top * sy;
                let opened = s.help_open;
                if !opened {
                    visible_height = y + 53.;
                    page = area(0., 0., w, visible_height)
                        .child(
                            area(0., 0., w, y)
                                .clip_rounded(0.)
                                .child(page.absolute(std::mem::take(&mut page_x), 0.)),
                        )
                        .child(tile(p, w - 26., 42., false, false, 0, false).absolute(13., y))
                        .child(
                            styled_label("What CSR can do", typeface::HEADING, p.fg)
                                .absolute(26., y + 10.),
                        );
                }
                page = page.child(
                    area(20., y, w - 40., 39.)
                        .key("journal-help")
                        .radius(6.)
                        .role("button")
                        .label(if opened {
                            "Hide examples"
                        } else {
                            "Show examples"
                        })
                        .focusable(true)
                        .hover_fill(c(p.accent, 0.045))
                        .on_press(move |s: &mut State| {
                            if s.stamp == frame {
                                s.help_open = !opened;
                                s.draw("help toggle")
                            }
                        })
                        .child(area(w - 138., 2., 98., 35.).center().child(styled_label(
                            if opened { "Hide  −" } else { "Examples  +" },
                            typeface::ACTION,
                            p.accent,
                        ))),
                );
            }
        }
        let rows = el()
            .size(w, top - viewport + visible_height + bottom + 8.)
            .min_h(top - viewport + visible_height + bottom + 8.)
            .child(hero.absolute(0., offset - viewport))
            .child(page.absolute(page_x, top - viewport));
        root = root.child(
            rune::col()
                .absolute(0., viewport)
                .size(w, h - viewport - 9.)
                .mask_fade_y(0., (bottom - 9.).max(0.) / (h - viewport - 9.))
                .key("pulse-home")
                .scroll(rune::ScrollSpec::default())
                .child(rows),
        );
    } else {
        root = root.child(hero).child(page);
    }
    if let (Some(t), false) = (liquid, journal) {
        let drops = soft::page_drops(s, w, height, top, h);
        root = root.child(soft::arrival(w, h - 41., p, t, &drops).absolute(0., 41.));
    }
    if journal {
        let base = el().w_full().h_full();
        let shell = if opaque || p.look.soft() {
            base.fill(c(p.bg, 1.))
        } else {
            // The native underlay follows macOS appearance independently from the preview.
            // Draw the selected appearance in a separate Rune layer above the material.
            base.system_material(rune::SystemMaterial::Glass).child(
                area(0., 0., window_w, h).fill(c(p.bg, if p.look.light() { 0.86 } else { 0.68 })),
            )
        };
        if mosaic {
            let detail = bento::spring(
                root.key(format!("detail-{}-{}", s.active(), sheet)),
                reduced || p.look.soft(),
            );
            let mut shell = shell.child(detail);
            if let Some(t) = liquid {
                // One surface for a page without known card places.
                let drops = [[16., 12., window_w - 32., h - 140.]];
                shell =
                    shell.child(soft::arrival(window_w, h - 41., p, t, &drops).absolute(0., 41.));
            }
            return shell.child(pulse::dock(s, window_w, h, p, reduced, opaque));
        }
        return shell.child(root).child(pulse::rail(s, h, p, reduced));
    }
    if pulse {
        root = root
            .child(pulse::summaries(s, w, p, reduced, opaque))
            .child(pulse::dock(s, w, h, p, reduced, opaque));
    }
    root
}

// ---- Home studies (Tide / Ember). Pure decoration plus marks drawn from the real replay counts. ----
fn study_tile(p: Palette, st: Study, w: f32, h: f32, live: bool, slot: usize, face: El) -> El {
    let r = p.radius.min(h / 2.);
    match st {
        Study::Tide => {
            let glass = face
                .fill(c(0x04203a, if live { 0.72 } else { 0.9 }))
                .linear_gradient(
                    2.2,
                    [
                        (0., c(0x1ab9d0, if live { 0.22 } else { 0.3 })),
                        (0.45, c(0x0a3a66, 0.22)),
                        (1., c(0x143c8a, if live { 0.24 } else { 0.36 })),
                    ],
                )
                .border_linear_gradient(
                    if live { 1.5 } else { 1.1 },
                    2.4,
                    [
                        (0., c(0xd8ffff, 0.9)),
                        (0.35, c(p.accent, 0.45)),
                        (0.7, c(p.other, 0.3)),
                        (1., c(0xaef6ff, 0.75)),
                    ],
                )
                .shadow(4., 12., c(0x010c1c, 0.5));
            // Layered swells: wide arcs that cross the card at different depths.
            let shift = (slot as f32 * 13.) % 40.;
            let mut waves = area(0., 0., w, h).clip_rounded(r);
            for j in 0..(if live { 6 } else { 3 }) {
                let t = j as f32;
                waves = waves.child(stroke(
                    w * (0.1 + 0.22 * t) - shift,
                    h * 1.05 + t * 3.,
                    w * 0.8 + t * 30.,
                    if j % 2 == 0 { p.accent } else { p.other },
                    (if live { 0.09 } else { 0.04 }) - t * 0.01,
                ));
            }
            glass.child(waves)
        }
        Study::Ember => {
            let a = if live { 0.55 } else { 0.92 };
            let mut brass = face
                .linear_gradient(
                    2.4,
                    [
                        (0., c(0x2b1b0e, a)),
                        (0.55, c(0x160e08, a)),
                        (1., c(0x0b0705, a)),
                    ],
                )
                .border_linear_gradient(
                    if live { 1.8 } else { 1.1 },
                    1.9,
                    [
                        (0., c(0xe7b25a, 0.92)),
                        (0.3, c(0x8a5a22, 0.7)),
                        (0.7, c(0xffc46a, 0.85)),
                        (1., c(0x6e421a, 0.7)),
                    ],
                )
                .shadow(4., 10., c(0x000000, 0.7))
                .child(
                    area(4., 4., w - 8., h - 8.)
                        .radius((r - 3.).max(0.))
                        .border(1., c(0xffd28a, if live { 0.2 } else { 0.1 })),
                );
            if h >= 40. {
                for (x, y) in [(8., 8.), (w - 11., 8.), (8., h - 11.), (w - 11., h - 11.)] {
                    brass = brass.child(rect(
                        x,
                        y,
                        3.,
                        3.,
                        1.5,
                        if live { 0xf0c070 } else { 0x8a5a22 },
                    ));
                }
            }
            if live {
                let mut light = area(0., 0., w, h).clip_rounded(r);
                for (u, wd, al) in [(0.62, 26., 0.10), (0.78, 54., 0.12)] {
                    light = light.child(
                        area(w * u - wd / 2., -h * 0.3, wd, h * 1.8)
                            .rotate(0.38)
                            .linear_gradient(
                                std::f32::consts::PI,
                                [(0., c(p.accent, al)), (1., c(p.accent, 0.))],
                            ),
                    );
                }
                brass = brass.child(light);
            }
            brass
        }
    }
}
/// Darken the text side while leaving the crest and the lit sun exposed.
fn hero_art(w: f32, _p: Palette, st: Study) -> El {
    let (bg, alpha) = match st {
        Study::Tide => (0x03132d, 0.88),
        Study::Ember => (0x0d0603, 0.72),
    };
    area(0., 0., w, 280.)
        .a11y_hidden()
        .linear_gradient(
            1.57,
            [
                (0., c(bg, alpha)),
                (0.46, c(bg, alpha * 0.79)),
                (0.82, c(bg, 0.)),
                (1., c(bg, 0.)),
            ],
        )
        .child(
            area(0., 0., w, 42.)
                .linear_gradient(std::f32::consts::PI, [(0., c(bg, 0.78)), (1., c(bg, 0.))]),
        )
}
/// Brass gauge for the real replay counts: lit ticks reach `now / total`, the orange mark is `base / total`.
pub(super) fn dial(p: Palette, cx: f32, cy: f32, r: f32, base: u32, now: u32, total: u32) -> El {
    let frac = |n: u32| (n as f32 / total.max(1) as f32).clamp(0., 1.);
    let at = |f: f32| 2.356_194 + 4.712_389 * f;
    let (fb, fnow) = (frac(base), frac(now));
    let mut d = area(cx - r, cy - r, r * 2., r * 2.)
        .a11y_hidden()
        .child(stroke(r, r, r * 2. - 2., 0xe0aa55, 0.55))
        .child(stroke(r, r, r * 2. - 16., 0xe0aa55, 0.18));
    for i in 0..=40 {
        let f = i as f32 / 40.;
        let ang = at(f);
        let major = i % 5 == 0;
        let len = if major { 9. } else { 5. };
        let rr = r - 4. - len / 2.;
        let (px, py) = (r + rr * ang.cos(), r + rr * ang.sin());
        let lit = f <= fnow + 1e-4;
        d = d.child(
            area(px - len / 2., py - 1., len, 2.)
                .radius(1.)
                .fill(c(
                    if lit { p.accent } else { p.dim },
                    if lit {
                        if major {
                            0.95
                        } else {
                            0.75
                        }
                    } else {
                        0.28
                    },
                ))
                .rotate(ang),
        );
    }
    let ang = at(fb);
    let rr = r - 11.;
    d = d.child(
        area(r + rr * ang.cos() - 8., r + rr * ang.sin() - 1.5, 16., 3.)
            .fill(c(p.other, 1.))
            .rotate(ang),
    );
    let ang = at(fnow);
    let len = r - 16.;
    d = d
        .child(
            area(
                r + len / 2. * ang.cos() - len / 2.,
                r + len / 2. * ang.sin() - 1.,
                len,
                2.,
            )
            .radius(1.)
            .fill(c(p.accent, 1.))
            .rotate(ang)
            .shadow(0., 8., c(p.accent, 0.75)),
        )
        .child(rect(r - 5., r - 5., 10., 10., 5., 0xe0aa55).shadow(0., 6., c(p.accent, 0.6)));
    d.child(
        el().absolute(r - 28., r + 7.)
            .size(56., 20.)
            .center()
            .child(label(
                format!("{:+}", i64::from(now) - i64::from(base)),
                r * 0.34,
                720.,
                p.fg,
            )),
    )
    .child(
        el().absolute(r - 28., r + 26.)
            .size(56., 14.)
            .center()
            .child(label("matches", 10., 550., p.dim)),
    )
}
/// Tide cadence: one tick per replay search. Top row lit up to the current count, lower row to the baseline.
pub(super) fn cadence(p: Palette, x: f32, w: f32, base: u32, now: u32, total: u32) -> El {
    let n = total.clamp(1, 60) as usize;
    let scale = |v: u32| ((v as f32 * n as f32 / total.max(1) as f32).round() as usize).min(n);
    let (a, b) = (scale(now), scale(base));
    let pitch = w / n as f32;
    let tw = (pitch * 0.46).max(1.);
    let mut row = area(x, 126., w, 18.).a11y_hidden();
    for i in 0..n {
        let tx = i as f32 * pitch + (pitch - tw) / 2.;
        row = row
            .child(area(tx, 0., tw, 10.).radius(tw / 2.).fill(if i < a {
                c(p.accent, 0.95)
            } else {
                c(p.dim, 0.2)
            }))
            .child(area(tx, 13., tw, 4.).radius(tw / 2.).fill(if i < b {
                c(p.other, 0.9)
            } else {
                c(p.dim, 0.1)
            }));
    }
    row
}

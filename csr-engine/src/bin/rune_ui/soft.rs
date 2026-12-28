//! Soft-UI material for the Sage and Moss looks. One ground colour, depth from
//! light and shade only, one tangerine accent. The liquid arrival and the liquid
//! pour run once when the page or the look changes and then stop, so a resting
//! pane draws nothing.
use super::*;
use rune::Shadow;
use std::cell::Cell;
use std::time::{Duration, Instant};

pub(crate) const TANGERINE: u32 = 0xfe6e3e;
pub(crate) const TANGERINE_LIGHT: u32 = 0xff9060;
/// Text and glyphs on tangerine. White would be 2.8:1; this ink is above 4.5:1.
pub(crate) const INK_ON_TANGERINE: u32 = 0x1b231f;

/// The arrival takes this long, then the overlay is gone. The page reads through
/// the cover well before the end: shorter than the reel on purpose.
pub(crate) const ARRIVE: Duration = Duration::from_millis(560);
/// The one settle after an arrival: goals into their wells, the drop parting.
pub(crate) const SETTLE: Duration = Duration::from_millis(1200);
const FRAME_MS: i64 = 16;
pub(super) const MAX_DROPS: usize = 12;

fn shades(p: Palette) -> (u32, f32, u32, f32) {
    if p.look.light() {
        (0xffffff, 0.92, 0x7d9086, 0.42)
    } else {
        (0x46544e, 0.55, 0x07090a, 0.62)
    }
}
/// A colour as the shaders read it: sRGB components, converted once by
/// `rune_from_srgb`. A `Color` uniform would arrive already linear and go dark.
fn srgb(v: u32) -> [f32; 4] {
    let part = |shift: u32| ((v >> shift) & 255) as f32 / 255.;
    [part(16), part(8), part(0), 1.]
}
fn shadow(x: f32, y: f32, blur: f32, color: Color, inset: bool) -> Shadow {
    Shadow {
        x,
        y,
        blur,
        spread: 0.,
        color,
        inset,
    }
}

/// A surface standing out of the ground. `depth` 1 is a card, 0.5 a small button.
pub(super) fn raised(el: El, p: Palette, depth: f32) -> El {
    let el = el.fill(c(p.bg, 1.));
    if p.opaque {
        return el.border(1., c(p.dim, 0.75));
    }
    let (light, la, dark, da) = shades(p);
    el.box_shadow(shadow(
        -4. * depth,
        -4. * depth,
        11. * depth,
        c(light, la),
        false,
    ))
    .box_shadow(shadow(
        5. * depth,
        6. * depth,
        14. * depth,
        c(dark, da),
        false,
    ))
}

/// A well pressed into the ground.
pub(super) fn sunk(el: El, p: Palette) -> El {
    let el = el.fill(c(p.chip, 1.));
    if p.opaque {
        return el.border(1., c(p.dim, 0.75));
    }
    let (light, la, dark, da) = shades(p);
    el.box_shadow(shadow(2.5, 3., 7., c(dark, da), true))
        .box_shadow(shadow(-2.5, -3., 6., c(light, la * 0.8), true))
}

/// Self-Reflect's mark: a ring, two profiles whose gap is an S, and an R. The paths are the
/// approved master's own (`brand/self-reflect-mark.svg`), in a frame that takes a colour.
static MARK: rune::Icon = rune::Icon::svg(
    "self-reflect-mark",
    include_str!("brand/self-reflect-mark.icon.svg"),
);
/// The mark standing out of the ground, `size` points wide, in the light the cards stand in: from
/// the top left. Its face is a tone of its own: the ground's, as the cards have, would leave only
/// thin edges, and at this size no faces.
pub(crate) fn mark(size: f32, light: bool) -> El {
    let (face, shine, shade) = if light {
        (0x43564c, 0xffffff, 0x7d9086)
    } else {
        (0xd0dbd5, 0x5b6c64, 0x050706)
    };
    let step = size / 40.;
    let mut stack = el().size(size, size).a11y_hidden();
    // Far to near: the shade below right, the shine above left, then the face. Close to the
    // face: farther out they fill the gap between the two profiles.
    for (away, ink, alpha) in [
        (1.3, shade, 0.30),
        (0.7, shade, 0.75),
        (-0.7, shine, 1.),
        (0., face, 1.),
    ] {
        let at = away * step;
        let layer = rune::icon(&MARK, size).color(c(ink, alpha));
        stack = stack.child(layer.absolute(at, at));
    }
    stack
}

/// A sunk track with a tangerine fill, the reel's slider laid flat.
pub(super) fn gauge(w: f32, h: f32, amount: Option<u8>, p: Palette) -> El {
    let mut bar = sunk(area(0., 0., w, h).radius(h / 2.), p).a11y_hidden();
    if let Some(n) = amount.filter(|n| *n > 0) {
        let full = w * (f32::from(n.min(100)) / 100.);
        bar = bar.child(
            area(0., 0., full, h)
                .radius((h * 0.5).min(full / 2.))
                .gradient(c(TANGERINE_LIGHT, 1.), c(TANGERINE, 1.)),
        );
    }
    bar
}

/// Which page is arriving, and since when. Lives in `State`; only `view` reads it.
#[derive(Default)]
pub(crate) struct Liquid {
    seen: Cell<Option<u64>>,
    since: Cell<Option<Instant>>,
}
impl Liquid {
    /// Progress of the running arrival in 0..1, or `None` when the pane is at rest.
    /// A new `page` starts one. `still` (reduced motion, a fixed test clock,
    /// CSR_RUNE_STILL) records the page and never starts.
    pub(crate) fn step(&self, page: u64, still: bool, now: Instant) -> Option<f32> {
        self.run(page, still, now, ARRIVE)
    }
    fn run(&self, page: u64, still: bool, now: Instant, span: Duration) -> Option<f32> {
        if self.seen.replace(Some(page)) != Some(page) {
            self.since.set((!still).then_some(now));
        }
        if still {
            self.since.set(None);
        }
        let since = self.since.get()?;
        let age = now.saturating_duration_since(since);
        if age >= span {
            self.since.set(None);
            return None;
        }
        Some(age.as_secs_f32() / span.as_secs_f32())
    }
    /// A running clock's progress without starting or ending it.
    pub(super) fn peek_for(&self, now: Instant, span: Duration) -> Option<f32> {
        let age = now.saturating_duration_since(self.since.get()?);
        (age < span).then_some(age.as_secs_f32() / span.as_secs_f32())
    }
    pub(super) fn peek(&self, now: Instant) -> Option<f32> {
        self.peek_for(now, ARRIVE)
    }
}

fn page_key(s: &State) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (
        s.look.name(),
        s.active(),
        s.full_page,
        s.discovering,
        s.expanded,
        (s.roster_open, s.menu_open, s.summary.is_some()),
        s.pane.edition.page.as_ref().map(|p| p.title.clone()),
        s.evidence.is_some(),
        s.pane.native_goals().2,
    )
        .hash(&mut h);
    h.finish()
}

/// Ask for the next frame while an arrival runs. At rest this asks for nothing.
pub(super) fn progress(s: &State, cx: &mut Cx<State>) -> Option<f32> {
    if !s.look.soft() {
        return None;
    }
    let still =
        cx.is_reduced_motion() || s.fixed.is_some() || env::var_os("CSR_RUNE_STILL").is_some();
    let (key, now) = (page_key(s), Instant::now());
    let cover = s.liquid.step(key, still, now);
    // The Home's goals and dreamer settle for a little longer than the cover.
    let settle = s.settle.run(key, still, now, SETTLE);
    if cover.is_some() || settle.is_some() {
        cx.wake_at_unix(cx.unix_ms() + FRAME_MS);
    }
    cover
}

/// The liquid cover: one drop that splits into `drops` and springs into place.
/// It is paint only: no handler, no label, and it is not in the tree at rest.
pub(super) fn arrival(w: f32, h: f32, p: Palette, t: f32, drops: &[[f32; 4]]) -> El {
    let (light, la, dark, da) = shades(p);
    let n = drops.len().min(MAX_DROPS);
    let mut shader = rune::ElementShader::new(include_str!("liquid.wgsl"))
        .uniform_vec4([t, n as f32, la, da])
        .uniform_vec4(srgb(p.bg))
        .uniform_vec4(srgb(light))
        .uniform_vec4(srgb(dark));
    for d in drops.iter().take(n) {
        shader = shader.uniform_vec4(*d);
    }
    area(0., 0., w, h)
        .key("liquid-arrival")
        // It must cover from its first frame, never fade in.
        .instant_changes()
        .shader(shader)
        .a11y_hidden()
}

/// A tangerine pill that fills from the left behind a wavy front, then rests full.
pub(super) fn pour(w: f32, h: f32, t: Option<f32>) -> El {
    let pill = area(0., 0., w, h).radius(h / 2.).a11y_hidden();
    match t {
        None => pill.gradient(c(TANGERINE_LIGHT, 1.), c(TANGERINE, 1.)),
        Some(t) => pill.shader(
            rune::ElementShader::new(include_str!("pour.wgsl"))
                // The pour starts once the drops have landed.
                .uniform_vec4([((t - 0.25) / 0.7).clamp(0., 1.), 0., 0., 0.])
                .uniform_vec4(srgb(TANGERINE_LIGHT))
                .uniform_vec4(srgb(TANGERINE)),
        ),
    }
}

/// Where the surfaces of an ordinary (tabbed) page stand, measured from the
/// bottom edge of the 41 pt title bar.
pub(super) fn page_drops(s: &State, w: f32, body: f32, top: f32, h: f32) -> Vec<[f32; 4]> {
    let mut drops = vec![
        [7., -1., w - 14., 36.],
        [12., GOAL_Y - 41., w - 24., (top - GOAL_Y - 8.).max(73.)],
    ];
    if let Some(m) = s
        .pane
        .instrument_metrics
        .as_ref()
        .filter(|_| s.pane.surface.is_some())
    {
        let sx = m.content_width * w / LAYOUT_WIDTH;
        let x = m.content_left * w + 16. * sx;
        let sw = (LAYOUT_WIDTH - 32.) * sx;
        let sy = s
            .layers
            .first()
            .map_or(sx, |l| l.rect[3] * body / m.height.max(1.));
        for &(y, th) in &m.panels {
            let y = top + y * sy;
            if y < h && drops.len() < MAX_DROPS {
                drops.push([x, y - 41., sw, (th * sy).min(h - y)]);
            }
        }
    }
    drops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arrival_runs_once_and_comes_to_rest() {
        let liquid = Liquid::default();
        let t0 = Instant::now();
        assert_eq!(liquid.step(1, false, t0), Some(0.));
        let mid = liquid.step(1, false, t0 + ARRIVE / 2).unwrap();
        assert!((mid - 0.5).abs() < 0.01);
        assert_eq!(liquid.step(1, false, t0 + ARRIVE), None);
        assert_eq!(liquid.step(1, false, t0 + ARRIVE * 9), None);
        // Another page arrives again.
        assert_eq!(liquid.step(2, false, t0 + ARRIVE * 10), Some(0.));
    }

    #[test]
    fn reduced_motion_never_starts_and_stops_a_running_arrival() {
        let liquid = Liquid::default();
        let t0 = Instant::now();
        assert_eq!(liquid.step(1, true, t0), None);
        // Turning motion back on does not replay a page that is already shown.
        assert_eq!(liquid.step(1, false, t0), None);
        assert_eq!(liquid.step(2, false, t0), Some(0.));
        assert_eq!(liquid.step(2, true, t0), None);
        assert_eq!(liquid.step(2, false, t0), None);
    }
}

//! The three bundled monochrome paths. Geometry is parsed once, in SVG viewBox units.
use super::{
    instrument_gfx::{Canvas, S},
    theme,
};
use crate::companion::bridge_view::BridgeLane;
use std::sync::LazyLock;
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, PixmapPaint,
    Point, SpreadMode, Transform,
};

#[derive(Clone, Copy)]
pub(super) enum Vendor {
    Claude,
    Codex,
    Antigravity,
    Pi,
}

impl From<BridgeLane> for Vendor {
    fn from(lane: BridgeLane) -> Self {
        match lane {
            BridgeLane::Pi => Self::Pi,
            BridgeLane::Claude => Self::Claude,
            BridgeLane::Codex => Self::Codex,
            BridgeLane::Neon | BridgeLane::Agy => Self::Antigravity,
        }
    }
}

struct Geometry {
    path: Path,
    side: f32,
    rule: FillRule,
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_once(&format!(" {name}=\""))?
        .1
        .split_once('"')
        .map(|(s, _)| s)
}

/// The assets use absolute commands, with space-separated coordinates and implicit repeats.
fn geometry(svg: &str) -> Option<Geometry> {
    let view = attr(svg, "viewBox")?.split_whitespace().collect::<Vec<_>>();
    let ["0", "0", width, height] = view.as_slice() else {
        return None;
    };
    let side: f32 = width.parse().ok()?;
    if width != height || side <= 0. {
        return None;
    }
    let tag = svg.split_once("<path")?.1.split_once('>')?.0;
    let data = attr(tag, "d")?;
    let mut spaced = String::with_capacity(data.len());
    for c in data.chars() {
        if c.is_ascii_alphabetic() {
            spaced.extend([' ', c, ' ']);
        } else {
            spaced.push(c);
        }
    }
    let mut tokens = spaced.split_whitespace().peekable();
    let mut path = PathBuilder::new();
    let (mut x, mut y) = (0., 0.);
    let mut cmd = "";
    while let Some(&token) = tokens.peek() {
        if token.starts_with(char::is_alphabetic) {
            cmd = tokens.next()?;
        }
        let mut number = || tokens.next()?.parse::<f32>().ok();
        match cmd {
            "M" => {
                x = number()?;
                y = number()?;
                path.move_to(x, y);
                cmd = "L";
            }
            "L" => {
                x = number()?;
                y = number()?;
                path.line_to(x, y);
            }
            "H" => {
                x = number()?;
                path.line_to(x, y);
            }
            "V" => {
                y = number()?;
                path.line_to(x, y);
            }
            "C" => {
                let controls = [number()?, number()?, number()?, number()?];
                x = number()?;
                y = number()?;
                path.cubic_to(controls[0], controls[1], controls[2], controls[3], x, y);
            }
            "Z" => {
                path.close();
                cmd = "";
            }
            _ => return None,
        }
    }
    Some(Geometry {
        path: path.finish()?,
        side,
        rule: if attr(tag, "fill-rule") == Some("evenodd") {
            FillRule::EvenOdd
        } else {
            FillRule::Winding
        },
    })
}

fn color([r, g, b, a]: [u8; 4]) -> Color {
    Color::from_rgba8(r, g, b, a)
}

pub(super) fn mark(vendor: Vendor, size_px: u32, dark: bool) -> Option<Pixmap> {
    static CLAUDE: LazyLock<Option<Geometry>> =
        LazyLock::new(|| geometry(include_str!("../../../assets/logos/claude-mono.svg")));
    static CODEX: LazyLock<Option<Geometry>> =
        LazyLock::new(|| geometry(include_str!("../../../assets/logos/codex-mono.svg")));
    static AGY: LazyLock<Option<Geometry>> =
        LazyLock::new(|| geometry(include_str!("../../../assets/logos/antigravity-mono.svg")));
    let g = match vendor {
        Vendor::Pi => return None,
        Vendor::Claude => &CLAUDE,
        Vendor::Codex => &CODEX,
        Vendor::Antigravity => &AGY,
    }
    .as_ref()?;
    let mut paint = Paint::default();
    match vendor {
        Vendor::Pi => return None,
        Vendor::Claude => paint.set_color(color(theme::SPRITE_CLAY)),
        Vendor::Codex => paint.set_color(color(if dark {
            theme::CODEX_WHITE
        } else {
            theme::CODEX_BLACK
        })),
        Vendor::Antigravity => {
            paint.shader = LinearGradient::new(
                Point::from_xy(g.side * 0.35, g.side * 0.67),
                Point::from_xy(g.side * 0.68, g.side * 0.26),
                vec![
                    GradientStop::new(0., color(theme::AGY_BLUE)),
                    GradientStop::new(0.52, color(theme::AGY_GREEN)),
                    GradientStop::new(0.77, color(theme::AGY_YELLOW)),
                    GradientStop::new(1., color(theme::AGY_RED)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )?;
        }
    }
    let mut pm = Pixmap::new(size_px, size_px)?;
    let scale = size_px as f32 / g.side;
    pm.fill_path(
        &g.path,
        &paint,
        g.rule,
        Transform::from_scale(scale, scale),
        None,
    );
    Some(pm)
}

/// Place the mark immediately before the label, centered on its cap height.
pub(super) fn before(
    c: &mut Canvas,
    vendor: Vendor,
    label_x: f32,
    middle: f32,
    size: f32,
    t: &theme::Tokens,
) {
    centered(c, vendor, label_x - 4. - size / 2., middle, size, t);
}

pub(super) fn centered(
    c: &mut Canvas,
    vendor: Vendor,
    x: f32,
    middle: f32,
    size: f32,
    t: &theme::Tokens,
) {
    if c.dry {
        return;
    }
    if let Some(pm) = mark(vendor, (size * S).round() as u32, t.ground[0] < 128) {
        c.pm.draw_pixmap(
            ((x - size / 2.) * S).round() as i32,
            ((middle - size / 2.) * S).round() as i32,
            pm.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{mark, Vendor};

    #[test]
    fn official_paths_keep_their_silhouettes_and_cutouts() {
        for dark in [false, true] {
            for (vendor, inside, outside) in [
                (Vendor::Claude, [(32, 32), (18, 3)], [(2, 2), (32, 17)]),
                (Vendor::Codex, [(32, 17), (32, 50)], [(22, 32), (40, 41)]),
                (
                    Vendor::Antigravity,
                    [(32, 17), (22, 32)],
                    [(10, 30), (32, 50)],
                ),
            ] {
                let pm = mark(vendor, 64, dark).unwrap();
                for (x, y) in inside {
                    assert!(pm.pixel(x, y).unwrap().alpha() > 240);
                }
                for (x, y) in outside {
                    assert!(pm.pixel(x, y).unwrap().alpha() < 10);
                }
                assert!(mark(vendor, 16, dark)
                    .unwrap()
                    .pixels()
                    .iter()
                    .any(|p| p.alpha() > 240));
            }
        }
    }
}

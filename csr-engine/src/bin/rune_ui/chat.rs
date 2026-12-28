//! The shared conversation treatment of the Bridge and Threads pages.
use super::*;
use csr_engine::companion::bridge_view::map::MapMessage;

const GUTTER: f32 = 29.;
const PAD: f32 = 11.;

fn neutral_surface(p: Palette) -> u32 {
    let lift = if p.look.light() { 0.45 } else { 0.12 };
    let channel = |shift| {
        let base = ((p.bg >> shift) & 0xffu32) as f32;
        (base + (255. - base) * lift).round() as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

pub(crate) fn label(message: &MapMessage, status: &str) -> String {
    let to = if message.to.is_empty() {
        "Room"
    } else {
        &message.to
    };
    format!(
        "{}, to {}, {}, {}, {}",
        message.who, to, message.clock, status, message.text
    )
}

/// The sender and clock stand once at the beginning, the mark beside the first bubble, and
/// the small tail at the end of a consecutive group. The whole message remains in the label.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bubble(
    message: &MapMessage,
    status: &str,
    first: bool,
    last: bool,
    index: usize,
    w: f32,
    p: Palette,
) -> El {
    let max = (w * 0.82).min(w - GUTTER - 9.);
    let to = if message.to.is_empty() || message.to == "You" {
        String::new()
    } else {
        format!("to {} · ", message.to)
    };
    let delivery = format!("{to}{status}");
    let body_style = set_in(typeface::BODY);
    let bw = (letters::width(&message.text, body_style) + 2. * PAD + 3.)
        .max(54.)
        .min(max);
    let inner = bw - 2. * PAD;
    let lines = letters::lines(&message.text, body_style, inner).clamp(1, 4);
    let bh = 2. * 8. + lines as f32 * typeface::BODY.line;
    let x = if message.you { w - bw - 7. } else { GUTTER };
    let y = if first { 20. } else { 0. };
    let status_room = w - GUTTER - 9.;
    let status_lines = if delivery.is_empty() {
        0
    } else {
        letters::lines(&delivery, set_in(typeface::CAPTION), status_room).clamp(1, 2)
    };
    let h = y + bh + status_lines as f32 * typeface::CAPTION.line + if last { 8. } else { 3. };
    let mut root = el().size(w, h);
    let (fill, ink) = if message.you {
        (soft::TANGERINE, soft::INK_ON_TANGERINE)
    } else {
        (neutral_surface(p), p.fg)
    };
    if first {
        let clock_width =
            (letters::width(&message.clock, set_in(typeface::CAPTION)) + 2.).min(status_room * 0.5);
        let name_width = (letters::width(&message.who, set_in(typeface::CAPTION)) + 2.)
            .min(status_room - clock_width - 8.);
        let heading_width = name_width + 8. + clock_width;
        let heading_x = if message.you {
            w - heading_width - 7.
        } else {
            GUTTER
        };
        root = root
            .child(
                styled_label(&message.who, typeface::CAPTION, p.dim)
                    .absolute(heading_x, 1.)
                    .size(name_width, 16.)
                    .truncate(),
            )
            .child(
                styled_label(&message.clock, typeface::CAPTION, p.dim)
                    .absolute(heading_x + name_width + 8., 1.)
                    .size(clock_width, 16.)
                    .truncate(),
            );
        if !message.you {
            root = root.child(
                super::bento::vendor(&message.provider, 20., p)
                    .key(format!("chat-icon-{index}"))
                    .absolute(1., y + 5.),
            );
        }
    }
    if last {
        // The rounded diamond overlaps the bottom of the bubble and extends into the gutter.
        let tx = if message.you { x + bw - 6. } else { x - 3. };
        root = root.child(
            area(tx, y + bh - 12., 10., 10.)
                .radius(2.)
                .rotate(std::f32::consts::FRAC_PI_4)
                .fill(c(fill, 1.))
                .key(format!("chat-tail-{index}"))
                .a11y_hidden(),
        );
    }
    let face = area(x, y, bw, bh).radius(13.).continuous_corners();
    let face = if message.you {
        face.fill(c(fill, 1.))
    } else {
        soft::raised(face, p, 0.28).fill(c(fill, 1.))
    };
    root = root.child(
        face.key(format!("chat-bubble-{index}")).child(
            styled_label(&message.text, typeface::BODY, ink)
                .absolute(PAD, 8.)
                .size(inner, lines as f32 * typeface::BODY.line)
                .wrap()
                .max_lines(4),
        ),
    );
    if status_lines > 0 {
        let sw = (letters::width(&delivery, set_in(typeface::CAPTION)) + 2.).min(status_room);
        let sx = if message.you { w - sw - 7. } else { GUTTER };
        root = root.child(
            styled_label(delivery, typeface::CAPTION, p.dim)
                .absolute(sx, y + bh + 2.)
                .size(sw, status_lines as f32 * typeface::CAPTION.line)
                .wrap()
                .max_lines(2),
        );
    }
    root
}

pub(crate) fn divider(text: &str, w: f32, p: Palette) -> El {
    let room = w - 76.;
    let tw = (letters::width(text, set_in(typeface::CAPTION)) + 2.).min(room);
    let lines = letters::lines(text, set_in(typeface::CAPTION), tw).clamp(1, 3);
    let h = lines as f32 * typeface::CAPTION.line + 14.;
    let side = (w - tw) / 2. - 10.;
    el().size(w, h)
        .child(
            area(0., h / 2., side, 1.)
                .fill(c(p.dim, 0.35))
                .a11y_hidden(),
        )
        .child(
            styled_label(text, typeface::CAPTION, p.dim)
                .absolute(side + 10., 7.)
                .size(tw, lines as f32 * typeface::CAPTION.line)
                .wrap()
                .max_lines(3),
        )
        .child(
            area(w - side, h / 2., side, 1.)
                .fill(c(p.dim, 0.35))
                .a11y_hidden(),
        )
}

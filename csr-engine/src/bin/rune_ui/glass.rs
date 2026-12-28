//! The glass surfaces of the panel's dock, controls and grounds. A terminal panel has no live
//! compositor: each surface is drawn as its plain fallback, a body and an edge.
use rune::{effect, el, Color, El};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pigment {
    Silk,
    Aura,
}
pub(super) fn pigment() -> Option<Pigment> {
    static P: std::sync::OnceLock<Option<Pigment>> = std::sync::OnceLock::new();
    *P.get_or_init(|| match std::env::var("CSR_RUNE_FLOW").as_deref() {
        Ok("silk") if study() == TIDE => Some(Pigment::Silk),
        Ok("aura") if study() == TIDE => Some(Pigment::Aura),
        _ => None,
    })
}
pub(super) fn duration() -> f32 {
    if pigment().is_some() {
        12.
    } else {
        6.
    }
}
const LENS: u32 = 0x4753;
/// Root background field (CSR_RUNE_STUDY=tide|ember): above the base background, behind cards.
const FIELD: u32 = 0x4746;
const TIDE: f32 = 1.0;
const EMBER: f32 = 2.0;

fn study() -> f32 {
    match std::env::var("CSR_RUNE_STUDY")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some("tide") => TIDE,
        Some("ember") => EMBER,
        _ => 0.0,
    }
}

/// Full-window study field. `seconds` is the bounded study clock.
pub(super) fn field(w: f32, h: f32, reduced: bool, seconds: f32) -> El {
    let kind = study();
    if kind == 0.0 {
        return el().size(w, h);
    }
    let t = if seconds.is_finite() {
        seconds.clamp(0.0, duration())
    } else {
        0.0
    };
    effect(FIELD)
        .absolute(0., 0.)
        .size(w, h)
        .effect_data([kind, t, if reduced { 1.0 } else { 0.0 }, 0.0])
        .effect_applies_opacity(true)
        .effect_fallback(Color::BLACK.alpha(0.0))
}

pub(super) fn wash(w: f32, h: f32, light: bool) -> El {
    effect(FIELD)
        .absolute(0., 0.)
        .size(w, h)
        .effect_data([EMBER, 3., 1., if light { 2. } else { 1. }])
        .effect_applies_opacity(true)
        .effect_fallback(Color::BLACK.alpha(0.))
        .a11y_hidden()
}
pub(super) fn lens(w: f32, h: f32, r: f32, dark: bool, reduced_transparency: bool) -> El {
    let body = Color::srgb(if dark { 0x25262b } else { 0xf8f9fc });
    let edge = if dark {
        Color::WHITE.alpha(0.24)
    } else {
        Color::BLACK.alpha(0.14)
    };
    if reduced_transparency {
        return el().size(w, h).radius(r).fill(body).border(1.0, edge);
    }
    effect(LENS)
        .size(w, h)
        .radius(r)
        .effect_data([if dark { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0])
        .effect_backdrop(true)
        .effect_applies_opacity(true)
        // Include the refracted shoulders and blur samples without copying the whole pane per control.
        .effect_bleed(64.0)
        .effect_backdrop_bounded(true)
        .effect_fallback(body)
        .effect_fallback_border(1.0, edge)
}

pub(super) fn dock_glass(w: f32, h: f32, dark: bool, opaque: bool, selection: bool) -> El {
    if opaque {
        return el().size(w, h).radius(h * 0.5).fill(Color::srgb(if dark {
            0x202e42
        } else {
            0xeaf4ff
        }));
    }
    let panel = lens(w, h, h * 0.5, dark, false).effect_fallback_border(0., Color::BLACK.alpha(0.));
    panel.effect_data([
        if dark { 1. } else { 0. },
        if selection { 2. } else { 1. },
        0.,
        0.,
    ])
}
/// What a control is for. The label and focus ring are separate from its surface.
#[derive(Copy, Clone)]
pub(crate) enum Control {
    Neutral,
    Primary,
}
pub(crate) fn control(w: f32, h: f32, r: f32, dark: bool, kind: Control, accent: u32) -> El {
    let mode = match kind {
        Control::Neutral => 3.,
        Control::Primary => 4.,
    };
    lens(w, h, r, dark, false)
        .effect_data([if dark { 1. } else { 0. }, mode, accent as f32, 0.])
        .a11y_hidden()
}

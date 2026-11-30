//! The thin header on every page (HEADER1, release bar T1.6). Positions are in the
//! instrument's layout points.
//!
//! Row 1, always: this pane's session (vendor mark, its name) and `ctx N%` at the right, plain
//! under `CC_CTX_AMBER_TOKENS`, amber from it, red from `CC_CTX_RED_TOKENS`; `ctx --` with no
//! reading. Row 2, only with the bridge on and another session in the room: the lead (or
//! "you lead"), the team's size, live runs when you lead, and asks waiting for you in the accent
//! colour. A tap on either row, or `T`, opens the Team sheet.
use super::{
    instrument::{CardRegion, CardSpec, Composition, IW, IX, M},
    instrument_gfx::*,
    theme::{self, Tokens, S1, S2},
    vendor_marks::{self, Vendor},
};
use crate::bridge::team::{self, TeamMember};

/// The header's card title (`CARD_REGISTRY`, `Metrics::cards`).
pub(super) const TITLE: &str = "header";
/// Tier 1: never folds, stays small.
pub(super) const SPEC: CardSpec = CardSpec {
    titles: &[TITLE],
    tier: 1,
    stack: None,
};
const ROW1: f32 = 30.;
const ROW2: f32 = 24.;
const MARK: f32 = 15.;
/// The full header starts here.
const TOP: f32 = S2;
/// A pane this tall in layout pt (35x30 at 26x58 px cells is about 1,120) draws the full header.
/// A shorter one has no room to spare (PANE_RULES #1, #2): its header is one caption line inside
/// the top margin the cards always had, so it costs no height.
const FULL_FROM: f32 = 1000.;
/// The compact header's band, inside the top margin `M`.
const SLIM_TOP: f32 = 2.;
const SLIM_H: f32 = 13.;

/// The header this pane draws.
#[derive(Clone, Copy)]
pub(super) struct Head {
    /// Two-row, full-size header; else the one-line header in the top margin.
    full: bool,
    /// Row 2 (the team) is drawn.
    team_row: bool,
}

impl Head {
    pub(super) fn for_pane(c: &Composition, raw_h: f32) -> Self {
        let full = raw_h >= FULL_FROM;
        Self {
            full,
            team_row: full && has_team_row(c),
        }
    }
    /// The band's top and height.
    fn band(self) -> (f32, f32) {
        if self.full {
            (TOP, ROW1 + if self.team_row { ROW2 } else { 0. })
        } else {
            (SLIM_TOP, SLIM_H)
        }
    }
    /// Where the first card starts: a card gap under the full header, else where it always was.
    pub(super) fn top_margin(self) -> f32 {
        let (top, h) = self.band();
        if self.full {
            top + h + theme::S3
        } else {
            M
        }
    }
    pub(super) fn draw(
        self,
        canvas: &mut Canvas,
        f: &Fonts,
        c: &Composition,
        t: &Tokens,
        cards: &mut Vec<CardRegion>,
    ) {
        if self.full {
            draw(canvas, f, c, t, cards, self.team_row);
        } else {
            draw_slim(canvas, f, c, t, cards);
        }
    }
}

/// This pane's own session in the team.
fn me(c: &Composition) -> Option<&TeamMember> {
    c.bridge.team.iter().find(|m| m.you)
}

/// Row 2 is drawn: the bridge is on and another session is live in the room.
fn has_team_row(c: &Composition) -> bool {
    c.bridge.enabled && c.bridge.team.iter().any(|m| !m.you && m.state != "ended")
}

fn vendor(provider: &str) -> Vendor {
    match provider {
        "codex" => Vendor::Codex,
        "agy" => Vendor::Antigravity,
        _ => Vendor::Claude,
    }
}

/// Shorten `s` in the middle ("anukriti-ca…gns-88") so its advance fits `maxw` pt.
fn fit_middle(f: &Fonts, s: &str, st: St, maxw: f32) -> String {
    if f.width(s, st) <= maxw {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    for keep in (2..chars.len()).rev() {
        let head = keep.div_ceil(2);
        let tail = keep - head;
        let t: String = chars[..head]
            .iter()
            .chain(std::iter::once(&'…'))
            .chain(chars[chars.len() - tail..].iter())
            .collect();
        if f.width(&t, st) <= maxw {
            return t;
        }
    }
    "…".into()
}

/// Row 1's context words and colour: by tokens against the Usage card's thresholds when this
/// pane measured them, else by percent of the window.
fn ctx_words(c: &Composition, me: Option<&TeamMember>, t: &Tokens) -> (String, Rgba) {
    let percent = me.and_then(|m| m.ctx_percent).or_else(|| {
        crate::companion::contract::context(c).and_then(|f| team::percent_of(f.used, f.max))
    });
    let tokens = c.figure["ctx"]["tokens"].as_f64().filter(|n| *n > 0.);
    let colour = match tokens {
        Some(n) if n >= crate::companion::masthead::ctx_red() => t.risk,
        Some(n) if n >= crate::companion::masthead::ctx_amber() => t.amber,
        _ => t.quiet,
    };
    (team::ctx_label(percent), colour)
}

/// Row 2's parts: the plain words, then the asks in the accent colour (empty with none).
pub(super) fn team_words(c: &Composition) -> (String, String) {
    let members = &c.bridge.team;
    let live = members.iter().filter(|m| m.state != "ended").count();
    let lead = members.iter().find(|m| m.is_lead());
    let mut words = match lead {
        Some(l) if l.you => "you lead".to_owned(),
        Some(l) => format!("lead {}", l.name),
        None => "no lead".to_owned(),
    };
    words.push_str(&format!(" · team {live}"));
    if lead.is_some_and(|l| l.you) {
        let runs = members.iter().filter(|m| m.state == "running").count();
        if runs > 0 {
            words.push_str(&format!(
                " · {runs} run{}",
                if runs == 1 { "" } else { "s" }
            ));
        }
    }
    let asks = c.bridge.card.waiting_rows.len();
    let asks = if asks == 0 {
        String::new()
    } else {
        format!(" · {asks} ask{}", if asks == 1 { "" } else { "s" })
    };
    (words, asks)
}

/// The one-line header of a short pane, inside the top margin: mark, name, `ctx N%`.
fn draw_slim(
    canvas: &mut Canvas,
    f: &Fonts,
    c: &Composition,
    t: &Tokens,
    cards: &mut Vec<CardRegion>,
) {
    cards.push(CardRegion::new(TITLE, SLIM_TOP, SLIM_H, 1));
    let me = me(c);
    let st = sans(theme::CAPTION_SIZE, t.medium);
    let (ctx, ctx_ink) = ctx_words(c, me, t);
    let right = IX + IW;
    let mid = SLIM_TOP + SLIM_H / 2.;
    let base = mid + f.cap(st) / 2.;
    let mark = 9.;
    let x = IX + mark + S1;
    if let Some(m) = me {
        vendor_marks::centered(canvas, vendor(&m.provider), IX + mark / 2., mid, mark, t);
        let room = right - f.width(&ctx, st) - S2 - x;
        canvas.text(
            f,
            &fit_middle(f, &m.name, st, room),
            x,
            base,
            st,
            t.quiet,
            A::L,
        );
    }
    canvas.text(f, &ctx, right, base, st, ctx_ink, A::R);
}

/// Draw the full header at the top of `canvas` and register its card.
fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    c: &Composition,
    t: &Tokens,
    cards: &mut Vec<CardRegion>,
    two: bool,
) {
    let h = ROW1 + if two { ROW2 } else { 0. };
    cards.push(CardRegion::new(TITLE, TOP, h, 1 + usize::from(two)));
    let me = me(c);
    let name_st = sans(theme::row_body_size(), t.medium);
    let ctx_st = sans(theme::row_caption_size(), t.medium);
    let (ctx, ctx_ink) = ctx_words(c, me, t);
    let right = IX + IW;
    let ctx_w = f.width(&ctx, ctx_st);
    let mid1 = TOP + ROW1 / 2.;
    let x = IX + MARK + S2;
    if let Some(m) = me {
        vendor_marks::centered(canvas, vendor(&m.provider), IX + MARK / 2., mid1, MARK, t);
        let name = fit_middle(f, &m.name, name_st, right - ctx_w - S2 * 2. - x);
        canvas.text(
            f,
            &name,
            x,
            mid1 + f.cap(name_st) / 2.,
            name_st,
            t.ink,
            A::L,
        );
    }
    canvas.text(
        f,
        &ctx,
        right,
        mid1 + f.cap(ctx_st) / 2.,
        ctx_st,
        ctx_ink,
        A::R,
    );
    if two {
        let row_st = sans(theme::row_caption_size(), t.regular);
        let mid2 = TOP + ROW1 + ROW2 / 2.;
        let base = mid2 + f.cap(row_st) / 2.;
        if let Some(lead) = c.bridge.team.iter().find(|m| m.is_lead()) {
            vendor_marks::centered(canvas, vendor(&lead.provider), IX + MARK / 2., mid2, 12., t);
        }
        let (words, asks) = team_words(c);
        let asks_w = f.width(&asks, row_st);
        let words = fit_middle(f, &words, row_st, right - x - asks_w);
        let used = canvas.text(f, &words, x, base, row_st, t.quiet, A::L);
        if !asks.is_empty() {
            canvas.text(f, &asks, x + used, base, row_st, t.dream, A::L);
        }
    }
    canvas.rect(M, TOP + h, W - 2. * M, t.hair_width.max(0.5), t.hair);
}

#[cfg(test)]
#[path = "header_tests.rs"]
mod tests;

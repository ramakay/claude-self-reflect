//! The thin header on every page (HEADER1, release bar T1.6). Positions are in the
//! instrument's layout points.
//!
//! Row 1, always: this pane's session (vendor mark, work name and handle) and `ctx N%` at the right, plain
//! under `CC_CTX_AMBER_TOKENS`, amber from it, red from `CC_CTX_RED_TOKENS`; `ctx --` with no
//! reading. Row 2, with the bridge on or a worker running: the workers by vendor
//! (`Claude 0 · Codex 1 · API 1 · agy 0`), the room's peers, and asks waiting for you in the
//! accent colour; `lead <name> ·` first when another session leads. A tap on either row, or
//! `T`, opens the Team sheet.
use super::{
    instrument::{CardRegion, CardSpec, Composition, IW, IX, M},
    instrument_gfx::*,
    theme::{self, Tokens, S1, S2},
    vendor_marks::{self, Vendor},
};
use crate::bridge::team::{self, TeamMember};
use crate::companion::{bridge_view::BridgeSnapshot, work_name};

/// The header's card title (`CARD_REGISTRY`, `Metrics::cards`).
pub(super) const TITLE: &str = "header";
/// Tier 1: never folds, stays small.
pub(super) const SPEC: CardSpec = CardSpec {
    titles: &[TITLE],
    tier: 1,
    stack: None,
};
/// Row 1 holds the session's name at the title size (22.5 pt; 17 pt on small rows) in the row
/// height it had at 16.5 pt (not the design's 38): at 35x30 a taller header pushed the Lost
/// and found card off the live page, and at +2 pt the page sat on a fit boundary
/// (`pane_contract`).
const ROW1: f32 = 30.;
const ROW2: f32 = 24.;
const MARK: f32 = 18.;
/// The full header starts here.
const TOP: f32 = S2;
/// A pane this tall in layout pt (35x30 at 26x58 px cells is about 1,120) draws the full header.
/// A shorter one has no room to spare (PANE_RULES #1, #2): its header is one caption line inside
/// the top margin the cards always had, so it costs no height.
const FULL_FROM: f32 = 1000.;
/// The compact header's band, inside the top margin `M`.
const SLIM_TOP: f32 = 1.;
const SLIM_H: f32 = 15.;

/// Reserve the quiet handle's width before fitting the work name.
fn draw_name(
    canvas: &mut Canvas,
    f: &Fonts,
    m: &TeamMember,
    (x, base): (f32, f32),
    st: St,
    room: f32,
    t: &Tokens,
) {
    let (name, handle) = work_name::masthead_name(m);
    if handle.is_empty() {
        let fitted = if m.name_source == "dream" {
            f.fit(name, st, room)
        } else {
            fit_middle(f, name, st, room)
        };
        canvas.text(f, &fitted, x, base, st, t.ink, A::L);
        return;
    }

    let caption = sans(theme::CAPTION_SIZE, t.medium);
    let tail = format!("· {handle}");
    let name_room = room - S1 - f.width(&tail, caption);
    if name_room < f.width("…", st) {
        let fitted = fit_middle(f, handle, caption, room);
        canvas.text(f, &fitted, x, base, caption, t.quiet, A::L);
        return;
    }
    let fitted = f.fit(name, st, name_room);
    let used = canvas.text(f, &fitted, x, base, st, t.ink, A::L);
    canvas.text(f, &tail, x + used + S1, base, caption, t.quiet, A::L);
}

/// Text panes reserve a session handle on the same line as the work name.
pub(in crate::companion) fn text_row(c: &Composition, cols: usize) -> Option<String> {
    let m = me(c)?;
    let (name, handle) = work_name::masthead_name(m);
    if cols == 0 || name.is_empty() {
        return None;
    }
    if handle.is_empty() {
        return Some(fit_cells(name, cols));
    }
    let name_cols = cols.saturating_sub(cell_width(handle) + cell_width(" · "));
    if name_cols == 0 {
        return Some(fit_cells(handle, cols));
    }
    Some(format!("{} · {handle}", fit_cells(name, name_cols)))
}

fn cell_width(s: &str) -> usize {
    ratatui::text::Span::raw(s).width()
}

fn fit_cells(s: &str, cols: usize) -> String {
    if cell_width(s) <= cols {
        return s.to_owned();
    }
    let available = cols.saturating_sub(cell_width("…"));
    let end = s
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|&i| cell_width(&s[..i]) <= available)
        .last()
        .unwrap_or(0);
    format!("{}…", &s[..end])
}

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
/// Row 2 is drawn with the bridge on, or while any worker runs (API workers run without the
/// bridge).
fn has_team_row(c: &Composition) -> bool {
    c.bridge.enabled || counts(c).any_worker()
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
        Some(_) => t.quiet,
        None => percent.map_or(t.quiet, |p| {
            crate::companion::vendor_copy::ctx_percent_color(p, t)
        }),
    };
    (team::ctx_label(percent), colour)
}

/// Row 2's counts (DESIGN §3): workers by vendor, then the room's peers and the asks waiting for
/// you. A vendor count holds workers only; an interactive session is a peer; a subagent that
/// ended does not count; no session is in two counts. Scopes: Claude is this session, Codex and
/// agy this repo, API this Mac (`Credit.active`, the API lanes' live files).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Counts {
    pub(crate) claude: usize,
    pub(crate) codex: usize,
    /// None: no API source is set up ("API off").
    pub(crate) api: Option<usize>,
    pub(crate) agy: usize,
    pub(crate) peers: usize,
    pub(crate) asks: usize,
}

pub(crate) fn counts(c: &Composition) -> Counts {
    let api = c
        .credit
        .as_ref()
        .filter(|cr| !cr.unconfigured)
        .map(|cr| cr.active);
    counts_with(&c.bridge, api, c.now)
}

/// The one counting rule: the masthead's row 2 and both Bridge headers call it. `api` is the
/// API lanes' live workers, `None` with no API source.
pub(crate) fn counts_with(b: &BridgeSnapshot, api: Option<usize>, now: f64) -> Counts {
    use crate::bridge::{agents::AgentState, item::Provider};
    use crate::companion::bridge_view::BridgeLane;
    let team = &b.team;
    let mut n = Counts::default();
    let mine = |parent: &str| {
        team.iter().find(|m| m.you).is_none_or(|m| {
            crate::companion::paths::vendor_session(&m.session).map_or(m.session.as_str(), |s| s.1)
                == parent
        })
    };
    // This session's subagents while they work, each under its own vendor.
    for child in b.card.children.iter().filter(|ch| mine(&ch.parent)) {
        if child.state(now).0 == AgentState::Done {
            continue;
        }
        match child.provider {
            Provider::Codex => n.codex += 1,
            Provider::Pi => {}
            Provider::Agy => n.agy += 1,
            Provider::Claude => n.claude += 1,
        }
    }
    // Worker runs that work now; an API-lane run counts under API (its live file), not here.
    for m in team.iter().filter(|m| !m.you && m.state != "ended") {
        match &m.run {
            None => n.peers += 1,
            // An API-lane run is billed to the API, so it counts under API (its live file).
            Some(run) if crate::bridge::api_lane::is_api_label(&run.label) => {}
            Some(_) if matches!(m.state.as_str(), "running" | "busy") => {
                // A provider word this build does not know counts nowhere.
                match m.provider.as_str() {
                    "codex" => n.codex += 1,
                    "agy" => n.agy += 1,
                    "claude" => n.claude += 1,
                    _ => {}
                }
            }
            Some(_) => {}
        }
    }
    // Live Codex rollouts in the repo that are no roster member's session.
    let known: std::collections::HashSet<&str> = team.iter().map(|m| m.session.as_str()).collect();
    n.codex += b
        .card
        .nodes
        .iter()
        .filter(|node| node.lane == BridgeLane::Codex && !node.is_self)
        .filter(|node| !node.sessions.is_empty())
        .filter(|node| node.sessions.iter().all(|s| !known.contains(s.as_str())))
        .count();
    n.api = api;
    n.asks = b.card.waiting_rows.len();
    n
}

impl Counts {
    /// "Claude 0 · Codex 1 · API 1 · agy 0 · 2 peers", and the asks apart (" · 1 ask").
    pub(crate) fn words(&self) -> (String, String) {
        let mut words = self.vendors(true);
        if let Some(peers) = self.peer_words() {
            words.push_str(" · ");
            words.push_str(&peers);
        }
        let asks = if self.asks == 0 {
            String::new()
        } else {
            format!(
                " \u{b7} {} ask{}",
                self.asks,
                if self.asks == 1 { "" } else { "s" }
            )
        };
        (words, asks)
    }
    fn peer_words(&self) -> Option<String> {
        (self.peers > 0).then(|| {
            format!(
                "{} peer{}",
                self.peers,
                if self.peers == 1 { "" } else { "s" }
            )
        })
    }
    fn active_words(&self) -> Vec<String> {
        [
            ("Claude", self.claude),
            ("Codex", self.codex),
            ("API", self.api.unwrap_or(0)),
            ("agy", self.agy),
        ]
        .into_iter()
        .filter(|&(_, n)| n > 0)
        .map(|(vendor, n)| format!("{vendor} {n}"))
        .chain(self.peer_words())
        .collect()
    }
    /// "Claude 0 · Codex 1 · API 1 · agy 0". With no API source: "API off" when `say_off`,
    /// else no API word (it is not a count).
    pub(crate) fn vendors(&self, say_off: bool) -> String {
        let mut parts = vec![
            format!("Claude {}", self.claude),
            format!("Codex {}", self.codex),
        ];
        match self.api {
            Some(n) => parts.push(format!("API {n}")),
            None if say_off => parts.push("API off".to_owned()),
            None => {}
        }
        parts.push(format!("agy {}", self.agy));
        parts.join(" \u{b7} ")
    }
    fn any_worker(&self) -> bool {
        self.claude + self.codex + self.agy + self.api.unwrap_or(0) > 0
    }
}

/// Drop zero counts before shortening the lead title. Keep each count that fits whole.
fn fit_team_words(
    f: &Fonts,
    st: St,
    room: f32,
    lead: Option<&TeamMember>,
    counts: &Counts,
) -> (String, String) {
    const SEP: &str = " · ";
    let (words, asks) = counts.words();
    let mut asks = asks.trim_start_matches(SEP).to_owned();
    if f.width(&asks, st) > room {
        asks.clear();
    }
    let ask_room = if asks.is_empty() {
        0.
    } else {
        f.width(&format!("{SEP}{asks}"), st)
    };
    let available = room - ask_room;
    let all = lead.map_or_else(
        || words.clone(),
        |member| format!("lead {}{SEP}{words}", member.name),
    );
    if f.width(&all, st) <= available {
        if !asks.is_empty() {
            asks.insert_str(0, SEP);
        }
        return (all, asks);
    }
    let active = counts.active_words();
    let mut visible = String::new();
    // Reserve a recognizable beginning of the lead title even when several counts are active.
    let lead_min = lead.map_or(0., |member| {
        let first_words = member
            .name
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        f.width(&format!("lead {first_words}…{SEP}"), st)
            .min(available.max(0.))
    });
    for count in &active {
        let part = if visible.is_empty() {
            count.to_owned()
        } else {
            format!("{SEP}{count}")
        };
        if f.width(&visible, st) + f.width(&part, st) <= available - lead_min {
            visible.push_str(&part);
        }
    }
    if let Some(member) = lead {
        let join = if visible.is_empty() { "" } else { SEP };
        let title_room =
            available - f.width(&visible, st) - f.width(join, st) - f.width("lead ", st);
        if title_room >= f.width("…", st) {
            let title = f.fit(&member.name, st, title_room);
            visible = format!("lead {title}{join}{visible}");
        }
    }
    if !visible.is_empty() && !asks.is_empty() {
        asks.insert_str(0, SEP);
    }
    (visible, asks)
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
    let st = sans(theme::BODY_SIZE, t.medium);
    let (ctx, ctx_ink) = ctx_words(c, me, t);
    let right = IX + IW;
    let mid = SLIM_TOP + SLIM_H / 2.;
    let base = mid + f.cap(st) / 2.;
    let mark = 10.;
    let x = IX + mark + S1;
    if let Some(m) = me {
        vendor_marks::centered(canvas, vendor(&m.provider), IX + mark / 2., mid, mark, t);
        let room = right - f.width(&ctx, st) - S2 - x;
        draw_name(canvas, f, m, (x, base), st, room, t);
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
    let name_st = sans(
        theme::pick(theme::ROW_TITLE_SIZE, theme::TITLE_SIZE),
        t.bold,
    );
    let ctx_st = sans(theme::row_caption_size(), t.medium);
    let (ctx, ctx_ink) = ctx_words(c, me, t);
    let right = IX + IW;
    let ctx_w = f.width(&ctx, ctx_st);
    let mid1 = TOP + ROW1 / 2.;
    let x = IX + MARK + S2;
    if let Some(m) = me {
        vendor_marks::centered(canvas, vendor(&m.provider), IX + MARK / 2., mid1, MARK, t);
        draw_name(
            canvas,
            f,
            m,
            (x, mid1 + f.cap(name_st) / 2.),
            name_st,
            right - ctx_w - S2 * 2. - x,
            t,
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
        let row_st = sans(theme::row_body_size(), t.regular);
        let mid2 = TOP + ROW1 + ROW2 / 2.;
        let base = mid2 + f.cap(row_st) / 2.;
        let lead = c.bridge.team.iter().find(|m| m.is_lead() && !m.you);
        let (words, asks) = fit_team_words(f, row_st, right - x, lead, &counts(c));
        if let Some(lead) = lead.filter(|_| words.starts_with("lead ")) {
            vendor_marks::centered(canvas, vendor(&lead.provider), IX + MARK / 2., mid2, 14., t);
        }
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

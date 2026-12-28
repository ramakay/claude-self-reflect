//! The compactor of this session on the panel: the offer, the countdown and its Cancel, and what
//! came of it. It stands over the page and moves with no scroll, since it is the one thing with a
//! deadline: whole on Home, one row on the other pages. In the quiet state there is nothing of
//! it. The setting is on the Context page ([`setting`]).
//!
//! It reads the compactor's own small files (`compact_press::view`), once a second while there is
//! something to say and with each read of the page, so the seconds move without a read of
//! everything else. A press goes to the compactor, and the words after it are its answer.
use super::*;
use csr_engine::companion::{
    app::{compactor::rules::COUNTDOWN_MS, state::k},
    compact_press::Did,
};
use rune::{col, row};
use std::{cell::RefCell, rc::Rc, time::Duration};

static FOLD: Icon = glyph!(
    "compact-fold",
    "M12 3V9M8.5 5.8L12 9.2L15.5 5.8M12 21V15M8.5 18.2L12 14.8L15.5 18.2M4 12H20"
);
static CLOSE: Icon = glyph!("compact-close", "M7 7L17 17M17 7L7 17");

/// What a press came to shows for this long, and what a compaction ended with.
const SAID: f64 = 8.;
const RESULT: f64 = 60.;
const SHORT: f64 = 30.;
/// A manual compact is worth a word from this much of the window on, where no token count is.
const NEARLY_FULL: u64 = 70;

#[derive(Default)]
struct Kept {
    view: Value,
    /// When it was read.
    at: f64,
    /// The last press: what it was, what came of it, and when.
    said: Option<(&'static str, Did, f64)>,
    /// A result the person put away: its state and time.
    away: Option<String>,
    /// What stands on the page now.
    drawn: String,
}
thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
}

/// One of the card's buttons: what it does, its key, its word.
#[derive(Clone, Debug, PartialEq)]
struct Press {
    id: &'static str,
    key: &'static str,
    word: &'static str,
    first: bool,
}
const NOW: Press = Press {
    id: "now",
    key: "1",
    word: "Compact now",
    first: false,
};
const CANCEL: Press = Press {
    id: "cancel",
    key: "0",
    word: "Cancel",
    first: true,
};

/// What the card says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    title: String,
    lines: Vec<String>,
    /// Seconds left, and the share of the countdown they are.
    left: Option<(f64, u8)>,
    presses: Vec<Press>,
    /// It can be put away, by this name.
    close: Option<String>,
    /// It is worth a row on the other pages too.
    everywhere: bool,
    /// The last press did not reach the compactor.
    wrong: bool,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
/// A sentence of a phrase the compactor wrote.
fn sentence(phrase: &str) -> String {
    let plain = phrase
        .replace(" · ", ", ")
        .replace("CSR", "Self-Reflect")
        .replace("gates passed", "the tests passed");
    let mut letters = plain.trim_end_matches('.').chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}
fn percent(s: &State, view: &Value) -> Option<u64> {
    let you = team(s).iter().find(|m| m["you"] == true);
    let said = view["context"]["percent"].as_u64();
    said.or_else(|| you?["ctx_percent"].as_u64())
        .filter(|n| *n <= 100)
}
/// "190k of 258k in context, 74% full."
fn fullness(s: &State, view: &Value) -> String {
    let context = &view["context"];
    let Some(used) = context["used"].as_f64() else {
        return String::new();
    };
    let of = context["window"]
        .as_f64()
        .map_or(String::new(), |w| format!(" of {}", k(w)));
    let full = percent(s, view).map_or(String::new(), |n| format!(", {n}% full"));
    format!("{}{of} in context{full}.", k(used))
}
fn sizes(last: &Value) -> Option<(String, String)> {
    let size = |key: &str| last[key].as_f64().map(k);
    size("before").zip(size("after"))
}

/// What there is to say now; none in the quiet state.
fn shown(s: &State, kept: &Kept, now: f64) -> Option<Shown> {
    let view = &kept.view;
    let state = text(view, "state");
    let at = view["at"].as_f64().unwrap_or(0.);
    let age = now - at;
    let vendor = text(view, "vendor");
    let full = fullness(s, view);
    let mut why = sentence(text(view, "why"));
    // Codex is never offered or counted down over work that runs; Claude's says how many.
    let asks = matches!(state, "offer" | "countdown");
    if asks && view["running"].as_u64().unwrap_or(0) == 0 && !why.contains("running") {
        why = format!("Nothing is running. {why}");
    }
    let some = |lines: Vec<String>| lines.into_iter().filter(|l| !l.is_empty()).collect();
    let mut card = Shown::default();
    let note = |card: &mut Shown, title: &str, lines: Vec<String>| {
        card.title = title.into();
        card.lines = some(lines);
        card.close = Some(format!("{state} {at}"));
    };
    // What the last press came to, until the compactor's own files say something newer.
    let newer = |pressed: f64| {
        at > pressed && matches!(state, "compacting" | "done" | "fault" | "skipped" | "offer")
    };
    let said = (kept.said.as_ref()).filter(|(_, _, when)| now - when < SAID && !newer(*when));
    match said {
        Some((_, Did::Cancelled, _)) => {
            card.title = "Compact cancelled".into();
            card.lines = vec!["It asks again when the context has grown.".into()];
            card.everywhere = true;
            return Some(card);
        }
        Some((_, Did::Late, _)) => {
            card.title = "Too late to cancel".into();
            card.lines = vec!["The compact had already started.".into()];
            card.everywhere = true;
            return Some(card);
        }
        Some((_, Did::Now, _)) => {
            card.title = "Compacting now".into();
            card.lines = some(vec![full]);
            return Some(card);
        }
        Some(("now" | "cancel", Did::Nothing, _)) if !live(view, now) => {
            card.title = "It is over already".into();
            card.lines = vec!["There is no compact to start or to cancel.".into()];
            card.everywhere = true;
            return Some(card);
        }
        _ => (),
    }
    match state {
        "offer" => {
            card.title = "Compact now?".into();
            card.lines = some(vec![full, why]);
            card.presses = vec![
                Press { first: true, ..NOW },
                Press {
                    word: "Not now",
                    first: false,
                    ..CANCEL
                },
            ];
        }
        "countdown" => {
            let left = seconds(view, now);
            card.title = format!("Compacting in {left} s");
            card.lines = some(vec![full, why]);
            card.left = Some((left, share(left)));
            card.presses = vec![NOW, CANCEL];
            card.everywhere = true;
        }
        "compacting" => {
            card.title = match text(view, "by") {
                "claude" => "Claude compacts by itself",
                "codex" => "Codex compacts by itself",
                _ => "Compacting now",
            }
            .into();
            card.lines = some(vec![full, "The session goes on when it is done.".into()]);
            if view["asked"] == false {
                // The countdown is over and the request is not out yet.
                card.presses = vec![CANCEL];
                card.everywhere = true;
            }
        }
        "done" if age < RESULT => {
            let title = match sizes(&view["last"]) {
                Some((before, after)) => format!("Compacted: {before} to {after}"),
                None => "Compacted".into(),
            };
            let late = matches!(&kept.said, Some((_, Did::Late, when)) if now - when < RESULT);
            let by = match text(&view["last"], "by") {
                _ if late => "The cancel came too late.".to_owned(),
                "you" => "You asked for it.".to_owned(),
                "codex" => "Codex did it by itself.".to_owned(),
                _ => "Self-Reflect did it.".to_owned(),
            };
            let back = text(&view["restore"], "line");
            let back = if back.is_empty() {
                String::new()
            } else {
                sentence(back)
            };
            note(&mut card, &title, vec![by, back]);
        }
        "cancelled" if age < SHORT => note(
            &mut card,
            "Compact cancelled",
            vec!["It asks again when the context has grown.".into()],
        ),
        "skipped" if age < SHORT => note(&mut card, "It did not compact", vec![why]),
        "manual_only" if worth(s, view) => note(
            &mut card,
            "Compact by hand",
            vec![full, format!("Type /compact in {vendor}."), why],
        ),
        _ => (),
    }
    // A stopped message outlives the state it came in: it is unanswered until it is sent again.
    let fault = &view["fault"];
    if card.title.is_empty() && fault.is_object() {
        let words = match text(fault, "message") {
            "" => "Your last message was stopped by the compact.".to_owned(),
            said => format!("Not answered: “{said}”"),
        };
        note(
            &mut card,
            "Send your message again",
            vec![words, "The compact stopped it.".into()],
        );
        card.close = Some(format!("fault {}", fault["at"]));
        card.everywhere = true;
    }
    if let Some(("now" | "cancel", Did::Failed(why), _)) = said {
        // The buttons stay: a cancel that did not reach the compactor can be pressed again.
        if card.title.is_empty() {
            card.title = "That did not work".into();
        }
        card.lines = vec![why.clone()];
        card.everywhere = true;
        card.wrong = true;
    }
    let put_away = card.close.is_some() && card.close == kept.away;
    (!card.title.is_empty() && !put_away).then_some(card)
}
fn worth(s: &State, view: &Value) -> bool {
    let used = view["context"]["used"].as_f64();
    match used.zip(view["target"].as_f64()) {
        Some((used, target)) => used >= target,
        None => percent(s, view).is_some_and(|n| n >= NEARLY_FULL),
    }
}
fn seconds(view: &Value, now: f64) -> f64 {
    let ends = view["ends_at"].as_f64().unwrap_or(now);
    (ends - now).ceil().max(0.)
}
fn share(left: f64) -> u8 {
    (100_000. * left / COUNTDOWN_MS).clamp(0., 100.) as u8
}
/// Something is offered, counts down or runs.
fn live(view: &Value, now: f64) -> bool {
    match text(view, "state") {
        "offer" | "compacting" => true,
        "countdown" => seconds(view, now) > 0.,
        _ => false,
    }
}
/// It changes by itself, and soon: read each second. An offer stands for hours, and the page's
/// own read sees when it goes.
fn runs(view: &Value, now: f64) -> bool {
    text(view, "state") != "offer" && live(view, now)
}

fn on_home(s: &State) -> bool {
    s.active() == 0
        && s.expanded.is_none()
        && s.evidence.is_none()
        && s.summary.is_none()
        && s.pane.edition.page.is_none()
        && s.pane.edition.detail.is_none()
        && !(s.menu_open || s.roster_open || s.discovering || s.full_page)
}
fn here(s: &State, kept: &Kept) -> Option<Shown> {
    shown(s, kept, s.now()).filter(|card| card.everywhere || on_home(s))
}

fn read(s: &State, kept: &mut Kept, now: f64) {
    let view = s.pane.native_compact(now);
    if view["sid"] != kept.view["sid"] {
        // Another session: the last one's press is not about it.
        *kept = Kept::default();
    }
    kept.view = view;
    kept.at = now;
}
impl State {
    /// Before a frame: true when the card has changed.
    pub(crate) fn compact_tick(&self, data: bool) -> bool {
        tick(self, data)
    }
    pub(crate) fn compact_wait(&self) -> Option<Duration> {
        wait(self)
    }
    pub(crate) fn compact_key(&self, key: &str) -> bool {
        key_of(self, key)
    }
    /// A panel is a process of its own; a test makes one after the other in one.
    #[cfg(test)]
    pub(crate) fn compact_forget() {
        KEPT.with(|kept| *kept.borrow_mut() = Kept::default());
    }
}
/// Read when the page reads, and each second while something runs. True when the card is
/// another one now.
fn tick(s: &State, data: bool) -> bool {
    let now = s.now();
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        let stale = kept.at == 0.;
        let beat = runs(&kept.view, now) && !(0. ..1.).contains(&(now - kept.at));
        if data || stale || beat {
            read(s, &mut kept, now);
        }
        // The setting's own page shows more of it.
        let page = if s.expanded == Some(5) {
            format!("{} {}", kept.view["setting"], kept.view["state"])
        } else {
            String::new()
        };
        let drawn = format!("{:?}{page}", here(s, &kept));
        let moved = drawn != kept.drawn;
        kept.drawn = drawn;
        moved
    })
}
/// How long until the card changes by itself, when that is soon: the loop looks five times a
/// second on its own and draws nothing for it.
fn wait(s: &State) -> Option<Duration> {
    let now = s.now();
    KEPT.with(|kept| {
        let kept = kept.borrow();
        let view = &kept.view;
        let mut next = vec![];
        if runs(view, now) {
            next.push(kept.at + 1.);
            if text(view, "state") == "countdown" {
                let ends = view["ends_at"].as_f64().unwrap_or(now);
                next.push(ends - (seconds(view, now) - 1.));
            }
        }
        if let Some((_, _, when)) = &kept.said {
            next.push(when + SAID);
        }
        let at = view["at"].as_f64().unwrap_or(0.);
        match text(view, "state") {
            "done" => next.push(at + RESULT),
            "cancelled" | "skipped" => next.push(at + SHORT),
            _ => (),
        }
        let left = (next.into_iter().map(|at| at - now)).filter(|left| *left > -1.);
        let left = left.min_by(f64::total_cmp)?;
        (left < 0.2).then(|| Duration::from_secs_f64(left.max(0.)))
    })
}

/// Press one of the compactor's things: a button of the card, or a setting.
fn press(s: &State, id: &'static str) {
    let did = s.pane.native_compact_press(id);
    let now = s.now();
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        kept.said = Some((id, did, now));
        read(s, &mut kept, now);
    });
}
/// The card's keys, before any other meaning they have on the page; only those that are drawn.
fn key_of(s: &State, k: &str) -> bool {
    if s.pane.editing_goal() || !matches!(k, "0" | "1") {
        return false;
    }
    let home = on_home(s);
    let (card, busy) = KEPT.with(|kept| {
        let (kept, now) = (kept.borrow(), s.now());
        let pressed = (kept.said.as_ref()).is_some_and(|(_, _, when)| now - when < SAID);
        (here(s, &kept), pressed || live(&kept.view, now))
    });
    let Some(card) = card else {
        return false;
    };
    let act = buttons(&card, home).find(|p| p.key == k);
    match act {
        Some(act) => press(s, act.id),
        // The second of two quick presses is not an answer to the dream under the card.
        None if home && busy => (),
        None => return false,
    }
    true
}
/// The buttons that are drawn: a row on another page has room for Cancel alone.
fn buttons(card: &Shown, home: bool) -> impl Iterator<Item = Press> + '_ {
    let all = card.presses.iter().cloned();
    all.filter(move |p| home || p.id == "cancel")
}

const PAD: f32 = 18.;
const GAP: f32 = 12.;
const TALL: f32 = 44.;
/// The terminal tells the cell of a click and not the point in it, and the panel takes the cell's
/// middle. A cell is up to 15 by 33 here, so that middle can lie half as far beside the button
/// whose edge the person pressed: this far around itself a button answers.
const REACH: (f32, f32) = (8., 17.);

/// A button at its place, over the ground around it that answers for it. `sides`: how far that goes
/// to the left and to the right; two neighbours share the gap between them.
fn answering(
    button: El,
    key: &str,
    [x, y, w, h]: [f32; 4],
    sides: (f32, f32),
    act: impl Fn(&mut State) + 'static,
) -> [El; 2] {
    let act = Rc::new(act);
    let same = act.clone();
    let ground = area(
        x - sides.0,
        y - REACH.1,
        w + sides.0 + sides.1,
        h + 2. * REACH.1,
    );
    let ground = ground.key(format!("{key}-edge")).a11y_hidden();
    [
        ground.on_press(move |s: &mut State| same(s)),
        (button.absolute(x, y)).on_press(move |s: &mut State| act(s)),
    ]
}
/// `sides` for the button at `i` of `n` in a line.
fn shared(i: usize, n: usize, gap: f32) -> (f32, f32) {
    let side = |last: bool| if last { REACH.0 } else { gap / 2. };
    (side(i == 0), side(i + 1 == n))
}

fn sheet(w: f32, h: f32, p: Palette, depth: f32) -> El {
    let base = el().size(w, h).radius(22.).continuous_corners();
    if p.look.soft() {
        return soft::raised(base, p, depth);
    }
    base.fill(c(p.chip, if p.opaque { 1. } else { 0.92 }))
        .border(1., c(p.accent, 0.35))
}
fn control(name: &str, w: f32, h: f32, first: bool, p: Palette, reduced: bool) -> El {
    let base = el().size(w, h);
    let base = match (first, p.look.soft()) {
        (true, true) => base.gradient(c(soft::TANGERINE_LIGHT, 1.), c(soft::TANGERINE, 1.)),
        (true, false) => base.fill(c(p.accent, 1.)),
        (false, true) => soft::raised(base, p, 0.55),
        (false, false) => base.fill(c(p.bg, 0.6)),
    };
    let control = base
        .key(name.to_owned())
        .role("button")
        .focusable(true)
        .radius(14.)
        .continuous_corners()
        .center()
        .focus_ring(2., 0., c(p.accent, 1.))
        // Solid: it stands in for the button's own fill while the pointer is on it.
        .hover_fill(match (first, p.look.soft()) {
            (true, true) => c(soft::TANGERINE, 1.),
            (true, false) => c(p.accent, 0.9),
            _ => c(p.chip, 1.),
        });
    if reduced {
        control.instant_changes()
    } else {
        control.press_scale(0.965)
    }
}
fn ink_on(first: bool, p: Palette) -> u32 {
    match (first, p.look.soft()) {
        (true, true) => soft::INK_ON_TANGERINE,
        (true, false) => p.bg,
        _ => p.fg,
    }
}
/// A button with its key beside its word.
fn button(act: &Press, at: [f32; 4], sides: (f32, f32), p: Palette, reduced: bool) -> [El; 2] {
    let ink = ink_on(act.first, p);
    let hint = el()
        .size(18., 18.)
        .radius(5.)
        .center()
        .border(1., c(ink, 0.45))
        .child(styled_label(act.key, typeface::CAPTION, ink))
        .a11y_hidden();
    let words = row()
        .gap(8.)
        .center_y()
        .child(styled_label(act.word, typeface::ACTION, ink))
        .child(hint);
    let id = act.id;
    let key = format!("compact-{id}");
    let drawn = control(&key, at[2], at[3], act.first, p, reduced)
        .label(format!("{}, key {}", act.word, act.key))
        .child(words);
    answering(drawn, &key, at, sides, move |s| press(s, id))
}
/// The cross at the right end of a title. Every cell that shows a part of the cross closes the
/// card, and the words under it do not.
fn closer(name: String, x: f32, p: Palette) -> El {
    area(x, 2., 44., TALL)
        .key("compact-close")
        .role("button")
        .label("Close")
        .focusable(true)
        .radius(18.)
        .center()
        .focus_ring(2., 0., c(p.accent, 1.))
        .hover_fill(c(p.fg, 0.07))
        .child(icon(&CLOSE, 16.).color(c(p.dim, 1.)))
        .on_press(move |_: &mut State| {
            KEPT.with(|kept| kept.borrow_mut().away = Some(name.clone()));
        })
}
fn rows(line: &str, w: f32) -> f32 {
    letters::lines(line, set_in(typeface::BODY), w).clamp(1, 3) as f32
}

/// The card over the page and how much of the page's height it takes; none when there is nothing
/// to say here.
pub(super) fn over(s: &State, w: f32, p: Palette, reduced: bool) -> Option<(El, f32)> {
    let card = KEPT.with(|kept| here(s, &kept.borrow()))?;
    let inner = w - 32.;
    let home = on_home(s);
    let (drawn, tall) = if home {
        whole(&card, inner, p, reduced)
    } else {
        strip(&card, inner, p, reduced)
    };
    let drawn = drawn
        .key("compact-card")
        .role("group")
        .label(card.title.clone())
        .absolute(16., 56.);
    Some((drawn, tall + GAP))
}
fn whole(card: &Shown, w: f32, p: Palette, reduced: bool) -> (El, f32) {
    let room = w - 2. * PAD;
    let step = typeface::BODY.line;
    let mut y = 42.;
    let mut parts: Vec<El> = vec![];
    for (i, line) in card.lines.iter().enumerate() {
        let tall = rows(line, room) * step;
        let ink = if i == 0 { p.fg } else { p.dim };
        let words = styled_label(line.as_str(), typeface::BODY, ink)
            .absolute(PAD, y)
            .size(room, tall)
            .wrap()
            .max_lines(3);
        parts.push(words);
        y += tall + 2.;
    }
    if let Some((_, share)) = card.left {
        y += 8.;
        parts.push(bar(room, 6., share, p).absolute(PAD, y));
        y += 6.;
    }
    if !card.presses.is_empty() {
        y += 12.;
        let n = card.presses.len();
        let wide = ((room - 10. * (n as f32 - 1.)) / n as f32).min(if n > 1 { room } else { 220. });
        for (i, act) in card.presses.iter().enumerate() {
            let at = [PAD + i as f32 * (wide + 10.), y, wide, TALL];
            parts.extend(button(act, at, shared(i, n, 10.), p, reduced));
        }
        y += TALL;
    }
    let h = y + 16.;
    let close = card.close.clone();
    let title = room - 27. - if close.is_some() { 26. } else { 0. };
    let mut out = sheet(w, h, p, 1.)
        .child(
            icon(&FOLD, 19.)
                .color(c(p.accent, 1.))
                .absolute(PAD, 14.)
                .a11y_hidden(),
        )
        .child(
            styled_label(card.title.as_str(), typeface::HEADING, p.fg)
                .key("compact-title")
                .absolute(PAD + 27., 14.)
                .size(title, typeface::HEADING.line)
                .truncate(),
        )
        .children(parts);
    if let Some(name) = close {
        out = out.child(closer(name, w - 50., p));
    }
    (out, h)
}
fn strip(card: &Shown, w: f32, p: Palette, reduced: bool) -> (El, f32) {
    const H: f32 = 48.;
    let act = buttons(card, false).next();
    let ends = match (&act, &card.close) {
        (Some(_), _) => 104.,
        (None, Some(_)) => 40.,
        _ => 14.,
    };
    // A press that went wrong says so here too.
    let words = if card.wrong && card.lines.len() == 1 {
        card.lines[0].as_str()
    } else {
        card.title.as_str()
    };
    let mut out = sheet(w, H, p, 0.7)
        .child(
            icon(&FOLD, 18.)
                .color(c(p.accent, 1.))
                .absolute(15., 15.)
                .a11y_hidden(),
        )
        .child(
            styled_label(words, typeface::VALUE, p.fg)
                .key("compact-title")
                .absolute(42., 15.)
                .size((w - 42. - ends - 6.).max(40.), typeface::VALUE.line)
                .truncate(),
        );
    if let Some((_, share)) = card.left {
        out = out.child(bar(w - 42. - ends - 6., 3., share, p).absolute(42., 37.));
    }
    if let Some(act) = act {
        let at = [w - 101., 4., 96., 40.];
        out = out.children(button(&act, at, shared(0, 1, 0.), p, reduced));
    } else if let Some(name) = card.close.clone() {
        out = out.child(closer(name, w - 48., p));
    }
    (out, H)
}
fn bar(w: f32, h: f32, share: u8, p: Palette) -> El {
    if p.look.soft() {
        return soft::gauge(w, h, Some(share), p);
    }
    let full = w * f32::from(share) / 100.;
    area(0., 0., w, h)
        .radius(h / 2.)
        .fill(c(p.dim, 0.2))
        .child(area(0., 0., full, h).radius(h / 2.).fill(c(p.accent, 1.)))
        .a11y_hidden()
}

// ---------------------------------------------------------------- the setting

const MODES: [(&str, &str); 3] = [("Auto", "auto"), ("Ask", "ask"), ("Off", "off")];

/// What a mode does. Codex's Auto is the native post-turn setting.
fn mode_words(mode: &str, vendor: &str) -> String {
    match (mode, vendor) {
        ("Auto", "Codex") => {
            "Codex compacts at the end of a turn when it reaches its configured threshold.".into()
        }
        ("Auto", _) => "It compacts at a quiet moment. While you are at the keyboard it counts \
            down 20 seconds first, and Cancel stops it."
            .into(),
        ("Ask", _) => "It asks at a quiet moment, and compacts only when you press.".into(),
        _ => format!("Self-Reflect never compacts. {vendor}’s own compact stays as it is."),
    }
}
/// Auto, Ask or Off for this session's vendor, on the page that explains the context.
pub(super) fn setting(s: &State, w: f32, p: Palette, reduced: bool) -> Option<El> {
    KEPT.with(|kept| {
        let kept = kept.borrow();
        let view = &kept.view;
        if !view.is_object() {
            return None;
        }
        let (vendor, now) = (text(view, "vendor"), text(view, "setting"));
        let can = view["can_set"] == true;
        let words = |line: &str, role, ink| styled_label(line, role, ink).w_full().wrap();
        let base = col().w(w).padding(16.).gap(10.).radius(19.);
        let base = base.continuous_corners().key("compact-setting");
        let mut sheet = if p.look.soft() {
            soft::raised(base, p, 0.65)
        } else {
            base.fill(c(p.chip, 1.))
        };
        sheet = sheet.child(words("Auto-compact", typeface::HEADING, p.fg));
        let scope = format!("For every {vendor} session on this computer.");
        sheet = sheet.child(words(&scope, typeface::ACTION, p.dim));
        if can {
            let wide = (w - 32. - 16.) / 3.;
            let mut line = el().size(w - 32., TALL);
            for (i, (name, id)) in MODES.into_iter().enumerate() {
                let on = name == now;
                let key = format!("compact-set-{id}");
                let drawn = control(&key, wide, TALL, on, p, reduced)
                    .label(format!("{name}{}", if on { ", chosen" } else { "" }))
                    .child(styled_label(name, typeface::ACTION, ink_on(on, p)));
                let at = [i as f32 * (wide + 8.), 0., wide, TALL];
                let sides = shared(i, MODES.len(), 8.);
                line = line.children(answering(drawn, &key, at, sides, move |s| press(s, id)));
            }
            sheet = sheet.child(line);
            sheet = sheet.child(words(&mode_words(now, vendor), typeface::BODY, p.fg));
        } else if vendor == "Codex" {
            let off = "It is turned off by a setting of this computer’s environment.";
            sheet = sheet.child(words(off, typeface::BODY, p.fg));
        }
        for line in standing(view, now) {
            sheet = sheet.child(words(&line, typeface::BODY, p.dim));
        }
        if let Some((id, Did::Failed(why), when)) = &kept.said {
            if !matches!(*id, "now" | "cancel") && s.now() - when < SAID {
                sheet = sheet.child(words(why, typeface::VALUE, p.accent));
            }
        }
        let acts = view["actions"].as_array().into_iter().flatten();
        let idle = matches!(
            text(view, "state"),
            "idle" | "planned" | "skipped" | "cancelled"
        );
        if idle && acts.into_iter().any(|a| a["id"] == "now") {
            let act = Press { key: "", ..NOW };
            let at = [0., 0., w - 32., TALL];
            let drawn = control("compact-start", at[2], TALL, false, p, reduced)
                .label(act.word)
                .child(styled_label(act.word, typeface::ACTION, p.fg));
            let sides = shared(0, 1, 0.);
            let parts = answering(drawn, "compact-start", at, sides, |s| press(s, "now"));
            sheet = sheet.child(el().size(at[2], TALL).children(parts));
        }
        Some(sheet)
    })
}
/// How it stands with this session.
fn standing(view: &Value, setting: &str) -> Vec<String> {
    let vendor = text(view, "vendor");
    let why = text(view, "why");
    let mut out = vec![];
    if vendor == "Codex" && setting == "Auto" {
        if let Some(line) = view["native_line"].as_str() {
            out.push(line.into());
        }
    }
    match text(view, "state") {
        "planned" if why.starts_with("cancelled") => {
            out.push("You cancelled. It asks again when the context has grown.".into());
        }
        "planned" if !why.is_empty() => {
            out.push(format!("It waits: {}.", why.replace("CSR", "Self-Reflect")));
        }
        "manual_only" => {
            out.push(sentence(why));
            out.push(format!("Type /compact in {vendor}."));
        }
        "idle" if setting != "Off" && !(vendor == "Codex" && setting == "Auto") => {
            if let Some(from) = view["target"].as_f64() {
                out.push(format!("It starts at {} in context.", k(from)));
            }
        }
        _ => (),
    }
    if let Some((before, after)) = sizes(&view["last"]) {
        out.push(format!("The last one: {before} to {after}."));
    }
    let hooks = &view["hooks"];
    let some = |key: &str| hooks[key].as_array().is_some_and(|all| !all.is_empty());
    if setting != "Off" && some("missing") {
        out.push("Some of its Codex hooks are missing, so it cannot see every session.".into());
    } else if setting != "Off" && some("untrusted") {
        out.push("Codex waits for you to trust its hooks: type /hooks there.".into());
    }
    out
}

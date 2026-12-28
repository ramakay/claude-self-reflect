//! The faces of the Bridge map's nodes: a session, a worker's run, a subagent. What a face holds is
//! decided once (`rows`), and both its height and its drawing read that, so words never leave
//! their card. An open node grows in its own place: its details stand under its face.
use super::*;

/// The room above and below a session's words.
const BODY_TOP: f32 = 6.;
const BODY_BOTTOM: f32 = 8.;
/// From here on a card has room for its context bar beside its state.
const WIDE: f32 = 400.;
const LINE: f32 = typeface::CAPTION.line;
/// Where the title starts, past the vendor's mark.
const TITLE_X: f32 = 30.;
const SIDE: f32 = 10.;

/// One line of a session's body.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    /// "Codex · Sol · sol lane", then the state in its own ink.
    State,
    Context(u8),
    /// The milestone, and how many of all are done.
    Step(String, Option<(usize, usize)>),
    Task(String),
    Note(String),
    Next(String),
    More(String),
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Step(_, Some(_)) => LINE + 9.,
            Self::Context(_) => LINE + 1.,
            _ => LINE,
        }
    }
}

/// A note as one plain line: no list marks, no ticks.
fn plain_note(note: &str) -> String {
    let mut line = note.trim();
    for mark in ["- ", "* ", "[x] ", "[X] ", "[ ] "] {
        line = line.strip_prefix(mark).unwrap_or(line).trim_start();
    }
    // A count of milestones is on the card already, with its bar.
    let counted = line.to_ascii_lowercase();
    if ["milestones done:", "done:"]
        .iter()
        .any(|w| counted.starts_with(w))
    {
        return String::new();
    }
    line.to_owned()
}

pub(super) fn rows(n: &MapNode, width: f32) -> Vec<Row> {
    let mut out = vec![Row::State];
    if let Some(used) = n.ctx.filter(|_| width < WIDE) {
        out.push(Row::Context(used));
    }
    if let Some(run) = &n.run {
        if let Some(step) = &run.step {
            out.push(Row::Step(step.clone(), run.done));
        }
    }
    if let Some(route) = &n.route {
        out.push(if route.starts_with("next: ") {
            Row::Next(route.clone())
        } else {
            Row::More(route.clone())
        });
    }
    if let Some(task) = &n.task {
        out.push(Row::Task(if task.gave {
            format!("Task for {}: {}", task.with, task.title)
        } else {
            format!("Task: {}", task.title)
        }));
    }
    let task = n.task.as_ref().map(|t| t.title.trim_end_matches('…'));
    let note = n.note.as_deref().map(plain_note).filter(|l| !l.is_empty());
    match note {
        // The newest note is often the task itself, or the question on top of the page.
        Some(note) if !n.asks && !task.is_some_and(|t| note.contains(t)) => {
            out.push(Row::Note(note))
        }
        _ => {}
    }
    let mut more = Vec::new();
    if n.muted && !n.state.starts_with("muted") {
        more.push("muted".to_owned());
    }
    if n.background > 0 {
        more.push(format!("{} in background", n.background));
    }
    if !more.is_empty() {
        out.push(Row::More(more.join(" · ")));
    }
    out
}

fn chip_width(word: &str) -> f32 {
    letters::width(word, set_in(typeface::CAPTION)).ceil() + 12.
}

/// The chips of a card `width` wide. The viewer's own place is said in full where it fits.
fn chips(n: &MapNode, width: f32) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = n
        .chips
        .iter()
        .map(|word| match *word {
            "You" if width >= WIDE => "You are here",
            word => word,
        })
        .collect();
    if n.asks {
        out.push("Asks you");
    }
    out
}

/// The room the title has: what the chips and the count leave.
fn title_room(n: &MapNode, width: f32, taken: f32) -> f32 {
    let chips: f32 = chips(n, width).iter().map(|w| chip_width(w) + 4.).sum();
    width - taken - chips - 2. - TITLE_X
}

/// One at rest with nothing to say but its state is its strip alone, with the state in it, so a
/// large room stays short. `None` when it says more, works, or its name needs the room.
fn at_rest(n: &MapNode, width: f32, taken: f32) -> Option<f32> {
    if n.act == Act::Working || n.lead || n.you || n.asks || rows(n, width) != [Row::State] {
        return None;
    }
    let state = letters::width(&n.state, set_in(typeface::CAPTION)).ceil() + 1.;
    let name = letters::width(&n.name, set_in(typeface::VALUE)).ceil();
    (name + state + 10. <= title_room(n, width, taken)).then_some(state)
}

/// A long name takes a second line in the strip.
fn strip_height(n: &MapNode, width: f32, taken: f32) -> f32 {
    let room = title_room(n, width, taken);
    let lines = letters::lines(&n.name, set_in(typeface::VALUE), room).clamp(1, 2);
    STRIP + typeface::VALUE.line * (lines - 1) as f32
}

/// `taken` is the width the count takes from the strip's right end.
pub(super) fn session_height(n: &MapNode, folded: bool, width: f32, taken: f32) -> f32 {
    let strip = strip_height(n, width, taken);
    if folded || at_rest(n, width, taken).is_some() {
        return strip;
    }
    let body: f32 = rows(n, width).iter().map(Row::height).sum();
    strip + BODY_TOP + body + BODY_BOTTOM
}

/// How many lines a subagent's description takes, two at most.
fn desc_lines(text: &str, room: f32) -> usize {
    letters::lines(text, set_in(typeface::ACTION), room).clamp(1, 2)
}

pub(super) fn agent_height(a: &MapAgent, width: f32) -> f32 {
    12. + typeface::ACTION.line * desc_lines(&a.desc, width - 20.) as f32 + LINE
}

// ---------------------------------------------------------------- details

/// What an open node says under its face, and what can be done with it.
#[derive(Default)]
pub(super) struct Details {
    pub facts: Vec<(&'static str, String)>,
    pub acts: Vec<(String, Do)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Do {
    Mute(String),
    Open(String),
    Handoff,
}

pub(super) fn details(data: &MapData, handoff: bool, item: &Item) -> Details {
    let mut out = Details::default();
    let facts = &mut out.facts;
    match item {
        Item::Session(n) => {
            if letters::lines(&n.name, set_in(typeface::VALUE), 200.) > 2 {
                facts.push(("Name", n.name.clone()));
            }
            if let Some(work) = &n.work {
                facts.push(("Works on", work.clone()));
            }
            if let Some(task) = &n.task {
                let word = if task.gave {
                    "Gave work to"
                } else {
                    "Got its work from"
                };
                facts.push((word, task.with.clone()));
            }
            if let Some(giver) = n.giver.as_deref().and_then(|k| data.node(k)) {
                if n.run.is_some() {
                    facts.push(("Started by", giver.name.clone()));
                }
            }
            let note = n.note.as_deref().map(plain_note);
            if let Some(note) = note.filter(|l| !l.is_empty()) {
                facts.push(("Last note", note));
            }
            facts.push(("Model", model_words(n)));
            facts.push(("State", n.state.clone()));
            if let Some(route) = &n.route {
                facts.push(("Routing", route.clone()));
            }
            if n.background > 0 {
                facts.push(("Background", format!("{} shells or monitors", n.background)));
            }
            if let Some(used) = n.ctx {
                facts.push(("Context", format!("{used}% used")));
            }
            if !n.worktree.is_empty() {
                facts.push(("Worktree", n.worktree.clone()));
            }
            for ask in data.room.asks.iter().filter(|a| a.from == n.key) {
                out.acts
                    .push(("Open its question".into(), Do::Open(ask.id.clone())));
            }
            if let Some(act) = mute(n) {
                out.acts.push((mute_title(n), act));
            }
            if (n.you || n.lead) && handoff {
                out.acts.push(("Accept handoff".into(), Do::Handoff));
            }
        }
        Item::Agent(n, a) => {
            facts.push(("Work", a.desc.clone()));
            facts.push(("Started by", n.name.clone()));
            if !a.model.is_empty() {
                facts.push(("Model", a.model.clone()));
            }
            facts.push(("State", a.state.clone()));
            if let Some(note) = &a.note {
                facts.push(("Last note", plain_note(note)));
            }
        }
        Item::Room => facts.push(("Lead", "No session has taken the lead.".into())),
        Item::Finished(..) => {}
    }
    out
}

/// This session cannot mute itself, and the dreamer has no session to mute.
pub(super) fn mute(n: &MapNode) -> Option<Do> {
    let other = !n.you && !n.chips.contains(&"Dreamer") && !n.key.starts_with("loose-");
    other.then(|| Do::Mute(n.key.clone()))
}
/// Whom it mutes: a room has more than one session of a vendor. Of a very long name the first
/// words are enough, the card it stands on has the whole of it.
fn mute_title(n: &MapNode) -> String {
    const LONGEST: usize = 40;
    let mut name = String::new();
    for word in n.name.split_whitespace() {
        if !name.is_empty() && name.chars().count() + word.chars().count() >= LONGEST {
            name.push('…');
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
    }
    if n.muted {
        format!("Unmute {name}")
    } else {
        format!("Mute {name} for 1 hour")
    }
}

const FACT_GAP: f32 = 5.;
const ACT: f32 = 32.;
/// A button with a long name on it has a line more.
fn act_height(title: &str, width: f32) -> f32 {
    let room = width - 2. * SIDE - 16.;
    let lines = letters::lines(title, set_in(typeface::ACTION), room).min(4);
    ACT + typeface::ACTION.line * (lines - 1) as f32
}
fn acts_height(d: &Details, width: f32) -> f32 {
    d.acts.iter().map(|(t, _)| act_height(t, width) + 6.).sum()
}

fn fact_height(value: &str, width: f32) -> f32 {
    let lines = letters::lines(value, set_in(typeface::BODY), width - 2. * SIDE);
    LINE + typeface::BODY.line * lines as f32 + FACT_GAP
}

/// How much an open card grows.
pub(super) fn details_height(d: &Details, width: f32) -> f32 {
    let facts: f32 = d.facts.iter().map(|(_, v)| fact_height(v, width)).sum();
    8. + facts + acts_height(d, width) + 6.
}

/// The facts, drawn inside the card from `top` on.
fn draw_details(mut face: El, d: &Details, top: f32, width: f32, p: Palette) -> El {
    face = face.child(area(SIDE, top, width - 2. * SIDE, 1.).fill(c(p.dim, 0.28)));
    let mut y = top + 8.;
    for (name, value) in &d.facts {
        let tall = fact_height(value, width);
        face = face
            .child(line_in(
                (*name).into(),
                typeface::CAPTION,
                p.dim,
                SIDE,
                y,
                width - 2. * SIDE,
            ))
            .child(
                styled_label(value.clone(), typeface::BODY, p.fg)
                    .absolute(SIDE, y + LINE)
                    .size(width - 2. * SIDE, tall - LINE - FACT_GAP)
                    .wrap(),
            );
        y += tall;
    }
    face.child(
        area(0., top, width, (y - top).max(1.))
            .key("map-detail")
            .a11y_hidden(),
    )
}

/// The buttons of an open card, in the map's own points: they lie over the card, whose face is a
/// button itself.
pub(super) fn act_buttons(
    b: &Placed,
    d: &Details,
    stamp: u64,
    p: Palette,
    reduced: bool,
) -> Vec<El> {
    let mut next = b.y + b.h - 6. - acts_height(d, b.w);
    d.acts
        .iter()
        .enumerate()
        .map(|(i, (title, act))| {
            let act = act.clone();
            let (y, tall) = (next, act_height(title, b.w));
            next += tall + 6.;
            let name = styled_label(title.clone(), typeface::ACTION, p.accent);
            let button = soft::raised(
                area(b.x + SIDE, y, b.w - 2. * SIDE, tall)
                    .radius(12.)
                    .continuous_corners(),
                p,
                0.4,
            )
            .center()
            .key(format!("map-act-{i}"))
            .role("button")
            .label(title.clone())
            .focusable(true)
            .child(
                name.w(b.w - 2. * SIDE - 16.)
                    .wrap()
                    .align(rune::Align::Center),
            )
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    s.map_do(&act)
                }
            });
            if reduced {
                button.instant_changes()
            } else {
                button.press_scale(0.972)
            }
        })
        .collect()
}

// ---------------------------------------------------------------- faces

fn line_in(words: String, role: typeface::Style, ink: u32, x: f32, y: f32, w: f32) -> El {
    styled_label(words, role, ink)
        .absolute(x, y)
        .size(w.max(0.), role.line)
        .truncate()
}

fn chip(x: f32, y: f32, word: &str, hot: bool, p: Palette) -> El {
    let (fill, ink) = if hot {
        (c(soft::TANGERINE, 1.), soft::INK_ON_TANGERINE)
    } else {
        (c(p.bg, 0.85), p.fg)
    };
    area(x, y, chip_width(word), 16.)
        .radius(8.)
        .fill(fill)
        .center()
        .child(styled_label(word, typeface::CAPTION, ink))
}

fn outline(b: &Placed, radius: f32) -> El {
    area(-2., -2., b.w + 4., b.h + 4.)
        .radius(radius + 2.)
        .continuous_corners()
        .border(2., c(soft::TANGERINE, 1.))
        .a11y_hidden()
}

/// The card of a node. Only the node the owner is on, and the one
/// that gets the next task, have an outline.
fn card(b: &Placed, on: bool, p: Palette) -> El {
    let mut face = soft::raised(
        area(b.x, b.y, b.w, b.h).radius(12.).continuous_corners(),
        p,
        0.45,
    );
    if on {
        face = face.child(outline(b, 12.));
    }
    face
}

pub(super) fn room_card(b: &Placed, on: bool, p: Palette) -> El {
    let w = b.w - 16.;
    card(b, on, p)
        .child(line_in("Room".into(), typeface::VALUE, p.fg, SIDE, 5., w))
        .child(line_in(
            "No lead".into(),
            typeface::CAPTION,
            p.dim,
            SIDE,
            STRIP + 5.,
            w,
        ))
}

/// A bar in the vendor's colour on a quiet track: milestones done.
fn step_bar(x: f32, y: f32, w: f32, done: usize, all: usize, ink: u32, p: Palette) -> El {
    let part = w * done as f32 / all.max(1) as f32;
    let mut bar = soft::sunk(area(x, y, w, 4.).radius(2.), p).a11y_hidden();
    if part > 0. {
        bar = bar.child(area(0., 0., part, 4.).radius(2.).fill(c(ink, 0.9)));
    }
    bar
}

/// `taken` is the width the count takes from the strip's right end.
#[allow(clippy::too_many_arguments)]
pub(super) fn session_card(
    b: &Placed,
    n: &MapNode,
    taken: f32,
    folded: bool,
    open: Option<&Details>,
    on: bool,
    p: Palette,
) -> El {
    let light = p.look.light();
    let strip = strip_height(n, b.w, taken);
    let next = n.route.as_deref().is_some_and(|r| r.starts_with("next: "));
    let mut face = card(b, on || next, p).child(vendor(&n.provider, 17., p).absolute(8., 5.5));
    let mut right = b.w - taken;
    for word in chips(n, b.w).into_iter().rev() {
        right -= chip_width(word);
        face = face.child(chip(
            right,
            6.,
            word,
            matches!(word, "Lead" | "Asks you"),
            p,
        ));
        right -= 4.;
    }
    // One that is away, or that may not take work, steps back.
    let quiet = n.act == Act::Away || n.muted;
    face = face.child(
        styled_label(
            n.name.clone(),
            typeface::VALUE,
            if quiet { p.dim } else { p.fg },
        )
        .absolute(TITLE_X, 5.)
        .size(
            title_room(n, b.w, taken).max(0.),
            strip - STRIP + typeface::VALUE.line,
        )
        .wrap()
        .max_lines(2),
    );
    if folded {
        return face;
    }
    if let Some(wide) = at_rest(n, b.w, taken) {
        face = face.child(line_in(
            n.state.clone(),
            typeface::CAPTION,
            p.dim,
            right - wide,
            7.,
            wide,
        ));
        return match open {
            Some(d) => draw_details(face, d, strip, b.w, p),
            None => face,
        };
    }
    let room = b.w - 2. * SIDE;
    let mut y = strip + BODY_TOP;
    for row in rows(n, b.w) {
        let tall = row.height();
        let one = |words: String, ink: u32| line_in(words, typeface::CAPTION, ink, SIDE, y, room);
        face = match row {
            Row::State => {
                let beside = n.ctx.filter(|_| b.w >= WIDE);
                let room = if beside.is_some() { b.w * 0.6 } else { room };
                let kind = format!("{} · ", model_words(n));
                let wide = letters::width(&kind, set_in(typeface::CAPTION)).min(room * 0.72);
                let ink = if n.act == Act::Working {
                    p.accent
                } else {
                    p.fg
                };
                let mut face = face
                    .child(line_in(kind, typeface::CAPTION, p.dim, SIDE, y, wide + 1.))
                    .child(line_in(
                        n.state.clone(),
                        typeface::CAPTION,
                        ink,
                        SIDE + wide,
                        y,
                        room - wide,
                    ));
                if let Some(used) = beside {
                    face = context(face, used, b.w * 0.64, y, b.w * 0.36 - SIDE, p);
                }
                face
            }
            Row::Context(used) => context(face, used, SIDE, y, room, p),
            Row::Step(step, done) => {
                let count = done.map(|(done, all)| format!("{done} of {all}"));
                let wide = count.as_deref().map_or(0., |words| {
                    letters::width(words, set_in(typeface::CAPTION)).ceil() + 1.
                });
                let mut face = face.child(line_in(
                    step,
                    typeface::CAPTION,
                    p.fg,
                    SIDE,
                    y,
                    room - wide - 6.,
                ));
                if let (Some(words), Some((done, all))) = (count, done) {
                    face = face
                        .child(line_in(
                            words,
                            typeface::CAPTION,
                            p.dim,
                            SIDE + room - wide,
                            y,
                            wide,
                        ))
                        .child(step_bar(
                            SIDE,
                            y + LINE + 2.,
                            room,
                            done,
                            all,
                            vendor_ink(&n.provider, light),
                            p,
                        ));
                }
                face
            }
            Row::Next(words) => face.child(one(words, p.accent)),
            Row::Task(words) => face.child(one(words, p.fg)),
            Row::Note(words) | Row::More(words) => face.child(one(words, p.dim)),
        };
        y += tall;
    }
    match open {
        Some(d) => draw_details(face, d, y + BODY_BOTTOM - 2., b.w, p),
        None => face,
    }
}

/// "context 19%" and its bar.
fn context(face: El, used: u8, x: f32, y: f32, w: f32, p: Palette) -> El {
    let words = format!("context {used}%");
    let wide = letters::width(&words, set_in(typeface::CAPTION)).ceil() + 1.;
    face.child(soft::gauge(w - wide - 8., 4., Some(used), p).absolute(x, y + 5.))
        .child(line_in(
            words,
            typeface::CAPTION,
            p.dim,
            x + w - wide,
            y,
            wide,
        ))
}

pub(super) fn agent_card(
    b: &Placed,
    _n: &MapNode,
    a: &MapAgent,
    open: Option<&Details>,
    on: bool,
    p: Palette,
) -> El {
    let face = soft::raised(
        area(b.x, b.y, b.w, b.h).radius(11.).continuous_corners(),
        p,
        0.35,
    );
    let lines = desc_lines(&a.desc, b.w - 20.);
    let meta = if a.model.is_empty() {
        a.state.clone()
    } else {
        format!("{} · {}", a.model, a.state)
    };
    let mut face = face
        .child(
            styled_label(a.desc.clone(), typeface::ACTION, p.fg)
                .absolute(11., 6.)
                .size(b.w - 19., typeface::ACTION.line * lines as f32)
                .wrap()
                .max_lines(2),
        )
        .child(line_in(
            meta,
            typeface::CAPTION,
            if a.act == Act::Working {
                p.accent
            } else {
                p.dim
            },
            11.,
            6. + typeface::ACTION.line * lines as f32,
            b.w - 17.,
        ));
    if let Some(d) = open {
        face = draw_details(face, d, agent_height(a, b.w) - 2., b.w, p);
    }
    if on {
        face = face.child(outline(b, 11.));
    }
    face
}

pub(super) fn finished_card(b: &Placed, done: usize, shown: bool, on: bool, p: Palette) -> El {
    let words = if shown {
        format!("Hide {done} finished")
    } else {
        format!("+{done} finished")
    };
    let face = soft::sunk(area(b.x, b.y, b.w, b.h).radius(11.).continuous_corners(), p)
        .center()
        .child(styled_label(words, typeface::ACTION, p.dim));
    if on {
        face.border(2., c(soft::TANGERINE, 1.))
    } else {
        face
    }
}

//! Agents, Changes, Threads and what stands behind a dream: rows that say what a thing is by a
//! small mark, and what it was, what proves it and who said it in quiet words.
use super::super::title_line::amber;
use super::*;
use crate::nav::Spot;
use crate::theme::chat;
use csr_engine::companion::bridge_view::map::MapMessage;
use csr_engine::companion::render::instrument::{
    page_facts::{Change, Need, Sign, Stage, Worker},
    time_label, RiverKind,
};

static COMMIT: Icon = glyph!(
    "commit",
    "M2 12H8M16 12H22M16 12A4 4 0 1 1 8 12A4 4 0 1 1 16 12"
);
static WRITE: Icon = glyph!("write", "M4 20L5 15L16 4L20 8L9 19L4 20M13 7L17 11");
static SAID: Icon = glyph!("said", "M10 7H5V13H9Q9 16 6 17M19 7H14V13H18Q18 16 15 17");
static ROOM_MADE: Icon = glyph!("compact", "M4 10H10V4M20 14H14V20M10 10L3 3M14 14L21 21");
static PERSON: Icon = glyph!(
    "person",
    "M16 7a4 4 0 1 1-8 0a4 4 0 1 1 8 0M4 21v-2a8 6 0 0 1 16 0v2"
);
static RISK: Icon = glyph!("risk", "M12 4L22 20H2ZM12 10V14.5M12 17.2V17.4");
static ADDED: Icon = glyph!("added", "M12 5V19M5 12H19");
static REMOVED: Icon = glyph!("removed", "M5 12H19");
static CHANGED: Icon = glyph!("changed", "M4 8H19L15 4M20 16H5L9 20");
static ALERT: Icon = glyph!(
    "alert",
    "M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12M12 7V13M12 16.2V16.4"
);

const MARK: f32 = 18.;
const PAD: f32 = 13.;
/// Finished agents that show before "+N more".
const DONE: usize = 5;

/// The inks of the marks, on the light ground and on the dark one. Marks, not words.
fn tint(name: &str, p: Palette) -> u32 {
    let (light, dark) = match name {
        "dream" => (0x9a5a00, 0xf0b35c),
        "commit" | "added" => (0x1d7350, 0x7fd3a8),
        "write" | "changed" => (0x2f62a6, 0x8fb8f5),
        "prompt" => (0x8a2f6b, 0xe79bcb),
        "risk" => (0xa3401c, 0xffa27a),
        _ => (p.dim, p.dim),
    };
    if p.look.light() {
        light
    } else {
        dark
    }
}
fn mark(name: &'static str, glyph: &'static Icon, p: Palette) -> El {
    el().size(MARK, MARK)
        .key(format!("kind-{name}"))
        .child(icon(glyph, MARK).color(c(tint(name, p), 1.)))
        .a11y_hidden()
}
/// A thread's mark, by what the row is about.
fn kind_mark(kind: RiverKind, risk: bool, p: Palette) -> El {
    let (name, glyph) = match kind {
        _ if risk => ("risk", &RISK),
        RiverKind::Dream => ("dream", symbol(3)),
        RiverKind::Commit => ("commit", &COMMIT),
        RiverKind::Write => ("write", &WRITE),
        RiverKind::Prompt => ("prompt", &SAID),
        RiverKind::Compact => ("compact", &ROOM_MADE),
        RiverKind::Agent => ("agent", &PERSON),
        RiverKind::Other => ("other", symbol(8)),
    };
    mark(name, glyph, p)
}

/// A close row: a mark at the left, the words beside it. One that a press opens stands out of the
/// page; the others lie flat on it, so that nothing looks like a button and is none.
fn slip(w: f32, p: Palette, live: bool, mark: El, words: El) -> El {
    let line = row()
        .w(w - 2. * PAD)
        .gap(11.)
        .child(mark)
        .child(col().w(w - 2. * PAD - MARK - 11.).gap(3.).child(words));
    let face = if live {
        paper(w, p)
    } else {
        let flat = col().w(w).radius(19.).continuous_corners();
        flat.border(1., c(p.dim, 0.16))
    };
    face.padding(PAD).child(line)
}
/// The Bridge note that Threads tells in a line, in full; the Bridge page when it is not there.
fn open_note(s: &mut State, note: &crate::reader::Item) {
    let local = s.pane.native_room_id() == Some(note.room_id.as_str());
    let opened = if !local {
        false
    } else if note.file.is_some() {
        let turns = s
            .pane
            .edition
            .map
            .room
            .turns
            .iter()
            .filter(|turn| turn.messages.iter().any(|m| note.ids.contains(&m.item_id)))
            .map(|t| t.id.clone())
            .collect::<Vec<_>>();
        s.pane.native_open_turn_group(&turns)
    } else {
        note.ids
            .first()
            .is_some_and(|id| s.pane.native_open_turn(id))
    };
    if opened {
        s.finish("open turn")
    } else {
        s.navigate(5, "g")
    }
}

fn room_message<'a>(s: &'a State, note: &crate::reader::Item) -> Option<&'a MapMessage> {
    if s.pane.native_room_id() != Some(note.room_id.as_str()) {
        return None;
    }
    s.pane
        .edition
        .map
        .room
        .turns
        .iter()
        .flat_map(|t| &t.messages)
        .find(|m| note.ids.contains(&m.item_id))
}

pub(super) fn note_event(s: &State, at: usize) -> bool {
    let note = &s.reader.rows[at];
    note.event || room_message(s, note).is_some_and(|m| m.event)
}
/// The words of a row that opens when it is pressed: two lines of it until then.
fn told(caption: &str, line: &str, open: bool, p: Palette) -> El {
    let body = words(tiles::unmarked(line), typeface::BODY, p.fg);
    col()
        .w_full()
        .gap(3.)
        .child(words(caption, typeface::ACTION, p.dim))
        .child(if open { body } else { body.max_lines(2) })
}
fn chosen(s: &State, index: usize, line: &str) -> bool {
    s.chosen
        .as_ref()
        .is_some_and(|(i, t)| *i == index && t == line)
}
/// Whether a row in `w` holds more than the two lines it shows.
fn longer(w: f32, text: &str) -> bool {
    let room = w - 2. * PAD - MARK - 11.;
    letters::lines(&tiles::unmarked(text), set_in(typeface::BODY), room) > 2
}
/// A press opens a row that says `more` than it shows, and closes it again. A row that is whole
/// is no button: nothing would open.
fn opens(
    s: &State,
    card: El,
    (index, line): (usize, &str),
    more: bool,
    p: Palette,
    reduced: bool,
) -> El {
    let card = card.key(format!("story-{index}"));
    if !more {
        return card;
    }
    let (stamp, text, open) = (s.stamp, line.to_owned(), chosen(s, index, line));
    let btn = button(card, line, p, reduced).on_press(move |s: &mut State| {
        if s.stamp == stamp {
            s.chosen = (!open).then(|| (index, text.clone()));
            s.draw("toggle reading")
        }
    });
    if reduced {
        btn
    } else {
        btn.reflow_motion(Spring::new(0.36, 0.1))
    }
}

/// One row of Threads: its mark, who and when, and what was said. `at` is its place in its own
/// list, the Bridge's notes or the session's timeline: newer notes between the rows of the
/// timeline do not change which handoff a press opens.
pub(super) fn thread(
    s: &State,
    (bridge, at): (bool, usize),
    (first, last): (bool, bool),
    w: f32,
    p: Palette,
    reduced: bool,
) -> El {
    let timeline = &s.pane.edition.timeline;
    if bridge {
        let r = &s.reader.rows[at];
        let when = time_label(r.at, s.now());
        let local = s.pane.native_room_id() == Some(r.room_id.as_str());
        let map = &s.pane.edition.map;
        let node = local
            .then(|| map.node(csr_engine::bridge::team::bare(&r.session)))
            .flatten();
        let own = node.is_some_and(|n| n.you) && r.agent_id.is_none();
        let name = if own {
            "You"
        } else {
            node.map_or(&r.author, |n| &n.name)
        };
        let who = if r.agent_id.is_some() {
            format!("{name} · {}", r.agent.as_deref().unwrap_or("Subagent"))
        } else {
            name.to_owned()
        };
        let to = r
            .recipient
            .as_deref()
            .map(csr_engine::bridge::team::bare)
            .map_or_else(String::new, |id| {
                local.then(|| map.node(id)).flatten().map_or_else(
                    || csr_engine::bridge::item::short_sid(id),
                    |n| {
                        if n.you {
                            "You".into()
                        } else {
                            n.name.clone()
                        }
                    },
                )
            });
        let message = MapMessage {
            who,
            provider: r.provider.clone(),
            text: r.summary.clone(),
            clock: when.clone(),
            to,
            you: own,
            ..Default::default()
        };
        let recorded = room_message(s, r);
        let status = recorded.map_or_else(
            || {
                if r.state.is_empty() {
                    r.mood.to_owned()
                } else {
                    r.state.clone()
                }
            },
            |m| m.status.clone(),
        );
        let status = format!("{status} · {}", r.room);
        let label = chat::label(&message, &status);
        let event = note_event(s, at);
        let card = if event {
            let text = recorded
                .filter(|m| m.event)
                .map_or(r.summary.as_str(), |m| &m.text);
            chat::divider(&format!("{text} · {when}"), w, p)
        } else {
            chat::bubble(&message, &status, first, last, at, w, p)
        };
        let (stamp, note) = (s.stamp, r.clone());
        let card = card.key(format!("note-{at}"));
        if event && r.ids.is_empty() {
            return card.label(&label);
        }
        return button(card, &label, p, reduced).on_press(move |s: &mut State| {
            if s.stamp == stamp {
                open_note(s, &note)
            }
        });
    }
    let r = &timeline[at];
    if r.kind == RiverKind::Compact {
        return col().w(w).key(format!("story-{at}")).child(
            chat::divider(&format!("{} · {}", r.line, r.time_label(s.now())), w, p)
                .key("event-compact"),
        );
    }
    let caption = format!("{}  {}", r.time_label(s.now()), r.mood());
    let open = r.thread.is_none() && chosen(s, at, &r.line);
    let said = told(caption.trim(), &r.line, open, p);
    let risk = r.lead == "! ";
    let more = r.thread.is_none() && longer(w, &r.line);
    // The page that has the whole of it.
    let to = match r.kind {
        _ if more || r.thread.is_some() => None,
        _ if risk => Some(Spot::Tab(1)),
        RiverKind::Commit | RiverKind::Write => Some(Spot::Tab(1)),
        RiverKind::Dream => Some(Spot::Tab(3)),
        _ => None,
    };
    let live = more || to.is_some() || r.thread.is_some();
    let card = slip(w, p, live, kind_mark(r.kind, risk, p), said);
    let stamp = s.stamp;
    if let Some(to) = to {
        let card = card.key(format!("story-{at}"));
        return button(card, &r.line, p, reduced).on_press(move |s: &mut State| {
            if s.stamp == stamp {
                s.go(to.clone())
            }
        });
    }
    if r.thread.is_none() {
        return opens(s, card, (at, &r.line), more, p, reduced);
    }
    button(card, "Open handoff", p, reduced).on_press(move |s: &mut State| {
        if s.stamp == stamp {
            s.pane.edition_handoff(at);
            s.finish("handoff")
        }
    })
}
/// One change: where, what it is now, what it was, and the commit that proves it.
pub(super) fn change(s: &State, index: usize, w: f32, p: Palette, reduced: bool, v: &Change) -> El {
    let (name, glyph) = match v.sign {
        Sign::Added => ("added", &ADDED),
        Sign::Removed => ("removed", &REMOVED),
        Sign::Risk => ("risk", &RISK),
        Sign::Changed => ("changed", &CHANGED),
    };
    let open = chosen(s, index, &v.now);
    let mut words_in = told(&v.place, &v.now, open, p);
    if !v.was.is_empty() {
        let was = words(
            format!("Was: {}", tiles::unmarked(&v.was)),
            typeface::BODY,
            p.dim,
        );
        words_in = words_in.child(if open { was } else { was.max_lines(2) });
    }
    let (proof, ink) = match &v.commit {
        Some(id) => (format!("Commit {id}"), p.dim),
        None => ("Unverified".into(), amber(p)),
    };
    words_in = words_in.child(words(proof, typeface::CAPTION, ink));
    let more = longer(w, &v.now) || longer(w, &format!("Was: {}", v.was));
    // A row that is whole opens what proves it, the commits; one that nothing proves lies flat.
    let proved = !more && v.commit.is_some();
    let card = slip(w, p, more || proved, mark(name, glyph, p), words_in);
    if proved {
        let stamp = s.stamp;
        let card = card.key(format!("story-{index}"));
        return button(card, &v.now, p, reduced).on_press(move |s: &mut State| {
            if s.stamp == stamp {
                s.go(Spot::Log)
            }
        });
    }
    opens(s, card, (index, &v.now), more, p, reduced)
}

/// What stands behind the dream on its page: how sure the dreamer is, the thread, the source.
pub(super) fn dream_proof(d: &serde_json::Value) -> Option<String> {
    let text = |key: &str| d[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let mut bits = vec![];
    if let Some(n) = d["confidence"].as_f64().filter(|n| n.is_finite()) {
        bits.push(format!("Confidence {n:.2}"));
    }
    bits.extend(text("thread").map(str::to_owned));
    bits.extend(text("receipt").map(|r| format!("From {}", r.trim_start_matches('⌗'))));
    let mut proof = bits.join("  ·  ");
    if let Some(usage) = csr_engine::companion::dreams::look_token_line(d) {
        if !proof.is_empty() {
            proof.push('\n');
        }
        proof.push_str(&usage);
    }
    (!proof.is_empty()).then_some(proof)
}

#[cfg(test)]
#[test]
fn dream_proof_shows_the_look_token_counts_when_available() {
    let row = serde_json::json!({"usage":{"input_tokens":4000,"output_tokens":100,
        "cache_read_input_tokens":38000}});
    assert_eq!(
        dream_proof(&row).as_deref(),
        Some("This look: 4.1k new, 38k from cache")
    );
    assert_eq!(dream_proof(&serde_json::json!({"usage":{}})), None);
}

fn worker(w: f32, p: Palette, v: &Worker) -> El {
    let ink = match v.stage {
        Stage::Working => p.accent,
        _ => p.dim,
    };
    let name = if v.name.is_empty() {
        "Agent"
    } else {
        v.name.as_str()
    };
    let mut said = col()
        .w(w - MARK - 11.)
        .gap(2.)
        .child(
            words(
                name,
                typeface::VALUE,
                if v.stage == Stage::Done { p.dim } else { p.fg },
            )
            .max_lines(2),
        )
        .child(words(&v.state, typeface::ACTION, ink));
    if !v.note.is_empty() {
        said = said.child(words(&v.note, typeface::CAPTION, p.dim).max_lines(2));
    }
    row()
        .w(w)
        .gap(11.)
        .child(vendor(&v.provider, MARK, p))
        .child(said)
}
fn group(w: f32, p: Palette, title: &str, list: &[Worker]) -> El {
    let mut card = paper(w, p)
        .padding(PAD)
        .gap(11.)
        .child(words(title, typeface::ACTION, p.dim));
    let live = list.iter().filter(|v| v.stage != Stage::Done);
    let done = list.iter().filter(|v| v.stage == Stage::Done);
    let hidden = done.clone().count().saturating_sub(DONE);
    for v in live.chain(done.take(DONE)) {
        card = card.child(worker(w - 2. * PAD, p, v));
    }
    if hidden > 0 {
        let more = format!("+{hidden} more finished");
        card = card.child(words(more, typeface::CAPTION, p.dim));
    }
    card
}
const SERVICE: typeface::Style = typeface::ACTION;
fn service_words(s: &State) -> Option<String> {
    let need = s.pane.edition.facts.service.as_ref()?;
    Some(format!("{} {}", need.what, need.step))
}
/// How high the line about the background service stands in `w`; 0 while the service runs.
pub(in super::super) fn service_height(s: &State, w: f32) -> f32 {
    service_words(s).map_or(0., |said| {
        let room = w - 2. * PAD - MARK - 9.;
        letters::lines(&said, set_in(SERVICE), room) as f32 * SERVICE.line + 18.
    })
}
/// The background service is down: said first on Home and on Usage, with what to do.
pub(in super::super) fn service(s: &State, w: f32, p: Palette) -> Option<El> {
    let said = service_words(s)?;
    let tall = service_height(s, w);
    let room = w - 2. * PAD - MARK - 9.;
    let line = styled_label(said.clone(), SERVICE, p.fg)
        .absolute(PAD + MARK + 9., 9.)
        .size(room, tall - 18.)
        .wrap();
    let wash = if p.opaque { p.chip } else { soft::TANGERINE };
    Some(
        el().size(w, tall)
            .key("service-line")
            .role("status")
            .label(said)
            .radius(13.)
            .continuous_corners()
            .fill(c(
                wash,
                match (p.opaque, p.look.light()) {
                    (true, _) => 1.,
                    (_, true) => 0.16,
                    _ => 0.22,
                },
            ))
            .child(
                icon(&ALERT, MARK)
                    .color(c(amber(p), 1.))
                    .absolute(PAD, 8.)
                    .a11y_hidden(),
            )
            .child(line),
    )
}

/// What else is wrong and waits for a person, each with the step that clears it.
pub(super) fn needs(w: f32, p: Palette, list: &[Need]) -> Option<El> {
    if list.is_empty() {
        return None;
    }
    let mut card = paper(w, p)
        .padding(PAD)
        .gap(9.)
        .key("needs-you")
        .role("group")
        .label("Needs you")
        .child(words("Needs you", typeface::ACTION, amber(p)));
    for need in list {
        let mut said = col().w(w - 2. * PAD - MARK - 11.).gap(1.).child(words(
            &need.what,
            typeface::VALUE,
            p.fg,
        ));
        if !need.step.is_empty() {
            said = said.child(words(&need.step, typeface::BODY, p.dim));
        }
        let mark = icon(&ALERT, MARK).color(c(amber(p), 1.)).a11y_hidden();
        card = card.child(row().w(w - 2. * PAD).gap(11.).child(mark).child(said));
    }
    Some(card)
}

/// Who works now: the subagents of this session, the Bridge's workers, and the others'.
pub(super) fn agents(s: &State, w: f32, p: Palette, reduced: bool, note: &str) -> El {
    let crew = &s.pane.edition.facts.crew;
    // The room's own count, without the sessions: this page is about who works for them.
    let mut count = s.pane.edition.facts.count;
    count.sessions = 0;
    if count.workers + count.subagents == 0 {
        // The Bridge is off: this session's own record alone knows them.
        let live = crew.mine.iter().filter(|v| v.stage != Stage::Done);
        count.subagents = live.count();
    }
    let meta = match count.workers + count.subagents {
        0 => String::new(),
        _ => count.people(),
    };
    let mut root = col().w(w).gap(11.).child(heading(w, p, 8, "Agents", &meta));
    if !note.is_empty() {
        root = root.child(block(w, p, "", note));
    }
    if !crew.mine.is_empty() {
        root = root.child(group(w, p, "Agents of this session", &crew.mine));
    }
    if !crew.runs.is_empty() {
        root = root.child(group(w, p, "Bridge workers in this room", &crew.runs));
    }
    if !crew.others.is_empty() {
        root = root.child(group(w, p, "Agents of the other sessions", &crew.others));
    }
    if crew.api > 0 {
        let line = format!("{} on the API, outside this room", crew.api);
        root = root.child(block(w, p, "", &line));
    }
    root.child(action(
        s,
        w,
        p,
        reduced,
        "agents-bridge",
        "See them on Bridge",
        false,
        |s| s.navigate(5, "g"),
    ))
}

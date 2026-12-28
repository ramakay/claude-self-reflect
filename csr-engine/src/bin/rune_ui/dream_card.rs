use super::*;
use serde_json::Value;

// Every preview and its expanded cover use the same motif, sky and orbit.
fn motif(d: &Value) -> [f32; 4] {
    let text = format!(
        "{} {}",
        d["title"].as_str().unwrap_or(""),
        d["line"].as_str().unwrap_or("")
    )
    .to_lowercase();
    let seed = d["id"]
        .as_str()
        .unwrap_or("")
        .bytes()
        .fold(2166136261u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(16777619)
        });
    let groups: [&[&str]; 5] = [
        &["database", "query", "index", "storage", "rows", "cache"],
        &["test", "verif", "check", "proof", "assert", "audit"],
        &["search", "retriev", "lookup", "find", "recall"],
        &["bridge", "agent", "thread", "handoff", "session"],
        &["speed", "latency", "usage", "memory", "quota", "benchmark"],
    ];
    let kind = groups
        .iter()
        .position(|g| g.iter().any(|word| text.contains(word)))
        .unwrap_or(5);
    [
        kind as f32,
        (seed % 997) as f32 / 997.,
        ((seed >> 12) % 997) as f32 / 997.,
        if d["answer"].is_null() { 0. } else { 1. },
    ]
}
fn art(s: &State, d: &Value, w: f32, h: f32, reduced: bool, p: Palette) -> El {
    let m = motif(d);
    let base = area(0., 0., w, h)
        .fill(c(0x182440, 1.))
        .center()
        .child(icon(symbol(3), 40.).color(c(0xe3f4ff, 1.)));
    let animate =
        !reduced && !p.opaque && m[3] == 0. && std::env::var_os("CSR_RUNE_STILL").is_none();
    // The first of the four is 1 for a small preview, which no page shows now.
    let moves = [0., if animate { 1. } else { 0. }, 0., 0.];
    let shader = rune::ElementShader::new(include_str!("dream_card.wgsl"))
        .uniform_vec4(m)
        .uniform_vec4(moves);
    let sky = base.shader(s.artwork(shader, animate));
    let fog = el().absolute(0., h - 58.).w(w).h_full();
    let fog = if p.opaque {
        fog.fill(c(0x182440, 1.))
    } else {
        fog.backdrop_blur(17.)
            .gradient(c(0x101831, 0.42), c(0x101831, 0.76))
            .mask_fade_y(0.13, 0.)
    };
    el().absolute(0., 0.)
        .w(w)
        .h_full()
        .a11y_hidden()
        .child(sky)
        .child(fog)
}
static PREV: Icon = glyph!("dream-previous", "M15 5L8 12L15 19");
static NEXT: Icon = glyph!("dream-next", "M9 5L16 12L9 19");
/// The step to the next dream or back: a word and its arrow, at the page's edge.
fn neighbor(s: &State, p: Palette, reduced: bool, step: isize) -> El {
    const WIDE: f32 = 132.;
    const TALL: f32 = 44.;
    let prev = step < 0;
    let (key, title, mark) = if prev {
        ("dream-previous", "Previous", &PREV)
    } else {
        ("dream-next", "Next", &NEXT)
    };
    let base = el().size(WIDE, TALL).radius(14.).key(key);
    let said = |text: &str, ink: u32| {
        if prev {
            styled_label(text, typeface::ACTION, ink).absolute(24., 14.)
        } else {
            ends_at(text, typeface::ACTION, ink, WIDE - 24., 14., WIDE - 30.)
        }
    };
    let arrow = |ink: u32, alpha: f32| {
        icon(mark, 17.)
            .absolute(if prev { 2. } else { WIDE - 19. }, 13.5)
            .color(c(ink, alpha))
            .a11y_hidden()
    };
    let Some(n) = s.deck.neighbor(step) else {
        return base
            .child(arrow(p.dim, 0.4))
            .child(said(title, p.dim).opacity(0.55))
            .label(format!("{title} unavailable"));
    };
    let d = &s.deck.cards[n];
    let stamp = s.stamp;
    let asked = !d["answer"].is_null();
    let word = match (asked, prev) {
        (false, _) => title.to_owned(),
        (true, true) => format!("{title} · Reviewed"),
        (true, false) => format!("Reviewed · {title}"),
    };
    let card = base.child(arrow(p.accent, 1.)).child(said(&word, p.fg));
    button(
        card,
        &format!(
            "{title} dream, {}{}",
            if asked { "reviewed, " } else { "" },
            d["line"].as_str().unwrap_or("")
        ),
        p,
        reduced,
    )
    .on_press(move |s: &mut State| {
        if s.stamp == stamp {
            s.turn_dream(step)
        }
    })
}
pub(super) fn page(s: &State, w: f32, p: Palette, reduced: bool, d: &Value) -> El {
    let asked = !d["answer"].is_null();
    let count = s.deck.cards.len();
    let heading = heading(w, p, 3, "Dreams", &format!("{} of {count}", s.deck.page()));
    let title = d["line"].as_str().unwrap_or("");
    let h = (w * 0.17).clamp(76., 86.);
    let status = match d["answer"].as_str() {
        Some("ask_claude") => "Not confirmed",
        Some("sent") => "Sent",
        Some(_) => "Reviewed",
        None => s.pane.edition.reader,
    };
    let soft_look = p.look.soft();
    let mut info = col()
        .w(w)
        .padding(16.)
        .gap(6.)
        .child(over_art(
            words(
                status,
                typeface::ACTION,
                if asked { 0xb9cbea } else { 0xe7f2ff },
            ),
            p,
            0.78,
        ))
        .child(over_art(
            words(
                title,
                typeface::HEADING,
                if asked { 0xd4dbea } else { 0xffffff },
            ),
            p,
            0.75,
        ));
    // How sure it is and where it comes from, then the four answers: as on Home.
    if let Some(proof) = pages::dream_proof(d) {
        let ink = if soft_look { 0xb7c6be } else { 0xd4dbea };
        // A date stays on one line.
        let line = words(tiles::shown(&proof), typeface::ACTION, ink).key("dream-proof");
        info = info.child(over_art(line, p, 0.78));
    }
    if !asked {
        let ink = if soft_look {
            tiles::DREAM_INK
        } else {
            dream_actions::OVER_ART
        };
        let place = dream_actions::Place {
            prefix: "",
            press: |s, _, key| s.answer_dream(key),
        };
        let room = w - 32.;
        let answers = dream_actions::row(s, d, [0., 0., room], ink, reduced, place);
        info = info.child(el().size(room, dream_actions::ROW).child(answers));
    }
    let card = col()
        .w(w)
        .key("expanded-story")
        .radius(20.)
        .continuous_corners()
        .clip_rounded(20.)
        .fill(c(if p.look.soft() { 0x1b2922 } else { 0x182440 }, 1.));
    let card = if p.look.soft() {
        card.child(el().size(w, h).child(tiles::night_picture(w, h, 1.)))
    } else {
        card.child(art(s, d, w, h + 30., reduced, p).key("expanded-art"))
            .child(el().size(w, h))
    };
    let card = card.child(info);
    let mut list =
        col()
            .w(w)
            .gap(11.)
            .child(heading)
            .child(flight(card, 3, reduced || p.look.soft()));
    if let Some(setting) = super::focus::what_if_setting(s, w, p, reduced) {
        list = list.child(setting);
    }
    let half = (w - 8.) / 2.;
    if count > 1 {
        list = list.child(
            row()
                .w(w)
                .child(neighbor(s, p, reduced, -1))
                .child(el().size(1., 1.).grow(1.))
                .child(neighbor(s, p, reduced, 1)),
        )
    }
    // Right under the card: what the last press did, and the way back from it.
    let ink = dream_actions::on_ground(p);
    if let Some(note) = dream_actions::note_line(s, [6., 0., w - 12.], ink) {
        let tall = dream_actions::note_height(s, w - 12.);
        list = list.child(el().size(w, tall).child(note));
    }
    if let Some(way) = rsi::count::on_page(s, d, w, p) {
        list = list.child(way)
    }
    if asked {
        if let Some((_, draft)) = &s.deck.review {
            list = list.child(block(w, p, "Review draft", draft)).child(
                row()
                    .w(w)
                    .gap(8.)
                    .child(action(
                        s,
                        half,
                        p,
                        reduced,
                        "cancel-repeat",
                        "Cancel",
                        false,
                        |s| s.answer_dream("cancel"),
                    ))
                    .child(action(
                        s,
                        half,
                        p,
                        reduced,
                        "confirm-repeat",
                        "Prepare draft",
                        true,
                        |s| s.answer_dream("repeat"),
                    )),
            );
        } else if !s.pane.native_asks_in_prompt() {
            list = list.child(action(
                s,
                w,
                p,
                reduced,
                "dream-repeat",
                "Re-ask",
                true,
                |s| s.answer_dream("review"),
            ));
        }
    }
    if let Some(note) = &s.pane.edition.note {
        list = list.child(block(w, p, "", note))
    }
    if let Some(reply) = d["words"]
        .as_str()
        .or_else(|| d["said"].as_str())
        .filter(|t| !t.is_empty())
    {
        list = list.child(block(w, p, "Reply", reply))
    }
    if let Some(note) = d["text"].as_str().filter(|t| !t.is_empty() && *t != title) {
        list = list.child(fold(
            s,
            s.deck.index,
            w,
            p,
            reduced,
            d["title"].as_str().unwrap_or("Reasoning"),
            note,
        ))
    }
    if let Some(gauge) = rsi::gauge::gauge(s, w, p, reduced) {
        list = list.child(gauge)
    }
    list
}

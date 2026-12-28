//! The words of the title bar, on every page. First the conversation's title, as its host shows it,
//! with the icon that copies it. Under it, in quiet words, the name of the work, how full the
//! context is and what waits for you. Beside the title, where there is room, who is in the room.
//! The count is the room's one count (`MapCount`), in the words of the Bridge page. A narrow line
//! drops words in a fixed order: the vendors, the word "context", the name of the work. The
//! percent and what waits stay.
use super::*;
use csr_engine::companion::{bridge_view::map::MapCount, render::instrument::page_facts::Session};

/// The least room the first words get before another word goes.
const NAME: f32 = 60.;
const GAP: &str = "  ·  ";
const TALL: f32 = 18.;
/// The title's row, which is the press area of the title and of its copy icon: 28 points at least,
/// also when it is rounded to the screen's pixels.
const TITLE: f32 = 29.;
/// Where the line under the title starts, below the top of the title's row.
pub(super) const UNDER: f32 = TITLE;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Context,
    Waits,
    Vendors,
}

/// The words after the first ones: 0 says all, 2 the least.
fn parts(v: &Session, count: &MapCount, tight: u8) -> Vec<(Part, String)> {
    let mut out = vec![];
    if let Some(n) = v.percent {
        let words = if tight < 2 {
            format!("{n}% context")
        } else {
            format!("{n}%")
        };
        out.push((Part::Context, words));
    }
    out.extend(count.waits().map(|w| (Part::Waits, w)));
    // Alone in the room, its vendor is no news.
    if tight == 0 && count.by_vendor.iter().sum::<usize>() + count.api > 1 {
        out.push((Part::Vendors, count.vendors()));
    }
    out
}

/// The words that fit after `first` in `room`, and the room `first` gets: none where the others
/// need it all. The vendors stand only beside whole first words.
fn fitted(
    first: &str,
    v: &Session,
    count: &MapCount,
    room: f32,
    wide: impl Fn(&str) -> f32,
) -> (Vec<(Part, String)>, f32) {
    let name = if first.is_empty() { 0. } else { wide(first) };
    for tight in 0..3 {
        let words = parts(v, count, tight);
        let used: f32 = words.iter().map(|(_, w)| wide(w) + wide(GAP)).sum();
        let left = room - used;
        if left > if tight == 0 { name } else { name.min(NAME) } {
            return (words, (name + 1.).min(left));
        }
    }
    (parts(v, count, 2), 0.)
}

/// `text` in `room`, whole or with an ellipsis at its end.
fn cut(text: &str, room: f32, wide: impl Fn(&str) -> f32) -> String {
    if wide(text) <= room {
        return text.to_owned();
    }
    let short = |end: usize| format!("{}…", text[..end].trim_end());
    let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let fits = ends.partition_point(|&end| wide(&short(end)) <= room);
    short(ends[fits.saturating_sub(1)])
}

/// Everything the bar stands for, for a reader that hears it.
fn spoken(v: &Session, count: &MapCount) -> String {
    let mut out = vec![v.title.clone(), v.name.clone()];
    out.extend(v.percent.map(|n| format!("{n}% of the context used")));
    out.push(count.people());
    out.extend(count.waits());
    out.retain(|t| !t.is_empty());
    out.join(", ")
}

fn part(at: f32, (wide, tall): (f32, f32), key: &'static str, label: &str, p: Palette) -> El {
    area(at, 0., wide, tall)
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .radius(6.)
        .hover_fill(c(p.fg, 0.06))
}

/// The title and its copy icon between `x` and `end`, and where they stop. A session without a
/// title has the panel's own name there.
pub(super) fn title(s: &State, x: f32, y: f32, end: f32, p: Palette) -> (El, f32) {
    let v = &s.pane.edition.facts.session;
    let role = typeface::HEADING;
    let wide = |text: &str| letters::width(text, set_in(role));
    let copy = edition_enabled() && !v.id.is_empty();
    let room = end - x - if copy { title_copy::WIDE } else { 0. };
    let own = edition_enabled() && !v.title.is_empty();
    let whole = if own { &v.title } else { "Self-Reflect" };
    let shown = cut(whole, room, wide);
    let span = wide(&shown).ceil() + 1.;
    let words = styled_label(shown, role, p.fg).absolute(0., 5.);
    let words = if own {
        let stamp = s.stamp;
        let label = format!("{whole}. Where the work stands");
        part(0., (span, TITLE), "title-name", &label, p)
            .child(words)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    s.go(crate::nav::Spot::Work)
                }
            })
    } else {
        area(0., 0., span, TITLE).child(words)
    };
    let mut row = area(x, y, end - x, TITLE).key("title-row").child(words);
    if !copy {
        return (row, x + span);
    }
    row = row.child(title_copy::button(s, span, 0., TITLE, p));
    (row, x + span + title_copy::WIDE)
}

/// Who is in the room, beside the title: all of it, or nothing where it does not fit.
pub(super) fn people(s: &State, x: f32, y: f32, room: f32, p: Palette) -> Option<El> {
    let count = &s.pane.edition.facts.count;
    if count.workers + count.subagents == 0 && count.sessions < 2 {
        return None;
    }
    let role = typeface::CAPTION;
    let said = count.people();
    let span = letters::width(&said, set_in(role)) + 1.;
    if span > room {
        return None;
    }
    let stamp = s.stamp;
    let words = styled_label(said.clone(), role, p.dim).absolute(0., 2.);
    let node = part(0., (span, TALL), "title-people", &said, p).child(words);
    let node = node.on_press(move |s: &mut State| {
        if s.stamp == stamp && !s.pane.editing_goal() {
            s.navigate(5, "g")
        }
    });
    Some(area(x + room - span, y, span, TALL).child(node))
}

/// The quiet line. How a copy ended, or another word of the panel's own, stands for a while in the
/// place of the work's name, and the words after it stand still where that is wide enough.
pub(super) fn view(s: &State, x: f32, y: f32, room: f32, p: Palette) -> Option<El> {
    let facts = &s.pane.edition.facts;
    let v = &facts.session;
    let notice = s.notice.filter(|_| in_pane()).map(|words| (words, p.fg));
    let told = title_copy::said(s, p).or(notice);
    let first = told.map_or(v.name.as_str(), |(words, _)| words);
    if first.is_empty() && v.percent.is_none() {
        return None;
    }
    let role = typeface::CAPTION;
    let wide = |text: &str| letters::width(text, set_in(role));
    let (mut words, mut name) = fitted(&v.name, v, &facts.count, room, wide);
    // A name that is cut ends where its words do.
    name = name.min(wide(&cut(&v.name, name, wide)) + 1.);
    if told.is_some() && name <= wide(first) {
        (words, name) = fitted(first, v, &facts.count, room, wide);
    }
    let stamp = s.stamp;
    let mut line = area(x, y, room, TALL)
        .key("title-line")
        .label(spoken(v, &facts.count));
    let mut at = 0.;
    if !first.is_empty() && name > 0. {
        let ink = told.map_or(p.fg, |(_, ink)| ink);
        let shown = styled_label(cut(first, name, wide), role, ink).absolute(0., 2.);
        line = line.child(if told.is_some() {
            area(0., 0., name, TALL).key("title-told").child(shown)
        } else {
            let label = format!("{first}. Where the work stands");
            let node = part(0., (name, TALL), "title-work", &label, p).child(shown);
            node.on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    s.go(crate::nav::Spot::Work)
                }
            })
        });
        at = name;
    }
    let ask = facts.ask.as_ref().map(|t| t.id.clone());
    for (kind, text) in words {
        if at > 0. {
            line = line.child(styled_label(GAP, role, p.dim).absolute(at, 2.));
            at += wide(GAP);
        }
        let span = wide(&text) + 1.;
        let ink = match (kind, v.level) {
            (Part::Waits, _) => p.accent,
            (Part::Context, 1) => amber(p),
            (Part::Context, 2) => red(p),
            _ => p.dim,
        };
        let (key, label) = match kind {
            Part::Context => ("title-context", "Usage"),
            Part::Waits => ("title-waits", "Open the question"),
            Part::Vendors => ("title-vendors", "Bridge"),
        };
        let words = styled_label(text, role, ink).absolute(0., 2.);
        let ask = ask.clone();
        let node = part(at, (span, TALL), key, label, p).child(words);
        line = line.child(node.on_press(move |s: &mut State| {
            if s.stamp != stamp || s.pane.editing_goal() {
                return;
            }
            match (kind, &ask) {
                (Part::Context, _) => s.navigate(4, "v"),
                (Part::Waits, Some(id)) if s.pane.native_open_turn(id) => s.finish("open question"),
                _ => s.navigate(5, "g"),
            }
        }));
        at += span;
    }
    Some(line)
}

/// The two inks of a reading that is worth a look, both read as text on the ground.
pub(super) fn amber(p: Palette) -> u32 {
    if p.look.light() {
        0x7a4a00
    } else {
        0xffc27a
    }
}
pub(super) fn red(p: Palette) -> u32 {
    if p.look.light() {
        0xa3201c
    } else {
        0xff9d94
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> (Session, MapCount) {
        let session = Session {
            title: "Tidy the harbour map".into(),
            name: "Review the search order".into(),
            percent: Some(87),
            level: 1,
            ..Default::default()
        };
        let count = MapCount {
            sessions: 4,
            workers: 2,
            subagents: 3,
            waiting: 1,
            by_vendor: [3, 4, 2],
            api: 0,
        };
        (session, count)
    }

    #[test]
    fn a_narrow_line_drops_words_and_keeps_the_percent_and_the_question() {
        letters::in_panel_type(|| {
            let wide = |t: &str| letters::width(t, set_in(typeface::CAPTION));
            let (v, count) = busy();
            let mut before = usize::MAX;
            for room in [520., 420., 330., 260., 210., 180., 160.] {
                let (words, name) = fitted(&v.name, &v, &count, room, wide);
                let used: f32 = words.iter().map(|(_, w)| wide(w) + wide(GAP)).sum();
                // With no name there is no gap before the first word.
                let used = if name > 0. { used } else { used - wide(GAP) };
                assert!(used + name <= room + 1., "{room}: {used} and {name}");
                assert!(name == 0. || name >= NAME, "{room}: the name gets {name}");
                let said = |part| words.iter().find(|(p, _)| *p == part).map(|(_, w)| &**w);
                assert_eq!(said(Part::Waits), Some("1 waits for you"), "{room}");
                assert!(said(Part::Context).unwrap().starts_with("87%"), "{room}");
                assert!(words.len() <= before, "{room}");
                before = words.len();
            }
            let (all, name) = fitted(&v.name, &v, &count, 520., wide);
            assert_eq!(all.last().unwrap().1, "Claude 3 · Codex 4 · agy 2");
            assert!(name >= wide(&v.name));
            // The vendors go before anything else does.
            let (some, _) = fitted(&v.name, &v, &count, 330., wide);
            assert_eq!(some.len(), 2);
        });
    }

    #[test]
    fn a_title_is_cut_at_its_end_and_says_so() {
        letters::in_panel_type(|| {
            let wide = |t: &str| letters::width(t, set_in(typeface::HEADING));
            let latin = "Tidy the harbour map before the spring";
            for text in [latin, "港の地図を春までに整理する仕事の続き"] {
                assert_eq!(cut(text, 900., wide), text);
                for room in [180., 120., 60., 24.] {
                    let short = cut(text, room, wide);
                    assert!(wide(&short) <= room, "{room}: {short}");
                    let kept = short.strip_suffix('…').expect("a mark at the end");
                    assert!(text.starts_with(kept) && !kept.ends_with(' '), "{short}");
                }
            }
        });
    }

    #[test]
    fn nobody_there_is_not_counted() {
        let quiet = Session {
            name: "Alone".into(),
            percent: Some(4),
            ..Default::default()
        };
        let none = MapCount::default();
        let said = parts(&quiet, &none, 0);
        assert_eq!(said, vec![(Part::Context, "4% context".into())]);
        let one = MapCount {
            sessions: 1,
            ..none
        };
        assert_eq!(
            spoken(&quiet, &one),
            "Alone, 4% of the context used, 1 session"
        );
    }
}

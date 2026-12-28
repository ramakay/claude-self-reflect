//! The Bridge page around its map: what waits for you on top, the load balancer and the room's
//! turns under it, then the old pane's bridge keys as buttons.
use super::*;
use crate::theme::chat;
use csr_engine::companion::bridge_view::map::{MapMessage, MapRoom, MapTurn, MapWeek, Part};
use rune::row;

/// Requests and turns shown before "N more".
const ASKS: usize = 2;
const EARLIER: usize = 4;
/// A long, active turn can have hundreds of shared messages. Keep the initial page bounded,
/// just as the Earlier section limits the turns it lays out before the person expands it.
const VISIBLE_MESSAGES: usize = 24;
pub(super) fn page(s: &State, w: f32, p: Palette, reduced: bool) -> El {
    let room = &s.pane.edition.map.room;
    let mut page = col()
        .w(w)
        .gap(11.)
        .child(head(s, room, w, p, reduced))
        .children(waiting(s, room, w, p, reduced));
    if let Some(note) = &room.notice {
        page = page.child(line(note, typeface::ACTION, p.accent, w));
    }
    page = page.child(view(s, w, p, reduced));
    if room.enabled {
        // Its figures are the limits': the Usage page has them in full.
        let sheet = press(balancer(room, w, p), reduced, "Load balancer, open Usage");
        page = page.child(sheet.on_press(|s: &mut State| s.navigate(4, "v")));
    }
    page = turns(s, room, page, w, p, reduced);
    buttons(s, page, w, p, reduced)
}

fn line(words: &str, role: typeface::Style, ink: u32, w: f32) -> El {
    styled_label(words, role, ink).w(w).wrap()
}

fn press(el: El, reduced: bool, label: &str) -> El {
    let el = el.role("button").label(label).focusable(true);
    if reduced {
        el.instant_changes()
    } else {
        el.press_scale(0.98)
    }
}

/// Who is here, what waits, the same people by vendor, and the map's two shapes. In a narrow
/// panel the first line has the whole width.
fn head(s: &State, room: &MapRoom, w: f32, p: Palette, reduced: bool) -> El {
    const CONTROL: f32 = 124.;
    let people = room.count.people();
    let beside = w - CONTROL - 10.;
    let narrow = letters::width(&people, set_in(typeface::VALUE)) > beside;
    let first = styled_label(people, typeface::VALUE, p.fg)
        .absolute(0., 0.)
        .size(if narrow { w } else { beside }, 18.)
        .truncate();
    let waits = room.count.waits().unwrap_or_default();
    let vendors = room.count.vendors();
    let between = if waits.is_empty() || vendors.is_empty() {
        ""
    } else {
        " · "
    };
    let wrap_second = letters::width(
        &format!("{waits}{between}{vendors}"),
        set_in(typeface::ACTION),
    ) > beside;
    let waits = styled_label(waits, typeface::ACTION, p.accent);
    let split = narrow || wrap_second;
    let height = if narrow {
        74.
    } else if split {
        54.
    } else {
        34.
    };
    let mut face = el().size(w, height).child(first);
    face = if split {
        face.child(waits.absolute(0., 20.).w(beside).truncate())
            .child(
                styled_label(vendors, typeface::ACTION, p.dim)
                    .key("head-vendors")
                    .absolute(0., if narrow { 56. } else { 37. })
                    .size(w, 16.)
                    .truncate(),
            )
    } else {
        let vendors = styled_label(format!("{between}{vendors}"), typeface::ACTION, p.dim);
        let second = row().child(waits).child(vendors.key("head-vendors"));
        face.child(second.absolute(0., 18.))
    };
    let top = if narrow { 20. } else { 1. };
    face.child(mode_control(s, CONTROL, p, reduced).absolute(w - CONTROL, top))
}

/// Each request as a row that opens it, and the handoff offer with its button.
fn waiting(s: &State, room: &MapRoom, w: f32, p: Palette, reduced: bool) -> Vec<El> {
    let stamp = s.stamp;
    let row_of = |key: String, title: String, body: &str, extra: f32, full: bool| {
        let inner = w - 30. - extra;
        let lines = letters::lines(body, set_in(typeface::VALUE), inner).max(1);
        let lines = if full { lines } else { lines.min(3) };
        let title_lines = if full {
            letters::lines(&title, set_in(typeface::CAPTION), inner - 11.).max(1)
        } else {
            1
        };
        let body_top = 10. + 14. * title_lines as f32;
        let tall = body_top + 18. * lines as f32 + 10.;
        let title = styled_label(title, typeface::CAPTION, p.accent).absolute(27., 9.);
        let title = if full {
            title
                .size(inner - 11., 14. * title_lines as f32)
                .wrap()
                .max_lines(title_lines)
        } else {
            title.size(inner - 11., 14.).truncate()
        };
        soft::raised(el().size(w, tall).radius(14.).continuous_corners(), p, 0.6)
            .key(key)
            .child(
                area(16., 12., 6., 6.)
                    .radius(3.)
                    .fill(c(soft::TANGERINE, 1.))
                    .key("waiting-dot")
                    .a11y_hidden(),
            )
            .child(title)
            .child(
                styled_label(body, typeface::VALUE, p.fg)
                    .absolute(16., body_top)
                    .size(inner, 18. * lines as f32)
                    .wrap()
                    .max_lines(lines),
            )
    };
    let mut out = Vec::new();
    for (i, ask) in room.asks.iter().take(ASKS).enumerate() {
        let who = s
            .pane
            .edition
            .map
            .node(&ask.from)
            .map_or("Another session", |n| &n.name);
        let more = room.asks.len().saturating_sub(ASKS);
        let title = if i + 1 == ASKS && more > 0 {
            format!("{who} waits for you · {} · and {more} more below", ask.at)
        } else {
            format!("{who} waits for you · {}", ask.at)
        };
        let id = ask.id.clone();
        out.push(
            press(
                row_of(format!("ask-{i}"), title, &ask.line, 0., false),
                reduced,
                &format!("Open: {}", ask.line),
            )
            .on_press(move |s: &mut State| {
                if s.stamp == stamp && s.pane.edition_turn(&id) {
                    s.finish("bridge item")
                }
            }),
        );
    }
    if let Some(offer) = &room.offer {
        let body = offer.split_once(" · ").map_or(&**offer, |(_, b)| b);
        let body = body.trim_end_matches(" (h)");
        const BUTTON: f32 = 78.;
        let accept = press(
            soft::raised(
                el().size(BUTTON, 30.).radius(12.).continuous_corners(),
                p,
                0.5,
            )
            .center()
            .key("offer-accept")
            .child(styled_label("Accept", typeface::ACTION, p.accent)),
            reduced,
            "Accept handoff",
        )
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                s.key("h")
            }
        });
        out.push(
            row_of(
                "handoff-offer".into(),
                "A handoff is offered".into(),
                body,
                BUTTON + 12.,
                false,
            )
            .child(accept.absolute(w - BUTTON - 12., 14.)),
        );
    }
    if let Some((task, lane, reason)) = &room.helper_offer {
        let (task, lane) = (task.clone(), lane.clone());
        let label = format!("Use {lane}");
        let body = format!("{task} · {reason}");
        out.push(
            press(
                row_of("helper-offer".into(), label.clone(), &body, 0., true),
                reduced,
                &label,
            )
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    let sent = s.pane.edition_start_waiting(&task, &lane);
                    s.notice = Some(if sent {
                        "Draft ready"
                    } else {
                        "Check offer and prompt"
                    });
                    csr_engine::companion::bridge_view::forget_room_reads();
                    s.draw("helper start draft");
                }
            }),
        );
    }
    out
}

/// A heading and, at the right end of its line, a word about it, which gives way when both are
/// too long.
fn band(w: f32, name: &str, meta: &str, p: Palette) -> El {
    let title = letters::width(name, set_in(typeface::HEADING)).ceil();
    let said = letters::width(meta, set_in(typeface::CAPTION)).ceil() + 1.;
    row()
        .w(w)
        .center_y()
        .gap(9.)
        .child(
            styled_label(name, typeface::HEADING, p.fg)
                .grow(1.)
                .shrink()
                .truncate(),
        )
        .child(
            styled_label(meta, typeface::CAPTION, p.dim)
                .w(said.min(w - title - 10.))
                .truncate(),
        )
}

/// Who leads, what is left of each vendor's week, and who gets which kind of work.
fn balancer(room: &MapRoom, w: f32, p: Palette) -> El {
    let wide = |words: &str, role| letters::width(words, set_in(role)).ceil();
    let inner = w - 28.;
    let third = (inner - 24.) / 3.;
    let number = |week: &MapWeek| week.left.map_or("—".to_owned(), |n| format!("{n}% left"));
    // The number stands beside the name, or under the bar where one of them has no room there.
    // All three go the same way.
    let under = room.weeks.iter().any(|week| {
        let both = wide(week.name, typeface::ACTION) + wide(&number(week), typeface::ACTION);
        20. + both + 6. > third
    });
    let note = if under { 45. } else { 31. };
    let mut weeks = row().w(inner).gap(12.);
    for week in &room.weeks {
        let left = number(week);
        let (x, y) = if under {
            (0., 29.)
        } else {
            (third - wide(&left, typeface::ACTION), 1.)
        };
        weeks = weeks.child(
            el().size(third, note + 15.)
                .child(vendor(week.provider, 15., p).absolute(0., 1.))
                .child(styled_label(week.name, typeface::ACTION, p.dim).absolute(20., 1.))
                .child(styled_label(left, typeface::ACTION, p.fg).absolute(x, y))
                .child(soft::gauge(third, 5., week.left, p).absolute(0., 21.))
                .child(
                    styled_label(week.note.clone(), typeface::CAPTION, p.dim)
                        .absolute(0., note)
                        .size(third, 14.)
                        .truncate(),
                ),
        );
    }
    let mut sheet = soft::raised(col().w(w).radius(17.).continuous_corners(), p, 0.6)
        .key("load-balancer")
        .padding(14.)
        .gap(8.)
        .child(band(inner, "Load balancer", &room.lead, p))
        .child(weeks);
    // Two routes to a row, the work and then who gets it. Each has a row of its own where one of
    // them does not fit in half the width.
    let half = (inner - 14.) / 2.;
    let caption = |words: &str| wide(words, typeface::CAPTION) + 1.;
    let route = |who: &str| format!("→ {who}");
    let fits = |r: &(String, String)| caption(&r.0) + 8. + caption(&route(&r.1)) <= half;
    let (each, room_for) = if room.routes.iter().all(fits) {
        (2, half)
    } else {
        (1, inner)
    };
    for pair in room.routes.chunks(each) {
        let mut both = row().w(inner).gap(14.);
        for (work, who) in pair {
            let name = caption(work).min(room_for * 0.55);
            both = both.child(
                el().size(room_for, 15.)
                    .child(
                        styled_label(work.clone(), typeface::CAPTION, p.dim)
                            .absolute(0., 0.)
                            .size(name, 14.)
                            .truncate(),
                    )
                    .child(
                        styled_label(route(who), typeface::CAPTION, p.fg)
                            .absolute(name + 8., 0.)
                            .size(room_for - name - 8., 14.)
                            .truncate(),
                    ),
            );
        }
        sheet = sheet.child(both);
    }
    for rule in &room.rules {
        sheet = sheet.child(line(rule, typeface::CAPTION, p.dim, inner));
    }
    sheet
}

#[derive(Clone)]
struct Activity {
    message: MapMessage,
    status: String,
    ids: Vec<String>,
}

fn fallback(s: &State, t: &MapTurn) -> MapMessage {
    let node = s.pane.edition.map.node(&t.from);
    let you = node.is_some_and(|n| n.you) || t.who == "You";
    let text = if t.prompt.is_empty() {
        t.steps.join("\n")
    } else {
        t.prompt.clone()
    };
    MapMessage {
        sender: t.from.clone(),
        who: if you { "You".into() } else { t.who.clone() },
        provider: node.map_or(String::new(), |n| n.provider.clone()),
        text,
        clock: t.clock.clone(),
        you,
        ..MapMessage::default()
    }
}

fn activities(s: &State, turns: &[&MapTurn]) -> Vec<Activity> {
    let mut messages = Vec::new();
    for t in turns {
        let wrap = |message: MapMessage| Activity {
            status: if message.status.is_empty() {
                t.status.clone()
            } else {
                message.status.clone()
            },
            message,
            ids: if t.id.is_empty() {
                Vec::new()
            } else {
                vec![t.id.clone()]
            },
        };
        if t.messages.is_empty() || !t.prompt.is_empty() {
            let message = fallback(s, t);
            if !message.text.is_empty() {
                messages.push(wrap(message));
            }
        }
        messages.extend(t.messages.iter().cloned().map(wrap));
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let mut activity = messages[i].clone();
        i += 1;
        if let Some(file) = &activity.message.file {
            let mut files = std::collections::HashSet::from([file.clone()]);
            while let Some(next) = messages.get(i).filter(|next| {
                next.message.file.is_some() && next.message.sender == activity.message.sender
            }) {
                files.insert(next.message.file.clone().unwrap());
                for id in &next.ids {
                    if !activity.ids.contains(id) {
                        activity.ids.push(id.clone());
                    }
                }
                i += 1;
            }
            let count = files.len();
            let files = if count == 1 {
                "1 file".into()
            } else {
                format!("{count} files")
            };
            activity.message.text = format!("{} edited {files}", activity.message.who);
            activity.message.event = true;
        }
        out.push(activity);
    }
    out
}

fn same_group(a: &Activity, b: &Activity) -> bool {
    !a.message.event && !b.message.event && a.message.sender == b.message.sender
}

fn edit_sender(turn: &MapTurn) -> Option<&str> {
    if !turn.prompt.is_empty() {
        return None;
    }
    let sender = &turn.messages.first()?.sender;
    turn.messages
        .iter()
        .all(|m| m.file.is_some() && m.sender == *sender)
        .then_some(sender.as_str())
}

fn conversation(
    s: &State,
    list: &[&MapTurn],
    n: &mut usize,
    w: f32,
    p: Palette,
    reduced: bool,
) -> El {
    let all = activities(s, list);
    let opened = s
        .map
        .turn
        .as_ref()
        .and_then(|id| all.iter().position(|a| a.ids.contains(id)))
        .map_or(0, |i| i + 1);
    let shown = if s.map.all_turns {
        all.len()
    } else {
        VISIBLE_MESSAGES.max(opened).min(all.len())
    };
    let visible = &all[..shown];
    let mut root = col().w(w).gap(2.);
    let mut restored = false;
    for (i, item) in visible.iter().enumerate() {
        let first = i == 0 || !same_group(&visible[i - 1], item);
        let last = visible
            .get(i + 1)
            .is_none_or(|next| !same_group(item, next));
        let message = &item.message;
        let title = if message.event && item.ids.is_empty() {
            format!("{} · {}", message.text, message.clock)
        } else {
            chat::label(message, &item.status)
        };
        let mut face = if message.event {
            col().w(w).child(
                chat::divider(&format!("{} · {}", message.text, message.clock), w, p)
                    .key(format!("chat-event-{n}")),
            )
        } else {
            chat::bubble(message, &item.status, first, last, *n, w, p)
        };
        if !restored && s.map.turn.as_ref().is_some_and(|id| item.ids.contains(id)) {
            restored = true;
            face = face.key(LAST_TURN);
        } else {
            face = face.key(format!("turn-{n}"));
        }
        *n += 1;
        if item.ids.is_empty() {
            root = root.child(face.label(&title));
            continue;
        }
        let (ids, stamp) = (item.ids.clone(), s.stamp);
        root = root.child(press(face, reduced, &title).on_press(move |s: &mut State| {
            if s.stamp == stamp && s.pane.edition_turn_group(&ids) {
                s.map.turn = ids.first().cloned();
                s.finish("bridge item")
            }
        }));
    }
    if shown < all.len() {
        root = root.child(action(
            s,
            w,
            p,
            reduced,
            &format!("more-messages-{n}"),
            &format!("{} earlier messages", all.len() - shown),
            |s| {
                s.map.all_turns = true;
                s.draw("map");
            },
        ));
    }
    root
}

fn turns(s: &State, room: &MapRoom, mut page: El, w: f32, p: Palette, reduced: bool) -> El {
    let unread = format!("{} unread", s.pane.edition.unread);
    page = page.child(band(w, "Room activity", &unread, p));
    if room.turns.iter().all(|t| t.id.is_empty()) {
        let words = if room.enabled {
            "No turns in this repository."
        } else {
            "The bridge is off."
        };
        page = page.child(line(words, typeface::BODY, p.dim, w));
        if room.turns.is_empty() {
            return page;
        }
    }
    let mut n = 0;
    for (part, title) in [
        (Part::Waiting, "For you"),
        (Part::Now, "Now"),
        (Part::Earlier, "Earlier"),
    ] {
        let list: Vec<&MapTurn> = room.turns.iter().filter(|t| t.part == part).collect();
        if list.is_empty() {
            continue;
        }
        page = page.child(styled_label(title, typeface::ACTION, p.dim));
        let mut show = if part == Part::Earlier && !s.map.all_turns {
            let count = list
                .iter()
                .enumerate()
                .filter(|(_, t)| !t.id.is_empty())
                .nth(EARLIER - 1)
                .map_or(list.len(), |(i, _)| i + 1);
            let opened = s
                .map
                .turn
                .as_ref()
                .and_then(|id| list.iter().position(|t| t.id == *id))
                .map_or(0, |i| i + 1);
            count.max(opened)
        } else {
            list.len()
        };
        if let Some(sender) = show.checked_sub(1).and_then(|i| edit_sender(list[i])) {
            while list
                .get(show)
                .is_some_and(|t| edit_sender(t) == Some(sender))
            {
                show += 1;
            }
        }
        page = page.child(conversation(s, &list[..show], &mut n, w, p, reduced));
        if list.len() > show {
            let title = format!("{} earlier", list.len() - show);
            page = page.child(action(s, w, p, reduced, "more-turns", &title, |s| {
                s.map.all_turns = true;
                s.draw("map")
            }));
        }
    }
    page
}

#[allow(clippy::too_many_arguments)]
fn action<F: Fn(&mut State) + 'static>(
    s: &State,
    w: f32,
    p: Palette,
    reduced: bool,
    key: &str,
    title: &str,
    f: F,
) -> El {
    let stamp = s.stamp;
    let face = soft::raised(el().size(w, 40.).radius(14.).continuous_corners(), p, 0.6)
        .key(key.to_owned())
        .center()
        .child(styled_label(title, typeface::ACTION, p.fg));
    press(face, reduced, title).on_press(move |s: &mut State| {
        if s.stamp == stamp {
            f(s)
        }
    })
}

/// The old pane's bridge keys, as buttons.
fn buttons(s: &State, page: El, w: f32, p: Palette, reduced: bool) -> El {
    let data = &s.pane.edition;
    let half = (w - 8.) / 2.;
    let act = |key: &'static str, title: &str| {
        action(s, half, p, reduced, key, title, move |s| s.key(key))
    };
    // The map is the team, and each card has its own mute, so neither has a button here.
    let mut last = row().w(w).gap(8.).child(act("N", "Where the work stands"));
    if !data.bridge_enabled {
        return page.child(last.child(act("w", "Turn bridge on")));
    }
    if let Some(room) = s.pane.native_room_id() {
        let room = room.to_owned();
        last = last.child(action(
            s,
            half,
            p,
            reduced,
            "room-invite",
            "Copy invite",
            move |s| {
                if s.pane.native_copy_join(&room) {
                    s.finish("copy team invite");
                } else {
                    s.notice = Some("Check your room and session");
                    s.draw("team");
                }
            },
        ));
    }
    page.child(last)
}

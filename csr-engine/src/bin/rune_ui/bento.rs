use super::*;
use rune::{icon, Icon, Spring, Transition};
use serde_json::Value;
#[path = "bridge_map.rs"]
pub(crate) mod bridge_map;
#[path = "texture.rs"]
mod texture;
pub(crate) fn edition_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env::var("CSR_RUNE_HOME").as_deref() == Ok("edition"))
}
pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        typeface::journal()
            && (edition_enabled() || env::var("CSR_RUNE_HOME").as_deref() == Ok("bento"))
    })
}
/// An explicitly labeled, read-only review import. It is never used for addressing or routing.
pub(crate) fn review_roster() -> Option<Value> {
    if !enabled() || env::var("CSR_RUNE_SNAPSHOT").as_deref() != Ok("1") {
        return None;
    }
    let home = Paths::from_env().home;
    if !home.join(".csr-rune-review").is_file() {
        return None;
    }
    let path = home.join("room-preview.json");
    if path.symlink_metadata().ok()?.len() > 65536 {
        return None;
    }
    let roster: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    roster["team"].as_array()?;
    roster["at"].as_str()?;
    Some(roster)
}
pub(super) fn spring(node: El, reduced: bool) -> El {
    if reduced {
        node.instant_changes()
    } else {
        node.transition(
            Transition::scale(0.94)
                .combined(Transition::offset(0., 14.))
                .combined(Transition::opacity()),
        )
        .transition_motion(Spring::new(0.42, 0.15), Spring::new(0.19, 0.))
    }
}
macro_rules! glyph { ($n:literal,$d:literal)=>{Icon{name:concat!("csr-bento-",$n),view:24.,body:concat!(r#"<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.65" d=""#,$d,r#""/>"#)}} }
#[path = "compact_card.rs"]
mod compact_card;
#[path = "edition.rs"]
mod edition;
#[path = "home_rows.rs"]
mod home_rows;
#[path = "title_copy.rs"]
pub(crate) mod title_copy;
#[path = "title_line.rs"]
mod title_line;
static GLYPHS:[Icon;6]=[
    glyph!("goal","M21 11.8A9 9 0 1 1 12 3M17 12A5 5 0 1 1 12 7M12 12L21 3M17 3H21V7"),
    glyph!("dream","M20 14A8.7 8.7 0 0 1 9 3A9 9 0 1 0 20 14M17 2L18 5L21 6L18 7L17 10L16 7L13 6L16 5Z"),
    glyph!("same","M12 15H8L4 18V14Q2 13 2 11V7Q2 4 5 4H14Q17 4 17 7V8M8 9H11M13 10H19Q22 10 22 13V16Q22 18 20 18V21L16 18H13Q10 18 10 15V13Q10 10 13 10Z"),
    glyph!("skills","M12 2Q13 11 22 12Q13 13 12 22Q11 13 2 12Q11 11 12 2ZM18 2V7M15.5 4.5H20.5"),
    glyph!("usage","M4 18V14M8 18V9M12 18V4M16 18V11M20 18V7"),
    glyph!("feed","M5 6H19M5 12H19M5 18H19")
];
// The same SVG marks used on the site, shared by the room, participant list and quota row.
fn provider_key(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-code" | "anthropic" => Some("claude"),
        "codex" | "openai" => Some("codex"),
        "agy" | "antigravity" | "neon" | "gemini" => Some("agy"),
        _ => None,
    }
}
pub(super) fn vendor(provider: &str, size: f32, p: Palette) -> El {
    static CLAUDE: Icon = Icon::svg(
        "vendor-claude",
        include_str!("../../../assets/logos/chat-claude.svg"),
    );
    static CODEX: Icon = Icon::svg(
        "vendor-codex",
        include_str!("../../../assets/logos/chat-codex.svg"),
    );
    static AGY: Icon = Icon::svg(
        "vendor-agy",
        include_str!("../../../assets/logos/chat-agy.svg"),
    );
    static GENERIC: Icon = glyph!(
        "agent",
        "M16 7a4 4 0 1 1-8 0a4 4 0 1 1 8 0M4 21v-2a8 6 0 0 1 16 0v2"
    );
    let (mark, ink) = match provider_key(provider) {
        Some("claude") => (&CLAUDE, 0xd97757),
        Some("codex") => (&CODEX, p.fg),
        Some("agy") => (&AGY, p.fg),
        _ => (&GENERIC, p.dim),
    };
    icon(mark, size).color(c(ink, 1.)).a11y_hidden()
}
fn member_mark(s: &State, m: &Value, p: Palette) -> El {
    member_mark_sized(m, at_work(s, m), 46., p)
}
/// Whether a member works now, as the Bridge page's map says it.
fn at_work(s: &State, m: &Value) -> bool {
    let bare = csr_engine::bridge::team::bare(field(m, "session"));
    match s.pane.edition.map.node(bare) {
        Some(node) => node.act == csr_engine::companion::bridge_view::map::Act::Working,
        None => matches!(field(m, "state"), "busy" | "running"),
    }
}
/// A person of the team was pressed: the Bridge page's map, with that person open on it. A
/// captured room is no part of the map: it has its own list.
fn open_member(s: &mut State, index: usize, session: &str) {
    if s.captured_team.is_some() {
        s.participant = index;
        s.roster_open = true;
        return s.draw("participant");
    }
    s.navigate(5, "g");
    let bare = csr_engine::bridge::team::bare(session);
    if !s.map_on() || s.pane.edition.map.node(bare).is_none() {
        return;
    }
    // A press on the map closes a person that is open; one on Home always opens.
    if s.map_open() != Some(format!("node-{bare}")) {
        s.map_press(bare)
    }
}
/// A member's plate, `side` points square. The ring of the lead or of this session and the
/// state dot reach `MARK_OUT` of a side past it.
const MARK_OUT: f32 = 0.0875;
fn member_mark_sized(m: &Value, busy: bool, side: f32, p: Palette) -> El {
    let k = side / 46.;
    let lead = m["role"] == "lead";
    let light = p.look.light();
    let rim = if lead { p.accent } else { p.dim };
    let mut plate = el()
        .size(side, side)
        .radius(12. * k)
        .continuous_corners()
        .gradient(
            c(if light { 0xffffff } else { 0x344654 }, 1.),
            c(if light { 0xe7f0f4 } else { 0x18242f }, 1.),
        )
        .border_gradient(
            1.,
            c(0xffffff, if light { 0.93 } else { 0.24 }),
            c(rim, 0.21),
        )
        .shadow(3., 7., c(0x050e17, if light { 0.17 } else { 0.41 }))
        .child(vendor(field(m, "provider"), 32. * k, p).absolute(7. * k, 7. * k));
    if lead || m["you"] == true {
        let out = side * MARK_OUT;
        plate = plate.child(
            area(-out, -out, side + 2. * out, side + 2. * out)
                .radius(16. * k)
                .continuous_corners()
                .border(
                    if lead { 2.5 } else { 1.3 },
                    c(p.accent, if lead { 1. } else { 0.56 }),
                )
                .a11y_hidden(),
        );
    }
    let dot = 12. * k;
    plate.child(
        area(
            side + side * MARK_OUT - dot,
            side + side * MARK_OUT - dot,
            dot,
            dot,
        )
        .radius(dot / 2.)
        .border(2., c(p.bg, 1.))
        .fill(c(if busy { p.accent } else { p.other }, 1.))
        .a11y_hidden(),
    )
}
fn medallion(size: f32, p: Palette, hot: bool) -> El {
    if p.look.soft() {
        let disc = soft::raised(area(0., 0., size, size).radius(size / 2.), p, 0.55);
        return if hot {
            disc.border(1.5, c(soft::TANGERINE, 1.))
        } else {
            disc
        };
    }
    let light = p.look.light();
    let (top, base) = if light {
        (0xffffff, 0xd6e1eb)
    } else {
        (0x47535d, 0x090e15)
    };
    let glow = if hot {
        p.accent
    } else {
        if light {
            0x5e748c
        } else {
            0xe6efff
        }
    };
    let ring = area(0., 0., size, size)
        .radius(size / 2.)
        .gradient(c(top, 1.), c(base, 1.))
        .border_gradient(
            1.,
            c(if hot { p.accent } else { 0xffffff }, 0.96),
            c(glow, 0.24),
        )
        .shadow(4., 11., c(0x030812, if light { 0.16 } else { 0.53 }));
    if hot {
        ring.shadow(0., 14., c(glow, 0.31))
    } else {
        ring
    }
}
fn texture_panel(w: f32, h: f32, p: Palette, wide: bool) -> El {
    let dark = !p.look.light();
    if p.look.soft() {
        let card = el().size(w, h).radius(23.).continuous_corners();
        return soft::raised(card, p, 1.);
    }
    let face = el()
        .size(w, h)
        .radius(23.)
        .continuous_corners()
        .clip_rounded(23.)
        .fill(c(
            if dark { 0x1b2a36 } else { 0xffffff },
            if p.opaque { 1. } else { 0.48 },
        ));
    let face = if p.opaque {
        face
    } else {
        face.child(texture::field(w, h, wide, dark))
    };
    face.child(
        area(0., 0., w, h)
            .radius(23.)
            .continuous_corners()
            .border_gradient(
                1.,
                c(0xffffff, if dark { 0.16 } else { 0.87 }),
                c(p.dim, 0.10),
            ),
    )
}
fn tile_view(
    s: &State,
    index: usize,
    name: &'static str,
    w: f32,
    h: f32,
    p: Palette,
    reduced: bool,
) -> El {
    let stamp = s.stamp;
    let size = (h * 0.42).min(w * 0.48).min(91.);
    let count = match index {
        0 => s.pane.native_goals().0.map(|goals| goals.len()),
        2 | 3 => Some(s.pane.native_review_count(index == 3)),
        4 => Some(
            s.pane
                .native_weekly
                .iter()
                .flatten()
                .filter(|g| story::amount(**g, s.now()).is_some())
                .count(),
        ),
        _ => None,
    };
    let color = if p.look.light() { 0x1c303e } else { 0xf2f6ff };
    let mark = medallion(size, p, false)
        .absolute((w - size) / 2., h * 0.437 - size / 2.)
        .center()
        .child(
            icon(&GLYPHS[index], size * 0.48)
                .color(c(color, 1.))
                .a11y_hidden(),
        );
    let button = texture_panel(w, h, p, false)
        .key(format!("open-{index}"))
        .role("button")
        .label(name)
        .focusable(true)
        .focus_ring(2., 0., c(p.accent, 1.))
        .hover_fill(c(p.accent, 0.17))
        .child(mark)
        .child(area(4., h - 46., w - 8., 28.).center().child(styled_label(
            name,
            typeface::HEADING,
            p.fg,
        )))
        .on_press(move |s: &mut State| {
            if stamp != s.stamp || s.pane.editing_goal() {
                return;
            }
            match index {
                0 if s.pane.native_goal_room() => s.key("G"),
                2 | 3 if s.pane.native_open_home_review(index == 3) => s.finish("review detail"),
                4 => s.navigate(4, "v"),
                _ => {
                    s.discovering = true;
                    s.draw("expand home");
                }
            }
        });
    let mut button = if reduced {
        button.instant_changes()
    } else {
        button.press_scale(0.955)
    };
    if let Some(n) = count.filter(|n| *n > 0 && index != 4) {
        button = button.child(
            area(w - 41., 12., 29., 21.)
                .radius(11.)
                .fill(c(p.fg, 0.085))
                .center()
                .child(styled_label(n.to_string(), typeface::CAPTION, p.dim)),
        );
    }
    button
}
fn team(s: &State) -> &[Value] {
    s.captured_team
        .as_ref()
        .and_then(|v| v["team"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_else(|| s.pane.native_team_members())
}
fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}
fn alias(row: &Value) -> String {
    if row["you"] == true {
        return "You".into();
    }
    let name = field(row, "name");
    let model = field(row, "model");
    if field(row, "role") == "lead" && !model.is_empty() {
        return model.to_owned();
    }
    if name.contains("-local-") {
        return name.rsplit('-').next().unwrap_or(name).to_owned();
    }
    if !name.is_empty() {
        return name.to_owned();
    }
    field(row, "provider").to_owned()
}
/// As much of a session's name as `room` takes. A cut name ends with "…", after a word that can
/// stand there: "Review the search…", not "Review the…". Where not one word fits it is the
/// vendor's name, and a press shows the whole of it.
fn short_alias(row: &Value, room: f32, wide: impl Fn(&str) -> f32) -> String {
    const NEVER_LAST: [&str; 16] = [
        "a", "an", "the", "of", "to", "in", "on", "for", "at", "and", "or", "with", "by", "from",
        "is", "·",
    ];
    let name = alias(row);
    if wide(&name) <= room {
        return name;
    }
    let mut words: Vec<&str> = name.split_whitespace().collect();
    while words.len() > 1 {
        words.pop();
        while words
            .last()
            .is_some_and(|w| NEVER_LAST.contains(&w.to_lowercase().as_str()))
        {
            words.pop();
        }
        let kept = words.join(" ");
        let short = format!("{}…", kept.trim_end_matches([',', ':', ';', '.', '-']));
        if !words.is_empty() && wide(&short) <= room {
            return short;
        }
    }
    match provider_key(field(row, "provider")) {
        Some("claude") => "Claude".into(),
        Some("codex") => "Codex".into(),
        Some(_) => "agy".into(),
        None => name,
    }
}
/// The split of a name into two lines whose longer line is the shortest, and that line's width.
/// `None` for a name of one word.
fn two_lines(name: &str, wide: impl Fn(&str) -> f32) -> Option<(f32, (String, String))> {
    let words: Vec<&str> = name.split_whitespace().collect();
    (1..words.len())
        .map(|cut| (words[..cut].join(" "), words[cut..].join(" ")))
        .map(|lines| (wide(&lines.0).max(wide(&lines.1)), lines))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}
/// Who is in the room, in the title bar's own words, or where a captured room comes from.
fn headcount(s: &State, n: usize) -> String {
    let count = &s.pane.edition.facts.count;
    match &s.captured_team {
        Some(v) => format!("Laptop · {}", field(v, "at")),
        None if !s.pane.edition.bridge_enabled => "Off: agents do not see each other".into(),
        None if n == 0 || count.sessions + count.workers == 0 => String::new(),
        None => count.people(),
    }
}
/// The Home card's one inset: from its edge to the first ink on every side.
const HOME_EDGE: f32 = 17.;
const HOME_MARK: f32 = 40.;
/// With four or more, names stand under smaller icons.
const HOME_MARK_UNDER: f32 = 30.;
/// From the top of a heading's line box to the top of its capitals.
const HEADING_AIR: f32 = 4.;
const HEADING_CAP: f32 = 11.5;
/// The top of the icons' rings: the inset, the title's capitals and 12 points.
const HOME_ROW: f32 = HOME_EDGE + HEADING_CAP + 12.;
/// The ring's top to its bottom.
const HOME_RING: f32 = HOME_MARK * (1. + 2. * MARK_OUT);
/// Members the Home card shows before "+N more".
const HOME_SHOWN: usize = 5;

/// Under a member's name: "Lead · 4 agents", "2 agents".
fn second_line(s: &State, m: &Value) -> Option<String> {
    let lead = m["role"] == "lead";
    let agents = match s.pane.edition.map.working_agents(field(m, "session")) {
        0 => None,
        1 => Some("1 agent".to_owned()),
        n => Some(format!("{n} agents")),
    };
    match (lead, agents) {
        (true, Some(agents)) => Some(format!("Lead · {agents}")),
        (true, None) => Some("Lead".into()),
        (false, agents) => agents,
    }
}
/// Who stands on the Home card: the lead, this session, then who works, so that no one at work is
/// behind "+N more" while an idle one is in view.
fn home_order(s: &State, list: &[Value]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by_key(|&i| {
        let m = &list[i];
        // A bridge worker goes first: beside its run, the map calls an idle session of the same
        // vendor busy too. That it has a run is known from the first draw, so nobody changes
        // places under a finger a moment later.
        let run = m["run"].is_object() && m["state"] != "ended";
        match (m["role"] == "lead", m["you"] == true, at_work(s, m)) {
            (true, _, _) => 0,
            (_, true, _) => 1,
            _ if run => 2,
            (_, _, true) => 3,
            _ => 4,
        }
    });
    order.truncate(HOME_SHOWN);
    order
}
/// How tall the Bridge is on Home. Up to three members stand with their names beside them;
/// more have them underneath. Under them, a line for what waits and for the work.
fn bridge_height(s: &State) -> f32 {
    let list = team(s);
    let rows = if s.look.soft() {
        home_rows::height(s)
    } else {
        0.
    };
    rows + match (s.look.soft(), list.len()) {
        (false, _) => 182.,
        (true, 0..=3) => (HOME_ROW + HOME_RING + HOME_EDGE).ceil(),
        // Icon, one line of words 3 under it, and the inset less the line's air.
        (true, _) => {
            (HOME_ROW + HOME_MARK_UNDER * (1. + 2. * MARK_OUT) + 3. + 16. + HOME_EDGE - 3.).ceil()
        }
    }
}
/// The name under a small icon, which has one line: the lead says so in it.
fn under_name(m: &Value, room: f32, wide: impl Fn(&str) -> f32) -> String {
    const LEAD: &str = " · Lead";
    let whole = format!("{}{LEAD}", alias(m));
    // Without room for the word, the ring around the icon says it.
    if m["role"] == "lead" && wide(&whole) <= room {
        whole
    } else {
        short_alias(m, room, wide)
    }
}
/// What stays free between the name at an end and its neighbour's.
const NAMES_APART: f32 = 10.;
/// The names under a row of small icons `pitch` apart, each in the room it has. An end one starts
/// or stops at the inset, so it may run up to where its neighbour's words begin.
fn under_names(row: &[&Value], pitch: f32, ring: f32, wide: impl Fn(&str) -> f32) -> Vec<String> {
    let slot = (pitch - 6.).max(ring);
    let mut names: Vec<String> = row.iter().map(|m| under_name(m, slot, &wide)).collect();
    let last = names.len() - 1;
    for (end, next) in [(0, 1), (last, last.saturating_sub(1))] {
        if last > 1 {
            let room = pitch - wide(&names[next]) / 2. - NAMES_APART + ring / 2.;
            names[end] = under_name(row[end], room, &wide);
        }
    }
    names
}
/// The names in as many lines as they need, for a page with room to spare, and the room each has.
/// The same rule as above: the end ones stop where their neighbour's words begin.
fn tall_names(row: &[&Value], pitch: f32, ring: f32) -> Vec<(String, f32)> {
    let set = set_in(typeface::ACTION);
    let whole = |m: &Value, room: f32| {
        let name = alias(m);
        if m["role"] != "lead" {
            return name;
        }
        let line = format!("{name} · Lead");
        if letters::width(&line, set) <= room {
            line
        } else {
            format!("{name}\nLead")
        }
    };
    let slot = (pitch - NAMES_APART).max(ring);
    let mut names: Vec<(String, f32)> = row.iter().map(|m| (whole(m, slot), slot)).collect();
    let last = names.len() - 1;
    for (end, next) in [(0, 1), (last, last.saturating_sub(1))] {
        if last > 1 {
            let theirs = rune::text::measure(&names[next].0, &[], set, Some(slot)).0;
            let room = (pitch - theirs / 2. - NAMES_APART + ring / 2.).max(ring);
            names[end] = (whole(row[end], room), room);
        }
    }
    names
}
/// Lines a name may take. Longer than any name a person gives.
const NAME_LINES: usize = 4;
/// The small icons' rings and the distance between them in a card `w` wide.
fn under_pitch(w: f32, shown: usize) -> (f32, f32) {
    let ring = HOME_MARK_UNDER * (1. + 2. * MARK_OUT);
    let gaps = shown.saturating_sub(1).max(1) as f32;
    (ring, (w - 2. * HOME_EDGE - ring) / gaps)
}
/// How much taller the Bridge gets on Home when every name under an icon is shown whole.
fn names_more(s: &State, w: f32) -> f32 {
    let list = team(s);
    let order = home_order(s, list);
    if !s.look.soft() || order.len() <= 3 {
        return 0.;
    }
    let (ring, pitch) = under_pitch(w, order.len());
    let row: Vec<&Value> = order.iter().map(|&i| &list[i]).collect();
    let set = set_in(typeface::ACTION);
    let names = tall_names(&row, pitch, ring);
    let lines = names
        .iter()
        .map(|(name, room)| letters::lines(name, set, *room))
        .max();
    typeface::ACTION.line * (lines.unwrap_or(1).min(NAME_LINES) - 1) as f32
}
/// The widths the names get: all they want when that fits `room`, else the short ones whole
/// and the long ones an equal share of the rest.
fn shares(want: &[f32], room: f32) -> Vec<f32> {
    let mut out = vec![0.; want.len()];
    let mut order: Vec<usize> = (0..want.len()).collect();
    order.sort_by(|&a, &b| want[a].total_cmp(&want[b]));
    let mut left = room.max(0.);
    for (done, &i) in order.iter().enumerate() {
        out[i] = want[i].min(left / (want.len() - done) as f32);
        left -= out[i];
    }
    out
}
/// Sage's Bridge on Home: everything the tall one on its own page has, without its empty space.
fn bridge_low(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    const EDGE: f32 = HOME_EDGE;
    const LEAST: f32 = 12.;
    let list = team(s);
    let (stamp, n) = (s.stamp, list.len());
    let order = home_order(s, list);
    let shown = order.len();
    let beside = shown <= 3;
    let mark = if beside { HOME_MARK } else { HOME_MARK_UNDER };
    let ring_tall = mark * (1. + 2. * MARK_OUT);
    // As many as the words beside the title count.
    let count = &s.pane.edition.facts.count;
    let all = match n.max(count.sessions + count.workers) - shown {
        // The Bridge page has the button that turns it on.
        _ if !s.pane.edition.bridge_enabled && s.captured_team.is_none() => "Turn on".into(),
        0 => "View team".to_owned(),
        more => format!("+{more} more"),
    };
    let wide = |text: &str, role| letters::width(text, set_in(role));
    let title = wide("Bridge", typeface::HEADING);
    let link = wide(&all, typeface::ACTION);
    let after = EDGE + title + 10.;
    let count = headcount(s, n);
    let room = w - EDGE - link - 14. - after;
    let count_wide = wide(&count, typeface::CAPTION).min(room);
    let top = EDGE - HEADING_AIR;
    let team_ends = h - home_rows::height(s);
    let mut surface = soft::sunk(el().size(w, h).radius(23.).continuous_corners(), p)
        .key("bridge-field")
        .role("button")
        .label("Open Bridge")
        .focusable(true)
        .focus_ring(2., 0., c(p.accent, 1.))
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                show_team(s)
            }
        })
        .children(home_rows::draw(s, w, team_ends, p, reduced));
    let h = team_ends;
    surface = surface
        .child(styled_label("Bridge", typeface::HEADING, p.fg).absolute(EDGE, top))
        .child(ends_at(
            count,
            typeface::CAPTION,
            p.dim,
            after + count_wide,
            top + 4.,
            room,
        ));
    if n == 0 {
        return surface.child(
            area(0., HOME_ROW, w, h - HOME_ROW - EDGE)
                .center()
                .child(styled_label("Open Bridge", typeface::BODY, p.fg)),
        );
    }
    let out = mark * MARK_OUT;
    let inner = w - 2. * EDGE;
    let second: Vec<Option<String>> = order.iter().map(|&i| second_line(s, &list[i])).collect();
    // Only a ringed icon reaches past its plate, so only it gives up the ring's width.
    let ringed: Vec<f32> = order
        .iter()
        .map(|&i| {
            if list[i]["role"] == "lead" || list[i]["you"] == true {
                out
            } else {
                0.
            }
        })
        .collect();
    // Under: the first ring starts at the inset, the last one ends at it.
    let ring = mark + 2. * out;
    let pitch = if shown > 1 {
        (inner - ring) / (shown - 1) as f32
    } else {
        0.
    };
    let row: Vec<&Value> = order.iter().map(|&i| &list[i]).collect();
    // The card was made taller for the names.
    let tall = if !beside && team_ends + home_rows::height(s) > bridge_height(s) + 1. {
        tall_names(&row, pitch, ring)
    } else {
        vec![]
    };
    let under = if beside || !tall.is_empty() {
        vec![]
    } else {
        under_names(&row, pitch, ring, |t| wide(t, typeface::ACTION))
    };
    // Beside: (left of the block, its name's width). Every gap between blocks is the same.
    let mut want: Vec<f32> = order
        .iter()
        .zip(&second)
        .enumerate()
        .map(|(j, (&i, more))| {
            if let Some((name, room)) = tall.get(j) {
                let set = set_in(typeface::ACTION);
                return rune::text::measure(name, &[], set, Some(*room)).0.ceil();
            }
            if !beside {
                return wide(&under[j], typeface::ACTION).ceil();
            }
            let name = wide(&alias(&list[i]), typeface::ACTION);
            let more = more.as_deref().map_or(0., |m| wide(m, typeface::CAPTION));
            name.max(more).ceil()
        })
        .collect();
    let fixed: f32 = ringed.iter().map(|r| r + mark + 10.).sum();
    let room = inner - fixed - LEAST * shown.saturating_sub(1) as f32;
    // A narrow page: a name with nothing under it takes two lines before it is cut.
    let mut two: Vec<Option<(String, String)>> = vec![None; shown];
    if beside && want.iter().sum::<f32>() > room {
        let action = |t: &str| wide(t, typeface::ACTION);
        for (j, &i) in order.iter().enumerate() {
            if second[j].is_some() {
                continue;
            }
            if let Some((name, lines)) = two_lines(&alias(&list[i]), action) {
                want[j] = name.ceil();
                two[j] = Some(lines);
            }
        }
    }
    let names = shares(&want, room);
    let used: f32 = fixed + names.iter().sum::<f32>();
    let gap = if shown > 1 {
        (inner - used) / (shown - 1) as f32
    } else {
        0.
    };
    let mut left = EDGE;
    let plate_y = HOME_ROW + out;
    for (j, &i) in order.iter().enumerate() {
        let member = &list[i];
        let lead = member["role"] == "lead";
        let mut glyph = member_mark_sized(member, at_work(s, member), mark, p);
        // Something just came from here: a ring for as long as the arrival is on show.
        let session = field(member, "session");
        let who = session.to_owned();
        if !session.is_empty() && s.pane.arrival_from().iter().any(|from| from == session) {
            glyph = glyph.child(arrival_ring(mark));
        }
        // Under a small icon the working agents are a count on its top right corner. In a quiet
        // ink: the orange marks are for what waits for a person.
        let working = s.pane.edition.map.working_agents(session);
        if !beside && working > 0 {
            let words = working.to_string();
            let wide = (wide(&words, typeface::CAPTION).ceil() + 7.).max(14.);
            glyph = glyph.child(
                area(mark + out - wide, -out, wide, 14.)
                    .radius(7.)
                    .key("agents-count")
                    .fill(c(p.dim, 1.))
                    .center()
                    .child(styled_label(words, typeface::CAPTION, p.bg)),
            );
        }
        let (x, width) = if beside {
            (left, ringed[j] + mark + 10. + names[j])
        } else {
            // A middle name stands under its icon, a pitch wide at most. An end one starts or
            // stops at the inset and may run up to where its neighbour's words begin.
            let centre = |k: usize| EDGE + ring / 2. + pitch * k as f32;
            let slot = (pitch - 6.).max(ring);
            if j == 0 || j + 1 == shown {
                let next = if j == 0 { 1 } else { shown - 2 };
                let theirs = want[next].min(slot) / 2.;
                let room = (centre(next) - centre(j)).abs() - theirs - NAMES_APART + ring / 2.;
                let wide = want[j].min(room).max(ring);
                (if j == 0 { EDGE } else { w - EDGE - wide }, wide)
            } else {
                (centre(j) - slot / 2., slot)
            }
        };
        let mut node = area(x, HOME_ROW, width, h - HOME_ROW - 8.)
            .key(format!("member-{i}"))
            .role("button")
            .label(format!(
                "{} · {} · {} · {}{}",
                field(member, "name"),
                field(member, "provider"),
                field(member, "role"),
                field(member, "state"),
                second[j]
                    .as_deref()
                    .map(|m| format!(" · {m}"))
                    .unwrap_or_default()
            ))
            .focusable(true)
            .radius(16.)
            .hover_fill(c(p.fg, 0.065))
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    open_member(s, i, &who)
                }
            });
        let more = second[j]
            .clone()
            .map(|m| styled_label(m, typeface::CAPTION, if lead { p.accent } else { p.dim }));
        if beside {
            let at = ringed[j] + mark + 10.;
            let whole = two[j].take().filter(|_| want[j] <= names[j] + 0.5);
            let block = match (&whole, &more) {
                (Some(_), _) => 32.,
                (None, Some(_)) => 30.,
                (None, None) => 16.,
            };
            let y = out + (mark - block) / 2.;
            let (name, under) = match whole {
                Some((name, rest)) => (name, Some(rest)),
                None => (
                    short_alias(member, names[j] + 0.5, |t| wide(t, typeface::ACTION)),
                    None,
                ),
            };
            let name = styled_label(name, typeface::ACTION, p.fg);
            let under = under.map(|rest| {
                styled_label(rest, typeface::ACTION, p.fg)
                    .absolute(at, y + 16.)
                    .size(names[j], 16.)
                    .truncate()
            });
            node = node
                .child(glyph.absolute(ringed[j], out))
                .child(name.absolute(at, y).size(names[j], 16.).truncate())
                .children(under)
                .children(more.map(|m| m.absolute(at, y + 16.).size(names[j], 14.).truncate()));
            left += width + gap;
        } else {
            let centre = EDGE + ring / 2. + pitch * j as f32;
            let line = |y: f32, words: El, wants: f32| {
                let wide = wants.ceil().min(width);
                let at = if j == 0 {
                    0.
                } else if j + 1 == shown {
                    width - wide
                } else {
                    (width - wide) / 2.
                };
                words.absolute(at, y).size(wide, 15.).truncate()
            };
            let ink = if lead { p.accent } else { p.fg };
            node = node.child(glyph.absolute(centre - x - mark / 2., plate_y - HOME_ROW));
            if let Some((name, room)) = tall.get(j) {
                let side = match j {
                    0 => rune::Align::Start,
                    _ if j + 1 == shown => rune::Align::End,
                    _ => rune::Align::Center,
                };
                let at = match j {
                    0 => 0.,
                    _ if j + 1 == shown => width - room,
                    _ => (width - room) / 2.,
                };
                let lines = letters::lines(name, set_in(typeface::ACTION), *room).min(NAME_LINES);
                node = node.child(
                    styled_label(name.clone(), typeface::ACTION, ink)
                        .absolute(at, ring_tall + 3.)
                        .size(*room, typeface::ACTION.line * lines as f32)
                        .wrap()
                        .max_lines(NAME_LINES)
                        .align(side),
                );
                surface = surface.child(if reduced {
                    node.instant_changes()
                } else {
                    node.press_scale(0.94)
                });
                continue;
            }
            let words = under[j].clone();
            let wants = wide(&words, typeface::ACTION);
            node = node.child(line(
                ring_tall + 3.,
                styled_label(words, typeface::ACTION, ink),
                wants,
            ));
        }
        surface = surface.child(if reduced {
            node.instant_changes()
        } else {
            node.press_scale(0.94)
        });
    }
    surface.child(
        area(w - EDGE - link - 12., top - 7., link + 24., 34.)
            .key("team-more")
            .radius(16.)
            .center()
            .role("button")
            .label("Show team")
            .focusable(true)
            .child(styled_label(all, typeface::ACTION, p.accent))
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    show_team(s)
                }
            }),
    )
}
fn arrival_ring(side: f32) -> El {
    let k = side / 46.;
    area(-9. * k, -9. * k, 64. * k, 64. * k)
        .radius(21. * k)
        .continuous_corners()
        .border(3., c(soft::TANGERINE, 1.))
        .fill(c(soft::TANGERINE, 0.16))
        .a11y_hidden()
}
fn show_team(s: &mut State) {
    if s.captured_team.is_none() {
        s.navigate(5, "g")
    } else {
        s.roster_open = true;
        s.participant = 0;
        s.draw("team")
    }
}
fn bridge(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    // The other layout's card is tall; Home's is as tall as its lines.
    if p.look.soft() && edition_enabled() {
        return bridge_low(s, w, h, p, reduced);
    }
    let list = team(s);
    let stamp = s.stamp;
    let n = list.len();
    let inset = edition_enabled();
    // Sage keeps one ground: the Bridge is a well pressed into it, not the
    // other appearance.
    let p = if inset && !p.look.soft() {
        let mut other = p.look.flip().palette();
        other.opaque = p.opaque;
        if p.dim == p.fg {
            other.dim = other.fg
        }
        other
    } else {
        p
    };
    let shade = if p.look.light() {
        c(0xffffff, 0.50)
    } else {
        c(0x01061a, 0.48)
    };
    // Words on a drawn ground need it. Sage's ground is even: there it only blurs their edges.
    let even = p.look.soft();
    let lifted = |words: El| {
        if even {
            words
        } else {
            words.text_shadow(0., 1., 2., shade)
        }
    };
    let mut surface = if p.look.soft() {
        soft::sunk(el().size(w, h).radius(23.).continuous_corners(), p)
    } else if inset {
        texture::well(s, w, h, !p.look.light(), p.opaque, reduced)
    } else {
        texture_panel(w, h, p, true)
    }
    .key("bridge-field")
    .child(lifted(styled_label("Bridge", typeface::HEADING, p.fg)).absolute(19., 15.));
    let subtitle = headcount(s, n);
    // In line with "View team" below it, whose box is centred 52 from the edge.
    let edge = w - 52. + letters::width("View team", set_in(typeface::ACTION)) / 2.;
    surface = surface.child(ends_at(
        subtitle,
        typeface::CAPTION,
        p.dim,
        edge,
        18.,
        w / 2.,
    ));
    if n == 0 {
        return surface.child(
            area(0., 50., w, h - 70.)
                .role("button")
                .label("Open Bridge")
                .center()
                .child(styled_label("Open Bridge", typeface::BODY, p.fg))
                .on_press(move |s: &mut State| {
                    if s.stamp == stamp {
                        s.navigate(5, "g")
                    }
                }),
        );
    }
    let shown = n.min(5);
    let mut order = (0..shown).collect::<Vec<_>>();
    if let Some(i) = list.iter().position(|m| m["role"] == "lead") {
        if i < shown {
            order.swap(i, shown / 2)
        } else {
            order[shown / 2] = i
        }
    }
    let pitch = ((w - 24.) / shown as f32).min(101.);
    let start = (w - pitch * (shown as f32 - 1.)) * 0.5;
    let show_y = h - if inset { 41. } else { 39. };
    let cy = (if inset { h * 0.48 } else { h * 0.465 }).min(show_y - 55.);
    let member_y = cy - 35.;
    let member_h = (show_y - member_y).min(98.);
    if shown > 1 {
        let span = (shown - 1) as f32 * pitch;
        surface = surface.child(area(start, cy - 0.75, span, 1.5).fill(c(p.dim, 0.45)));
    }
    for (j, &i) in order.iter().enumerate() {
        let member = &list[i];
        let display = short_alias(member, pitch - 4., |t| {
            letters::width(t, set_in(typeface::ACTION))
        });
        let lead = member["role"] == "lead";
        let x = start + pitch * j as f32;
        let mut glyph = member_mark(s, member, p).absolute((pitch - 46.) / 2., 12.);
        // Something just came from here: a ring for as long as the arrival is on show.
        let session = field(member, "session");
        let who = session.to_owned();
        if !session.is_empty() && s.pane.arrival_from().iter().any(|from| from == session) {
            glyph = glyph.child(arrival_ring(46.));
        }
        let node = area(x - pitch / 2., member_y, pitch, member_h)
            .key(format!("member-{i}"))
            .role("button")
            .label(format!(
                "{} · {} · {} · {}",
                field(member, "name"),
                field(member, "provider"),
                field(member, "role"),
                field(member, "state")
            ))
            .focusable(true)
            .radius(16.)
            .hover_fill(c(p.fg, 0.065))
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    open_member(s, i, &who)
                }
            })
            .child(glyph)
            .child(
                area(2., 72., pitch - 4., 18.)
                    .center()
                    .child(lifted(styled_label(display, typeface::ACTION, p.fg)).truncate()),
            );
        surface = surface.child(if reduced {
            node.instant_changes()
        } else {
            node.press_scale(0.94)
        });
        if lead {
            surface = surface.child(
                area(x - 24., cy + 55., 48., 16.)
                    .center()
                    .child(styled_label("Lead", typeface::CAPTION, p.accent)),
            );
        }
    }
    let all = if shown < n {
        format!("+{} more", n - shown)
    } else {
        if inset {
            "View team".into()
        } else {
            "Team  ›".into()
        }
    };
    surface.child(
        area(
            w - 95.,
            h - if inset { 41. } else { 39. },
            86.,
            if inset { 38. } else { 33. },
        )
        .radius(16.)
        .center()
        .role("button")
        .label("Show team")
        .focusable(true)
        .child(styled_label(all, typeface::ACTION, p.accent))
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                show_team(s)
            }
        }),
    )
}
fn roster(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    let rows = team(s);
    let stamp = s.stamp;
    let mut body = area(0., 0., w, 85. + rows.len() as f32 * 77.)
        .key("participants")
        .child(styled_label("Bridge team", typeface::SECTION, p.fg).absolute(20., 12.))
        .child(
            area(w - 95., 6., 80., 34.)
                .radius(17.)
                .center()
                .role("button")
                .label("Done")
                .focusable(true)
                .child(styled_label("Done", typeface::VALUE, p.accent))
                .on_press(move |s: &mut State| {
                    if s.stamp == stamp {
                        s.key("escape")
                    }
                }),
        );
    if let Some(v) = &s.captured_team {
        body = body.child(
            styled_label(
                format!("Laptop snapshot · {}", field(v, "at")),
                typeface::CAPTION,
                p.dim,
            )
            .absolute(20., 41.),
        );
    }
    for (j, m) in rows
        .iter()
        .cycle()
        .skip(s.participant.min(rows.len().saturating_sub(1)))
        .take(rows.len())
        .enumerate()
    {
        let mut bits = vec![
            field(m, "provider"),
            field(m, "model"),
            field(m, "role"),
            field(m, "state"),
        ];
        if m["you"] == true {
            bits.push("you");
        }
        let desc = bits
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let card = tile(p, w - 32., 68., j == 0, false, j, false)
            .shadow(2., 6., c(0x091837, 0.10))
            .absolute(16., 69. + 77. * j as f32)
            .child(member_mark(s, m, p).absolute(13., 11.))
            .child(
                styled_label(
                    field(m, "name"),
                    typeface::VALUE,
                    if j == 0 { p.accent } else { p.fg },
                )
                .absolute(74., 11.)
                .size(w - 120., 19.)
                .truncate(),
            )
            .child(
                styled_label(desc, typeface::BODY, p.dim)
                    .absolute(74., 35.)
                    .size(w - 120., 20.)
                    .truncate(),
            );
        body = body.child(card);
    }
    spring(
        rune::col()
            .key("room-list")
            .absolute(0., 60.)
            .size(w, h - 143.)
            .scroll(rune::ScrollSpec::default())
            .child(body),
        reduced || p.look.soft(),
    )
}
#[cfg(test)]
#[test]
fn a_name_splits_where_its_longer_line_is_shortest() {
    let wide = |t: &str| t.chars().count() as f32;
    let (width, lines) = two_lines("Quick ranking", wide).unwrap();
    assert_eq!(
        (width, lines.0.as_str(), lines.1.as_str()),
        (7., "Quick", "ranking")
    );
    let (_, lines) = two_lines("Review the search order", wide).unwrap();
    assert_eq!(lines, ("Review the".into(), "search order".into()));
    assert!(two_lines("Installer", wide).is_none());
}
#[cfg(test)]
pub(super) fn drops(s: &State, w: f32, h: f32) -> Vec<[f32; 4]> {
    edition::drops(s, w, h)
}
pub(crate) use edition::{keep_menu_places, MenuPlaces};
pub(crate) use home_rows::work_page;
/// The dream that Home shows.
pub(crate) fn home_dream(s: &State) -> Option<Value> {
    edition::current_home_dream(s)
}
/// Where a page is seen, from its top to its foot.
pub(crate) fn page_band(h: f32) -> (f32, f32) {
    edition::page_band(h)
}
/// Whether an element is one of a dream's four answers.
pub(crate) fn is_dream_answer(key: &str) -> bool {
    edition::is_dream_answer(key)
}
/// Where the icon and the word of an answer are drawn in its target.
pub(crate) fn answer_ink(key: &str, target: [f32; 4]) -> [f32; 4] {
    edition::answer_ink(key, target)
}
/// Drawn into a terminal pane (`--pane`) rather than a window.
pub(crate) fn in_pane() -> bool {
    env::var_os("CSR_RUNE_IN_PANE").is_some()
}
pub(super) fn home(
    s: &State,
    w: f32,
    h: f32,
    p: Palette,
    reduced: bool,
    liquid: Option<f32>,
) -> El {
    let frame = s.stamp;
    let shell = el().w_full().h_full();
    let mut shell = if p.opaque || p.look.soft() {
        shell.fill(c(p.bg, 1.))
    } else {
        shell
            .system_material(rune::SystemMaterial::Glass)
            .child(area(0., 0., w, h).fill(c(p.bg, if p.look.light() { 0.86 } else { 0.68 })))
    };
    if edition_enabled() && !p.opaque && !p.look.soft() && env::var_os("CSR_RUNE_PLAIN").is_none() {
        shell = shell.child(glass::wash(w, h, p.look.light()));
    }
    static BACK: Icon = glyph!("back", "M15 5L8 12L15 19");
    static MOON: Icon = glyph!("to-dark", "M20 14A8.7 8.7 0 0 1 9 3A9 9 0 1 0 20 14Z");
    static SUN: Icon = glyph!(
        "to-light",
        "M16.5 12A4.5 4.5 0 1 1 7.5 12A4.5 4.5 0 1 1 16.5 12M12 2V4M12 20V22M2 12H4M20 12H22M5 5L6.4 6.4M17.6 17.6L19 19M5 19L6.4 17.6M17.6 6.4L19 5"
    );
    /// The mark's size: as large as the bar takes, so that its two faces can be seen.
    const MARK: f32 = 40.;
    // Every page but Home has a way back, left of the mark.
    let back = edition_enabled() && s.spot() != crate::nav::Spot::Home;
    let left = if in_pane() { 16. } else { 80. } + if back { 20. } else { 0. };
    let after = left + MARK + 8.;
    let end = w - 84.;
    // Whose session this is, and under that its work, its context and who waits, on every page.
    let line = edition_enabled()
        .then(|| title_line::view(s, after, title_line::UNDER, end - after, p))
        .flatten();
    let top = if line.is_some() { 0. } else { 8. };
    let (title, beside) = title_line::title(s, after, top, end, p);
    let beside = beside + 8.;
    // A pane says its notices in the line under the title.
    let said = if in_pane() {
        ""
    } else if let Some(notice) = s.notice {
        notice
    } else if env::var_os("CSR_RUNE_SNAPSHOT").is_some() {
        "Snapshot"
    } else {
        "Studio"
    };
    // Home has the count on its Bridge card.
    let people = (back && said.is_empty())
        .then(|| title_line::people(s, beside, top + 6., end - beside, p))
        .flatten();
    let way_back = back.then(|| {
        area(left - 30., 5., 30., 40.)
            .key("back")
            .radius(12.)
            .center()
            .role("button")
            .label("Back")
            .focusable(true)
            .hover_fill(c(p.fg, 0.06))
            .child(icon(&BACK, 20.).color(c(p.accent, 1.)))
            .on_press(move |s: &mut State| {
                if s.stamp == frame && !s.pane.editing_goal() {
                    s.key("escape")
                }
            })
    });
    let bar = area(0., 0., w, 56.)
        .window_drag()
        // A pane has no window buttons to make room for, and no build label.
        .child(soft::mark(MARK, p.look.light()).absolute(left, 24. - MARK / 2.))
        .children(way_back)
        .child(title)
        .children(line)
        .children(people)
        .children((!said.is_empty()).then(|| {
            styled_label(said, typeface::CAPTION, p.dim)
                .absolute(beside, top + 8.)
                .size((end - beside).max(0.), 17.)
                .truncate()
        }))
        .child(
            area(w - 80., 5., 36., 38.)
                .key("appearance")
                .radius(17.)
                .center()
                .role("button")
                .label(if p.look.light() {
                    "Dark mode"
                } else {
                    "Light mode"
                })
                .focusable(true)
                .hover_fill(c(p.fg, 0.06))
                .child(
                    icon(if p.look.light() { &MOON } else { &SUN }, 18.)
                        .color(c(p.dim, 1.))
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut State| {
                    if s.stamp == frame && !s.pane.editing_goal() {
                        s.key("b")
                    }
                }),
        )
        .child(
            area(w - 43., 5., 36., 38.)
                .radius(17.)
                .center()
                .role("button")
                .key("menu")
                .label("More")
                .focusable(true)
                .hover_fill(c(p.fg, 0.06))
                .child(icon(&GLYPHS[5], 19.).color(c(p.fg, 1.)))
                .on_press(move |s: &mut State| {
                    if s.stamp == frame && edition_enabled() {
                        s.key("?")
                    } else if s.stamp == frame
                        && !s.pane.editing_goal()
                        && s.pane.click_target(0, 0)["popup"] != true
                    {
                        s.evidence = None;
                        s.roster_open = false;
                        s.expanded = None;
                        s.discovering = s.active() == 0;
                        s.draw("expand home")
                    }
                }),
        );
    shell = shell.child(bar);
    if edition_enabled() {
        // The compact offer or countdown stands over the page, which begins under it.
        let (card, top) = compact_card::over(s, w, p, reduced).unzip();
        let (top, page_h) = (top.unwrap_or(0.), h - top.unwrap_or(0.));
        let page = edition::present(s, w, page_h, p, reduced);
        let mut shell = match card {
            Some(card) => shell
                .child(area(0., top, w, page_h).child(page))
                .child(card),
            None => shell.child(page),
        };
        if let Some(t) = liquid {
            let drops = edition::drops(s, w, page_h);
            let cover = soft::arrival(w, page_h - 56., p, t, &drops);
            shell = shell.child(cover.absolute(0., 56. + top));
        }
        return shell.child(pulse::dock(s, w, h, p, reduced, p.opaque));
    }
    let gap = 12.;
    let inner = w - 32.;
    let unit = ((h - 170.) / 3.).clamp(168., 280.);
    let first = unit * 0.97;
    let middle = (unit * 1.09).max(202.);
    let last = unit * 0.94;
    let tall = first + middle + last + 2. * gap;
    let pair = (inner - gap) / 2.;
    let third = (inner - gap * 2.) / 3.;
    let content = if s.roster_open {
        roster(s, w, h, p, reduced)
    } else {
        let mut board = el().size(w, tall + 92.).min_h(tall + 92.).key("tile-grid");
        for (i, name) in ["Derived goals", "Dreamer", "Same page?", "Skills", "Usage"]
            .into_iter()
            .enumerate()
        {
            let (x, y, width, height) = if i < 2 {
                (16. + i as f32 * (pair + gap), 0., pair, first)
            } else {
                (
                    16. + (i - 2) as f32 * (third + gap),
                    first + middle + gap * 2.,
                    third,
                    last,
                )
            };
            board = board.child(tile_view(s, i, name, width, height, p, reduced).absolute(x, y));
        }
        board = board.child(bridge(s, inner, middle, p, reduced).absolute(16., first + gap));
        spring(
            rune::col()
                .absolute(0., 56.)
                .size(w, h - 56.)
                .key("bento-home")
                .scroll(rune::ScrollSpec::default())
                .child(board),
            reduced,
        )
    };
    shell
        .child(content)
        .child(pulse::dock(s, w, h, p, reduced, p.opaque))
}

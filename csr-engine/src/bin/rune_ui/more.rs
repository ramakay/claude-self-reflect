//! "More": every page and action that neither the bar nor a Home card has, by name. Each row does
//! what the old panel's key does, so nothing is behind a hidden key.
use super::*;
use crate::nav::Spot;
use csr_engine::companion::pane::EditionPage;
use csr_engine::companion::render::observation::ObsCard;
use rune::col;

/// What a row does.
#[derive(Clone)]
enum Act {
    Key(&'static str),
    Go(Spot),
    /// "Same page?" or, for true, "Skills".
    Review(bool),
    Line(ObsCard, usize),
    /// A quiet thread, by its words: its place in the list may change while the menu is open.
    Lost(String),
}
struct Row {
    title: String,
    note: String,
    /// None: it keeps its place, and there is nothing to open now.
    act: Option<Act>,
}
fn row_of(title: impl Into<String>, note: impl Into<String>, act: Act) -> Row {
    Row {
        title: title.into(),
        note: note.into(),
        act: Some(act),
    }
}
fn empty(title: impl Into<String>, note: &str) -> Row {
    Row {
        title: title.into(),
        note: note.into(),
        act: None,
    }
}
/// The engine's name of the list of what this session took from Self-Reflect.
const USED: &str = "What Self-Reflect used";
/// One row of the engine's: its title, or its words where it has none, and what is under it.
fn lines(s: &State, card: ObsCard) -> Vec<(usize, String, String)> {
    let rows = s.pane.native_lines(card).into_iter().enumerate();
    rows.filter(|(_, (title, line))| !title.is_empty() || !line.is_empty())
        .map(|(i, (title, line))| match title.is_empty() {
            true => (i, line, String::new()),
            false => (i, title, line),
        })
        .collect()
}
/// The quiet threads by the places they have in the menu, for as long as this panel runs.
#[derive(Default)]
pub(crate) struct Places {
    threads: Vec<String>,
    /// How many of them were there when the menu was opened first. The later ones stand at the
    /// end of the page: over other rows they would push those down.
    first: Option<usize>,
}
impl Places {
    /// What was seen keeps its place, also when it was closed.
    fn see(&mut self, open: Vec<String>) {
        for title in open {
            if !self.threads.contains(&title) {
                self.threads.push(title);
            }
        }
        self.first.get_or_insert(self.threads.len());
    }
    /// The threads over the other rows, and the later ones under them.
    fn split(&self) -> (&[String], &[String]) {
        let first = self.first.unwrap_or(self.threads.len());
        self.threads.split_at(first)
    }
}
/// After each draw of the menu.
pub(crate) fn keep_places(s: &mut State) {
    let open = lines(s, ObsCard::Lost).into_iter();
    let open = open.map(|(_, title, _)| title).collect();
    s.menu_places.see(open)
}
#[test]
fn a_closed_thread_leaves_its_row_and_a_new_one_comes_last() {
    let list = |all: &[&str]| all.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let mut places = Places::default();
    places.see(list(&["a", "b", "c"]));
    assert_eq!(places.split(), (&list(&["a", "b", "c"])[..], &[][..]));
    // "a" was closed, the order changed and "d" is new: no row that was there moves.
    places.see(list(&["d", "c", "b"]));
    assert_eq!(
        places.split(),
        (&list(&["a", "b", "c"])[..], &list(&["d"])[..])
    );
    // A menu that was empty at first gets its threads at the end.
    let mut late = Places::default();
    late.see(vec![]);
    late.see(list(&["a"]));
    assert_eq!(late.split(), (&[][..], &list(&["a"])[..]));
}

impl Act {
    fn run(self, s: &mut State) {
        match self {
            Self::Key(key) => s.key(key),
            Self::Go(spot) => s.go(spot),
            Self::Review(skills) => {
                s.menu_open = false;
                if s.pane.native_open_home_review(skills) {
                    s.finish("open row")
                } else {
                    s.go(Spot::Card(if skills { 7 } else { 6 }))
                }
            }
            Self::Lost(title) => {
                let list = lines(s, ObsCard::Lost);
                match list.into_iter().find(|(_, name, _)| *name == title) {
                    Some((index, ..)) => Self::Line(ObsCard::Lost, index).run(s),
                    None => s.draw("row gone"),
                }
            }
            Self::Line(card, index) => {
                s.menu_open = false;
                if s.pane.native_open_line(card, index) {
                    s.finish("open row")
                } else {
                    s.draw("row gone")
                }
            }
        }
    }
}

fn groups(s: &State) -> Vec<(&'static str, Vec<Row>)> {
    let key = |title: &str, note: &str, key| row_of(title, note, Act::Key(key));
    let go = |title: &str, note: &str, spot| row_of(title, note, Act::Go(spot));
    let pages = vec![
        go("Agents", "Who works now", Spot::Agents),
        go(
            "Where the work stands",
            "The story, and what proves it",
            Spot::Work,
        ),
        key("Derived goals", "What the work is for", "G"),
        go("Duck", "Reviews the dreams of this session", Spot::Duck),
        row_of(
            SAME_PAGE,
            "Whether you and the agent mean the same",
            Act::Review(false),
        ),
        row_of(
            SKILLS,
            "What should be a skill, a rule or a tool",
            Act::Review(true),
        ),
        go("Context", "How full each session is", Spot::Card(5)),
        go("Quota figure", "Each limit and each turn", Spot::Figure),
        go("Summary", "What the last compaction kept", Spot::Summary),
        go("Commit log", "Commits under your past work", Spot::Log),
    ];
    // Always here, whether or not there is something to open now: a row that comes and goes
    // moves the ones under it.
    const NOTHING: &str = "Nothing to show now";
    let told = if lines(s, ObsCard::Handed).is_empty() {
        empty(TOLD, NOTHING)
    } else {
        let act = Act::Line(ObsCard::Handed, 0);
        row_of(TOLD, "What it added to the context", act)
    };
    // The other rows of this list are the old page's shortened lines. Which of them it holds
    // depends on that page's room, and each is whole on a page named above.
    let used = lines(s, ObsCard::More);
    let used = match used.iter().find(|(_, title, _)| title == USED) {
        Some((i, ..)) => {
            let act = Act::Line(ObsCard::More, *i);
            row_of(USED, "Searches, dreams and their cost", act)
        }
        // The old page had no room for its row: the numbers are on the figure's page too.
        None if !s.pane.edition.facts.usage.ours.is_empty() => {
            go(USED, "On the page of the quota figure", Spot::Figure)
        }
        None => empty(USED, NOTHING),
    };
    let open: Vec<String> = lines(s, ObsCard::Lost)
        .into_iter()
        .map(|(_, title, _)| title)
        .collect();
    let thread = |title: &String| {
        if open.contains(title) {
            row_of(title, "", Act::Lost(title.clone()))
        } else {
            empty(title, "Closed")
        }
    };
    let (lost, later) = s.menu_places.split();
    let lost: Vec<Row> = lost.iter().map(thread).collect();
    let later: Vec<Row> = later.iter().map(thread).collect();
    // The first two folded cards and the story are named above. What is left of them comes and
    // goes, so nothing stands under it.
    let folded = s.pane.native_folded().into_iter();
    let folded = folded.filter(|(kind, _)| *kind > 2);
    let mut panel = vec![
        key(
            if s.look.light() {
                "Dark mode"
            } else {
                "Light mode"
            },
            "",
            "b",
        ),
        key("Read everything again", "", "r"),
    ];
    if s.pane.native_can_zoom() {
        panel.push(key("Fill the screen", "And back", "z"));
    }
    [
        ("Pages", pages),
        ("Lost and found", lost),
        ("From Self-Reflect", vec![used, told]),
        ("This panel", panel),
        ("Lost and found, new", later),
        (
            "Tests of this build",
            folded
                .map(|(kind, title)| go(title, "", Spot::Folded(kind)))
                .collect(),
        ),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .collect()
}

/// A section as words, in the panel's own type: a folded card, the newest summary, the log, or
/// where the work stands.
pub(super) fn page(s: &State, w: f32, p: Palette, reduced: bool, page: &EditionPage) -> El {
    let mut root = col()
        .w(w)
        .gap(11.)
        .child(super::heading(w, p, 8, &page.title, "").key("edition-page-heading"));
    if !page.note.is_empty() {
        root = root.child(super::words(&page.note, typeface::BODY, p.dim).key("edition-page-note"));
    }
    let bare = page.rows.iter().all(|(head, _)| head.is_empty());
    if bare && !page.rows.is_empty() {
        let mut sheet = super::paper(w, p);
        for (i, (_, body)) in page.rows.iter().enumerate() {
            sheet = sheet.child(
                super::words(body, typeface::BODY, p.fg).key(format!("edition-page-item-{i}")),
            );
        }
        root = root.child(sheet.key("edition-page-body"));
    } else {
        for (i, (head, body)) in page.rows.iter().enumerate() {
            let mut sheet = super::paper(w, p).key(format!("edition-page-row-{i}"));
            if !head.is_empty() {
                sheet = sheet.child(super::words(head, typeface::VALUE, p.fg));
            }
            if !body.is_empty() {
                sheet = sheet.child(super::words(body, typeface::BODY, p.dim));
            }
            root = root.child(sheet);
        }
    }
    if s.spot() == Spot::Work {
        // What the page is made from, each a press away.
        let half = (w - 8.) / 2.;
        root = root.child(
            rune::row()
                .key("edition-page-work-actions")
                .w(w)
                .gap(8.)
                .child(super::action(
                    s,
                    half,
                    p,
                    reduced,
                    "work-changes",
                    "All changes",
                    false,
                    |s| s.navigate(1, "l"),
                ))
                .child(super::action(
                    s,
                    half,
                    p,
                    reduced,
                    "work-sheet",
                    "Next and blocked",
                    false,
                    |s| s.key("N"),
                )),
        );
    }
    root
}

pub(super) fn menu(s: &State, w: f32, p: Palette, reduced: bool) -> El {
    const ROW: f32 = 54.;
    let stamp = s.stamp;
    let mut root = col()
        .w(w)
        .gap(11.)
        .child(super::heading(w, p, 8, "More", "").key("more-menu-heading"));
    for (name, rows) in groups(s) {
        root = root.child(
            styled_label(name, typeface::HEADING, p.fg)
                .key(format!("more-menu-group-{name}"))
                .size(w, 22.)
                .truncate(),
        );
        let mut sheet =
            super::row_face(w, ROW * rows.len() as f32, p).key(format!("more-menu-sheet-{name}"));
        for (i, row) in rows.into_iter().enumerate() {
            let y = ROW * i as f32;
            if i > 0 {
                sheet = sheet.child(area(16., y, w - 32., 1.).fill(c(p.dim, 0.16)));
            }
            let single = row.note.is_empty();
            let ink = if row.act.is_some() { p.fg } else { p.dim };
            let title = styled_label(row.title.clone(), typeface::VALUE, ink);
            // A row with no note under it has room for two lines of its title.
            let long = single && letters::lines(&row.title, set_in(typeface::VALUE), w - 60.) > 1;
            let title = if long {
                let tall = 2. * typeface::VALUE.line;
                let title = title.absolute(12., (ROW - 6. - tall) / 2.);
                title.size(w - 60., tall).wrap().max_lines(2)
            } else {
                let title = title.absolute(12., if single { 14. } else { 5. });
                title.size(w - 60., 20.).truncate()
            };
            let mut line = area(6., y + 3., w - 12., ROW - 6.)
                .key(format!("more-{name}-{i}"))
                .label(row.title)
                .child(title);
            if !single {
                line = line.child(
                    styled_label(row.note, typeface::ACTION, p.dim)
                        .absolute(12., 26.)
                        .size(w - 60., 16.)
                        .truncate(),
                );
            }
            let Some(act) = row.act else {
                sheet = sheet.child(line);
                continue;
            };
            let line = line
                .role("button")
                .focusable(true)
                .radius(14.)
                .continuous_corners()
                .focus_ring(2., 0., c(p.accent, 1.))
                .hover_fill(c(p.fg, 0.05))
                .child(
                    styled_label("›", typeface::HEADING, p.accent)
                        .absolute(w - 34., 13.)
                        .size(14., 20.),
                );
            let line = line.on_press(move |s: &mut State| {
                if s.stamp == stamp && !s.pane.editing_goal() {
                    act.clone().run(s)
                }
            });
            sheet = sheet.child(if reduced {
                line
            } else {
                line.press_scale(0.985)
            });
        }
        root = root.child(sheet);
    }
    root
}

//! Where a person is, and the pages they came by. Back and Escape go to the page before this one,
//! and from the first page to Home. A thing that lies over a page (a goal, a note in full) closes
//! first. The pages are the cards' own: the old panel's page is on no way through here.
use super::*;

/// One page, as a person names it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Spot {
    Home,
    /// A tab of the bar: its place in `NAV`.
    Tab(usize),
    /// A Home card with no page of its own yet: what it says when it is empty.
    Card(usize),
    Dreamer,
    Duck,
    Figure,
    Agents,
    /// A folded card, by its kind.
    Folded(usize),
    Menu,
    Summary,
    Log,
    Work,
    Goals(Option<i64>),
    /// One note, thread or review in full.
    Detail,
    Team,
}
#[derive(Default)]
pub(super) struct Trail {
    here: Option<Spot>,
    before: Vec<Spot>,
    /// The page changes in steps: only the last one counts.
    quiet: bool,
    /// The list on the page that is open, by its key, and how far it is scrolled.
    list: Place,
    /// The same of the pages that were left: Back shows a page where it was.
    left: Vec<(Spot, Place)>,
    /// Where the page that Back just opened has to stand.
    landing: Option<Place>,
}
type Place = (String, f32);
impl Trail {
    fn leave(&mut self, page: &Spot) {
        let list = std::mem::take(&mut self.list);
        self.left.retain(|(spot, _)| spot != page);
        if list.1 > 0. {
            self.left.push((page.clone(), list));
        }
    }
    fn place(&mut self, page: &Spot) -> Option<Place> {
        let at = self.left.iter().position(|(spot, _)| spot == page)?;
        Some(self.left.remove(at).1)
    }
}
const LONGEST: usize = 24;
/// Draws that show news on the page a person is on. They may close a page that ran dry; that is
/// no step of the person's.
const NEWS: [&str; 5] = ["init", "due", "arrival", "resize", "appearance"];

impl State {
    pub(crate) fn spot(&self) -> Spot {
        if self.pane.click_target(0, 0)["popup"] == true {
            return if self.pane.native_goals_shown() {
                Spot::Goals(self.pane.native_goal_page())
            } else {
                Spot::Detail
            };
        }
        if self.menu_open {
            return Spot::Menu;
        }
        if let Some(page) = &self.summary {
            return match page.title.as_str() {
                "Summary" => Spot::Summary,
                "Commit log" => Spot::Log,
                _ => Spot::Work,
            };
        }
        let open = &self.pane.instrument_open;
        if open.agents {
            Spot::Agents
        } else if open.figure {
            Spot::Figure
        } else if let Some(kind) = open.stack {
            Spot::Folded(kind)
        } else if self.roster_open {
            Spot::Team
        } else if self.evidence.is_some() {
            Spot::Duck
        } else if let Some(card) = self.expanded {
            match card {
                9 | 10 => Spot::Tab(card - 8),
                card => Spot::Card(card),
            }
        } else if self.discovering {
            Spot::Dreamer
        } else {
            match self.active() {
                0 => Spot::Home,
                tab => Spot::Tab(tab),
            }
        }
    }
    /// Whether the room's notes are read for Threads. A session with no thread of its own shows
    /// the page too, as an empty section: it needs them most.
    pub(crate) fn reads_room(&self) -> bool {
        (self.active() == 2 || self.expanded == Some(10)) && self.pane.edition.bridge_enabled
    }
    /// The tab of the bar this page is, or none: a page off the bar marks no tab.
    pub(crate) fn bar_tab(&self) -> Option<usize> {
        match self.spot() {
            Spot::Home => Some(0),
            Spot::Tab(tab) => Some(tab),
            Spot::Dreamer => Some(3),
            _ => None,
        }
    }
    /// After each draw: remember the page that was left.
    pub(super) fn step(&mut self, reason: &str) {
        if self.trail.quiet || !theme::bento::edition_enabled() {
            return;
        }
        let now = self.spot();
        if now == Spot::Menu {
            theme::bento::keep_menu_places(self);
        }
        let Some(last) = self.trail.here.replace(now.clone()) else {
            return;
        };
        if last == now {
            return;
        }
        self.trail.leave(&last);
        if now == Spot::Home {
            self.trail.before.clear();
            self.trail.left.clear();
        } else if self.trail.before.last() == Some(&now) {
            self.trail.before.pop();
            let place = self.trail.place(&now);
            // A press on its tab opens a page at its top.
            self.trail.landing = place.filter(|_| reason != "open page");
        } else if !NEWS.contains(&reason) && last != Spot::Detail {
            if self.trail.before.len() == LONGEST {
                self.trail.before.remove(0);
            }
            self.trail.before.push(last);
        }
    }
    /// The keys that open and close pages. True when `k` was one of them.
    pub(super) fn page_key(&mut self, k: &str) -> bool {
        let over = self.pane.click_target(0, 0)["popup"] == true;
        if k == "escape" {
            if !over && self.chosen.take().is_some() {
                self.draw("fold item");
                return true;
            }
            if self.context_open {
                self.context_open = false;
                self.draw("context collapse");
                return true;
            }
            return self.go_back();
        }
        if k == "T" {
            // The team is on the Bridge page, from a sheet too. The old team page, with its
            // session ids, is on no way through here.
            if self.spot() != Spot::Tab(5) {
                self.go(Spot::Tab(5));
            }
            return true;
        }
        // Letters belong to the note that lies open; the menu's key does not.
        if over && k != "?" {
            return false;
        }
        let page = match k {
            "?" => Some(Spot::Menu),
            "a" => Some(Spot::Agents),
            "i" => Some(Spot::Figure),
            // `s` sends a note while the Bridge page is open.
            "s" if !self.pane.instrument_open.bridge => Some(Spot::Summary),
            _ => (1..NAV.len()).find(|&i| NAV[i].1 == k).map(Spot::Tab),
        };
        let Some(page) = page else {
            return false;
        };
        // The key of the page that is open closes it.
        if self.spot() != page || !self.go_back() {
            self.go(page);
        }
        true
    }
    /// The old panel's keys for the dream on Home: 1 to 4 are its four answers, in the order they
    /// stand there, and `y` opens it.
    pub(super) fn home_dream_key(&mut self, k: &str) -> bool {
        if self.spot() != Spot::Home {
            return false;
        }
        let Some(dream) = theme::bento::home_dream(self) else {
            return false;
        };
        match k {
            "1" => self.answer_home_dream(&dream, "helpful"),
            "2" => self.answer_home_dream(&dream, "thought_of_it"),
            "3" => self.answer_home_dream(&dream, "not_relevant"),
            "4" => self.answer_home_dream(&dream, "ask_claude"),
            "y" => self.go(Spot::Dreamer),
            "u" if self.deck.rating.is_some() => self.undo_rating(),
            _ => return false,
        }
        true
    }
    /// Close what is open, down to Home, without a draw.
    fn clear_page(&mut self) {
        // A goal's page lies over the list of goals, which lies over the page.
        for _ in 0..3 {
            if self.pane.click_target(0, 0)["popup"] != true {
                break;
            }
            if !self.pane.native_leave_goal() {
                self.pane.key("escape");
            }
        }
        self.main_view();
        self.pane.key("escape");
        self.menu_open = false;
        self.summary = None;
        self.evidence = None;
        self.roster_open = false;
        self.discovering = false;
        self.expanded = None;
        self.context_open = false;
        self.full_page = false;
        self.chosen = None;
        self.read_from = 0;
    }
    /// Show a page, from wherever the panel is.
    pub(crate) fn go(&mut self, to: Spot) {
        if self.pane.editing_goal() {
            return;
        }
        // Whoever goes on is done with the rating.
        let written = self.settle_rating(false);
        self.trail.quiet = true;
        // The data is the last frame's: a page opens at once, and the next beat reads anew. A
        // rating that was written just now is no part of it, so then it is read at once.
        let navigating = std::mem::replace(&mut self.navigating, !written);
        self.clear_page();
        match to {
            Spot::Home | Spot::Detail | Spot::Team => {}
            Spot::Tab(tab) => {
                self.pane.key(NAV[tab].1);
                // The frame closes a page with nothing on it: then its own words say so.
                self.finish("open page");
                if self.active() == 0 && matches!(tab, 1 | 2) {
                    self.expanded = Some(8 + tab);
                }
            }
            Spot::Card(card) => self.expanded = Some(card),
            Spot::Dreamer => self.discovering = true,
            Spot::Duck => self.evidence = Some(self.pane.native_latest_evidence()),
            Spot::Figure => {
                self.pane.key("i");
            }
            Spot::Agents => {
                self.pane.key("a");
            }
            Spot::Folded(kind) => {
                self.pane.key(&format!("stack:{kind}"));
            }
            Spot::Menu => self.menu_open = true,
            Spot::Summary => self.summary = Some(self.pane.native_summary()),
            Spot::Log => self.summary = Some(self.pane.native_log()),
            Spot::Work => self.summary = Some(theme::bento::work_page(self)),
            Spot::Goals(_) => {
                if self.pane.native_goal_context_current() {
                    self.pane.key("G");
                }
            }
        }
        self.trail.quiet = false;
        self.draw("open page");
        self.navigating = navigating;
    }
    /// Back to the page before this one. False on Home, where there is none.
    pub(crate) fn go_back(&mut self) -> bool {
        let here = self.spot();
        if here == Spot::Home {
            return false;
        }
        if here == Spot::Detail {
            // It closes onto the page under it. That is the page the person came from, or the
            // way there went on from it: over a menu, say.
            self.trail.quiet = true;
            self.pane.key("escape");
            self.trail.quiet = false;
        }
        let to = loop {
            match self.trail.before.pop() {
                None => break Spot::Home,
                Some(spot) if spot == here => {}
                Some(spot) => break spot,
            }
        };
        let landing = self.trail.place(&to);
        self.trail.list = Place::default();
        if self.spot() == to {
            self.trail.here = Some(to);
            self.draw("back");
        } else {
            self.trail.here = None;
            self.go(to);
        }
        self.trail.landing = landing;
        true
    }
    /// The list of the open page was scrolled, or has just been laid out.
    pub(crate) fn scrolled(&mut self, list: &str, y: f32) {
        self.trail.list = (list.to_owned(), y);
    }
    /// Once after Back: the list to scroll, and how far.
    pub(crate) fn take_landing(&mut self) -> Option<(String, f32)> {
        self.trail.landing.take()
    }
}

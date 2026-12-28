use super::*;
use csr_engine::companion::dreams::{same_question, RATINGS};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Deck {
    pub cards: Vec<Value>,
    pub index: usize,
    pub review: Option<(String, String)>,
    pub feedback: Option<&'static str>,
    /// The dream answered last on Home, and the answer. An asked dream stays open.
    pub done: Option<(String, String)>,
    /// A rating that can still be taken back. It is written already: the Undo writes the reversal.
    /// Until its time is over, or the person goes on, its dream stays in view, so the next one
    /// never looks rated.
    pub rating: Option<Rating>,
}
pub(super) struct Rating {
    pub id: String,
    pub choice: String,
    pressed: Instant,
    /// Only this rating stopped the dream on its way to the agent.
    free: bool,
}
/// How long "Undo" stands beside a rating.
pub(super) const UNDO_FOR: Duration = Duration::from_secs(8);
/// Whether the pane says that the answer was kept or the question went out
/// (`Pane::native_dream_choice`). Anything else leaves the dream as it was.
pub(super) fn kept(said: &str) -> bool {
    matches!(
        said,
        "Saved"
            | "Draft is in Claude's prompt. Press Enter there to send."
            | "Draft prepared · Not sent"
            | "Sent to the agent"
            | "Sent, but not confirmed"
            | "It had already gone"
            | "Goes with your next message"
    )
}
impl Deck {
    pub fn current(&self) -> Option<&Value> {
        self.cards.get(self.index)
    }
    pub fn page(&self) -> usize {
        if self.cards.is_empty() {
            0
        } else {
            self.index + 1
        }
    }
    pub fn neighbor(&self, step: isize) -> Option<usize> {
        let n = self.index.checked_add_signed(step)?;
        (n < self.cards.len()).then_some(n)
    }
    fn update(&mut self, cards: Vec<Value>, featured: Option<&str>) {
        let old = self.current();
        let anchor = old.and_then(|d| d["id"].as_str()).or(featured);
        let index = anchor
            .and_then(|id| cards.iter().position(|d| d["id"] == id))
            .unwrap_or_else(|| self.index.min(cards.len().saturating_sub(1)));
        if old != cards.get(index) {
            self.review = None;
            self.feedback = None;
        }
        self.index = index;
        self.cards = cards;
    }
}

impl State {
    /// Write a rating at once, and show its Undo. Another answer in its time takes it back first.
    /// True when the press is dealt with.
    fn rate(&mut self, dream: &Value, choice: &str) -> bool {
        if !RATINGS.contains(&choice) {
            return false;
        }
        let same = self.rating_of(dream).map(|r| r.choice == choice);
        match same {
            Some(true) => return true,
            Some(false) => {
                if !self.take_back() {
                    self.draw("dream choice");
                    return true;
                }
            }
            None => {
                self.settle_rating(false);
            }
        }
        let now = self.now();
        self.deck.done = None;
        let said = match self.pane.native_rate(dream, choice, now) {
            Ok(free) => {
                self.deck.rating = Some(Rating {
                    id: dream["id"].as_str().unwrap_or_default().to_owned(),
                    choice: choice.to_owned(),
                    pressed: Instant::now(),
                    free,
                });
                None
            }
            Err(said) => Some(said),
        };
        self.draw("dream choice");
        self.deck.feedback = said;
        true
    }
    /// The rating of this dream, while it can still be taken back.
    pub(super) fn rating_of(&self, dream: &Value) -> Option<&Rating> {
        let rating = self.deck.rating.as_ref();
        rating.filter(|r| dream["id"] == r.id.as_str())
    }
    /// How long the last rating can still be taken back.
    pub(super) fn undo_left(&self) -> Option<Duration> {
        let rating = self.deck.rating.as_ref()?;
        Some(UNDO_FOR.saturating_sub(rating.pressed.elapsed()))
    }
    pub(super) fn undo_rating(&mut self) {
        self.take_back();
        self.draw("dream choice");
    }
    /// Write the reversal of the last rating: its dream is open again. False when that could not
    /// be written: then the rating stands, with its Undo.
    fn take_back(&mut self) -> bool {
        let now = self.now();
        let Some(rating) = &self.deck.rating else {
            return true;
        };
        let said = (self.pane).native_undo_rating(&rating.id, &rating.choice, rating.free, now);
        let done = said != "Couldn’t undo";
        if done {
            self.settle_rating(false);
        }
        self.deck.feedback = Some(said).filter(|said| !said.is_empty());
        done
    }
    /// The time of the Undo is over, or the person goes on. True when there was one.
    pub(super) fn settle_rating(&mut self, draw: bool) -> bool {
        if self.deck.rating.take().is_none() {
            return false;
        }
        self.pane.native_settle_rating();
        if draw {
            self.draw("dream choice");
        }
        true
    }
    pub(super) fn answer_home_dream(&mut self, shown: &Value, choice: &str) {
        if self.active() != 0
            || self.expanded.is_some()
            || self.full_page
            || self.evidence.is_some()
            || self.pane.editing_goal()
            || !(self.pane.native_dreams().iter()).any(|d| same_question(shown, d))
        {
            return;
        }
        if self.rate(shown, choice) {
            return;
        }
        let said = self
            .pane
            .native_dream_choice(shown, choice, None, self.now());
        self.deck.feedback = Some(said);
        if kept(said) {
            let id = shown["id"].as_str().unwrap_or_default();
            self.deck.done = Some((id.to_owned(), choice.to_owned()));
        }
        self.draw("dream choice");
    }

    fn reading_dream(&self) -> bool {
        (self.discovering || self.active() == 3)
            && self.evidence.is_none()
            && !self.roster_open
            && self.expanded.is_none()
            && !self.full_page
            && !self.pane.editing_goal()
            && self.pane.edition.detail.is_none()
            && theme::bento::edition_enabled()
    }
    pub(super) fn refresh_deck(&mut self) {
        if !self.reading_dream() {
            let old = std::mem::take(&mut self.deck);
            self.deck.rating = old.rating;
            if self.active() == 0 {
                self.deck.feedback = old.feedback;
                self.deck.done = old.done;
            }
            return;
        }
        let top = self
            .pane
            .acts
            .values()
            .find(|a| !a["lost"].is_string() && a["dream"].is_string())
            .and_then(|a| a["dream"].as_str());
        let cards = self.pane.native_dreams();
        self.deck.update(cards, top);
    }
    pub(super) fn turn_dream(&mut self, step: isize) {
        if !self.reading_dream() {
            return;
        }
        if self.settle_rating(true) && step > 0 {
            // The rated one left its place, and the next one stands there.
            return;
        }
        if let Some(n) = self.deck.neighbor(step) {
            self.chosen = None;
            self.deck.index = n;
            self.deck.review = None;
            self.deck.feedback = None;
            self.draw(if step > 0 {
                "next dream"
            } else {
                "previous dream"
            });
        }
    }
    pub(super) fn answer_dream(&mut self, choice: &str) {
        if !self.reading_dream() {
            return;
        }
        let Some(d) = self.deck.current().cloned() else {
            return;
        };
        if choice == "review" {
            self.deck.review = self.pane.native_repeat_preview(&d);
            self.deck.feedback = self
                .deck
                .review
                .is_none()
                .then_some("Check the existing draft");
        } else if choice == "cancel" {
            self.deck.review = None;
        } else if self.rate(&d, choice) {
            return;
        } else {
            let ticket = self.deck.review.take();
            let now = self.now();
            self.deck.feedback = Some(self.pane.native_dream_choice(
                &d,
                choice,
                ticket.as_ref().map(|t| t.0.as_str()),
                now,
            ));
        }
        // An answer changes the card, and a changed card drops what was said of it: this was said
        // of the answer itself.
        let said = self.deck.feedback;
        self.draw("dream choice");
        if self.deck.current().is_some_and(|c| c["id"] == d["id"]) {
            self.deck.feedback = said;
        }
    }
    pub(super) fn deck_key(&mut self, k: &str) -> bool {
        if !self.reading_dream() || self.deck.current().is_none() {
            return false;
        }
        match k {
            "u" if self.deck.rating.is_some() => self.undo_rating(),
            "left" => self.turn_dream(-1),
            "right" => self.turn_dream(1),
            "escape" if self.deck.review.is_some() => self.answer_dream("cancel"),
            "1" | "2" | "3" | "4" | "y" => {
                if self.deck.current().is_some_and(|d| d["answer"].is_null()) && k != "y" {
                    self.answer_dream(match k {
                        "1" => "helpful",
                        "2" => "thought_of_it",
                        "3" => "not_relevant",
                        _ => "ask_claude",
                    })
                }
            }
            _ => return false,
        }
        true
    }
}

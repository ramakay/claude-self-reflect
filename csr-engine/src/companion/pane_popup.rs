use super::*;
use crate::companion::render::instrument::Composition;
use crate::companion::{bridge_view, handoff, paths, render, vendor_copy};
use std::borrow::Cow;

#[cfg(test)]
#[path = "pane_pin_tests.rs"]
mod pin_tests;

const CARDS: [ObsCard; 6] = [
    ObsCard::Confusing,
    ObsCard::ShouldBe,
    ObsCard::More,
    ObsCard::Lost,
    ObsCard::Handed,
    ObsCard::Bridge,
];

fn card_items_mut(c: &mut Composition, card: ObsCard) -> &mut Vec<Value> {
    match card {
        ObsCard::Confusing => &mut c.confusing,
        ObsCard::ShouldBe => &mut c.should_be,
        ObsCard::More => &mut c.more,
        ObsCard::Lost => &mut c.lost,
        ObsCard::Handed => &mut c.handed,
        ObsCard::Bridge => &mut c.bridge_items,
    }
}

impl Pane {
    pub(super) fn popup_frame<'a>(
        &mut self,
        c: &'a Composition,
    ) -> (Cow<'a, Composition>, Option<PopupAt>) {
        self.bridge_actions.refresh(&c.bridge_items);
        for card in CARDS {
            let items = match card {
                ObsCard::More => &self.more,
                ObsCard::Lost => &self.lost_items,
                _ => {
                    c.items(card)
                        .clone_into(&mut self.drawn_items[card as usize]);
                    &self.drawn_items[card as usize]
                }
            };
            let field = match card {
                ObsCard::Handed | ObsCard::Lost => "key",
                ObsCard::Bridge => "id",
                _ => "line",
            };
            self.obs_lines[card as usize] = items
                .iter()
                .map(|item| string(&item[field]).to_owned())
                .collect();
        }
        let mut composition = Cow::Borrowed(c);
        #[cfg(feature = "rune-native")]
        self.refresh_native_goals(&c.bridge);
        self.goal_room.clone_from(&c.bridge.room);
        self.goal_list = c.bridge.goals.clone().unwrap_or_default();
        if self.open_goals {
            self.open_goals = false;
            self.open_goal_sheet();
        }
        let Some(popup) = self.popup.clone() else {
            self.popup_copy = None;
            self.popup_send = None;
            self.popup_for = None;
            return (composition, None);
        };
        let live = self.popup_place(&popup);
        if popup.card == ObsCard::Bridge && popup.line == bridge_view::TEAM_ID && live.is_none() {
            // A Team sheet is live room state, not historical evidence. In particular,
            // do not keep a pinned invitation after the room or its viewer disappears.
            self.close_popup();
            self.popup_copy = None;
            self.popup_send = None;
            self.popup_for = None;
            return (composition, None);
        }
        let index = live.unwrap_or(popup.index);
        let at = PopupAt {
            card: popup.card,
            index,
            copied: popup.copied,
            note: popup.note,
            scroll: popup.scroll,
        };
        if live.is_none() {
            card_items_mut(composition.to_mut(), popup.card).clone_from(&self.pinned_items);
        }
        // The first popup frame can already be missing the turn acknowledged on open.
        // Hydrate its saved stub once. Later missing frames keep the last hydrated body.
        match popup.card {
            ObsCard::Bridge if popup.line == crate::companion::render::goals::ID => {
                if let Some(item) = composition.to_mut().bridge_items.get_mut(index) {
                    *item = self.goal_ui.item(c.bridge.goals.as_deref());
                }
            }
            ObsCard::Bridge if live.is_some() || self.popup_for.is_none() => {
                if !popup.group.is_empty() {
                    let items = &mut composition.to_mut().bridge_items;
                    let mut detail = Vec::new();
                    let mut seen = std::collections::HashSet::new();
                    for id in &popup.group {
                        if let Some(item) = items
                            .iter()
                            .chain(&self.pinned_items)
                            .find(|v| v["id"] == *id)
                        {
                            for row in array(&item["turn_detail"]) {
                                if seen.insert(string(&row["id"]).to_owned()) {
                                    detail.push(row.clone());
                                }
                            }
                        }
                    }
                    if let Some(item) = items.get_mut(index) {
                        item["turn_detail"] = json!(detail);
                    }
                }
                let mut items = bridge_view::hydrate_popup_items(
                    &self.paths.keep,
                    &composition.bridge_items,
                    &popup.line,
                    c.now,
                );
                self.bridge_actions.restore(&mut items, &popup.line);
                composition.to_mut().bridge_items = items;
            }
            ObsCard::Lost if live.is_some() => {
                composition.to_mut().lost = self.lost_with_handoff(&popup.line);
            }
            ObsCard::More if live.is_some() => composition.to_mut().more.clone_from(&self.more),
            _ => {}
        }
        if live.is_some() || self.popup_for.is_none() {
            composition
                .items(popup.card)
                .clone_into(&mut self.pinned_items);
        }
        let detail = composition.detail(at);
        (self.popup_copy, self.popup_send) = action_texts(detail.as_ref());
        self.popup_for = Some((popup.card, popup.line));
        if let Some(p) = &mut self.popup {
            p.index = index;
        }
        (composition, Some(at))
    }

    /// The first observation card with items on it: the one the number keys and `o` open.
    pub(super) fn first_card(&self) -> Option<ObsCard> {
        [ObsCard::Confusing, ObsCard::ShouldBe]
            .into_iter()
            .find(|card| !self.obs_lines[*card as usize].is_empty())
    }
    /// Show item `index` of `card` in full. False when the card has no such item.
    pub(super) fn open_observation(&mut self, card: ObsCard, index: usize) -> bool {
        let Some(line) = self.obs_lines[card as usize].get(index) else {
            return false;
        };
        if card == ObsCard::Bridge {
            if let Some(item) = self.bridge_actions.open(line) {
                bridge_view::mark_opened(&self.paths.keep, &self.sid, &[item]);
            }
        }
        if card == ObsCard::Lost {
            // Reload the handoff and draft from the live session on each open.
            self.handoff_done.remove(line);
            self.handoff_gen += 1;
            if self.handoff_wait.as_ref().is_some_and(|(k, _)| k == line) {
                self.handoff_wait = None;
            }
            self.popup_copy = None;
            self.popup_send = None;
        }
        self.pinned_items = match card {
            ObsCard::More => self.more.clone(),
            ObsCard::Lost => self.lost_items.clone(),
            _ => self.drawn_items[card as usize].clone(),
        };
        self.popup_for = None;
        self.popup = Some(Popup {
            card,
            line: line.clone(),
            index,
            copied: false,
            note: None,
            scroll: 0,
            group: Vec::new(),
        });
        true
    }
    /// Open "What CSR told Claude" as a tap on its row does. For the checks of the popup at sizes
    /// whose picture draws no such row.
    #[doc(hidden)]
    pub fn open_handed(&mut self) -> bool {
        self.open_observation(ObsCard::Handed, 0)
    }
    /// A live row must have the same identity as the item that was opened.
    fn same_popup_item(&self, popup: &Popup, index: usize) -> bool {
        let original = self.pinned_items.get(popup.index);
        match popup.card {
            ObsCard::Confusing | ObsCard::ShouldBe => {
                // The evidence contains both the turn citation and the quote from that turn.
                original
                    .zip(self.drawn_items[popup.card as usize].get(index))
                    .is_some_and(|(old, live)| old["evidence"] == live["evidence"])
            }
            ObsCard::More => {
                original.map(|item| &item["title"])
                    == self.more.get(index).map(|item| &item["title"])
            }
            _ => true, // The card line already holds the Bridge ID, handed key or thread key.
        }
    }

    pub(super) fn popup_place(&self, popup: &Popup) -> Option<usize> {
        let mut matches = self.obs_lines[popup.card as usize]
            .iter()
            .enumerate()
            .filter(|(i, line)| **line == popup.line && self.same_popup_item(popup, *i));
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    }
    /// The lines of the shortened rows, as the frame just drawn left them.
    pub(super) fn sync_more_lines(&mut self) {
        self.obs_lines[ObsCard::More as usize] = self
            .more
            .iter()
            .map(|i| string(&i["line"]).to_owned())
            .collect();
        self.obs_lines[ObsCard::Lost as usize] = self
            .lost_items
            .iter()
            .map(|i| string(&i["key"]).to_owned())
            .collect();
    }
    /// Close the popup, and go back to the page it was opened from, if another.
    pub(super) fn close_popup(&mut self) {
        self.popup = None;
        self.pinned_items.clear();
        if let Some((view, threads)) = self.popup_return.take() {
            self.view = view;
            self.instrument_open.threads = threads;
        }
    }
    /// Open the handoff popup for `thread` (a Lost and found thread as its page holds it), from a
    /// page that draws no popup of its own: the popup floats over the Monologue, and closing it
    /// returns to that page.
    pub(super) fn open_handoff(&mut self, thread: &Value) {
        let key = string(&thread["key"]).to_owned();
        if !thread.is_object() || key.is_empty() {
            return;
        }
        let mut item = thread.clone();
        item["line"] = thread["text"].clone();
        self.lost_items = vec![item];
        self.obs_lines[ObsCard::Lost as usize] = vec![key];
        if self.view != "main" && self.popup_return.is_none() {
            self.popup_return = Some((self.view.clone(), self.instrument_open.threads));
            self.view = "main".into();
            self.instrument_open.threads = true;
        }
        self.open_observation(ObsCard::Lost, 0);
    }
    /// Take the conversation read if it has finished. A read whose popup is no longer the open
    /// Lost and found one is dropped, so the pane is not kept busy for nothing.
    pub(super) fn poll_handoff(&mut self) {
        let Some((waiting, receive)) = self.handoff_wait.take() else {
            return;
        };
        let wanted = self
            .popup
            .as_ref()
            .is_some_and(|p| p.card == ObsCard::Lost && p.line == waiting);
        if !wanted {
            return;
        }
        match receive.try_recv() {
            Ok(facts) => {
                self.handoff_done.insert(waiting, facts);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.handoff_wait = Some((waiting, receive));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.handoff_done.insert(
                    waiting,
                    json!({"stats_note": "The read of this conversation failed."}),
                );
            }
        }
    }
    /// Whether a conversation read is still running for a Lost and found popup.
    pub fn handoff_pending(&self) -> bool {
        self.handoff_wait.is_some()
    }
    /// The threads of Lost and found as the last frame drew them; the one whose popup is open
    /// (`key`) carries what CSR holds about its conversation, or `reading` while that is read.
    pub(super) fn lost_with_handoff(&mut self, key: &str) -> Vec<Value> {
        self.poll_handoff();
        let mut items = self.lost_items.clone();
        let Some(item) = items.iter_mut().find(|i| i["key"] == key) else {
            return items;
        };
        if !self.handoff_done.contains_key(key)
            && self.handoff_wait.as_ref().is_none_or(|(k, _)| k != key)
        {
            let thread = item.clone();
            if self.persist {
                let (send, receive) = std::sync::mpsc::channel();
                let paths = self.paths.clone();
                std::thread::spawn(move || {
                    let _ = send.send(handoff::gather(&paths, &thread));
                });
                self.handoff_wait = Some((key.to_owned(), receive));
            } else {
                // A one-shot run has no draw loop to hold up.
                self.handoff_done
                    .insert(key.to_owned(), handoff::gather(&self.paths, &thread));
            }
        }
        match self.handoff_done.get(key) {
            Some(facts) => item["handoff"] = facts.clone(),
            None => item["reading"] = json!(true),
        }
        items
    }
    /// The item of `more` that holds `title` and the story's words, added when it is not there.
    pub(super) fn keep_more(
        more: &mut Vec<Value>,
        title: &str,
        composition: &Composition,
    ) -> usize {
        let item = json!({"title": title, "line": render::instrument::story_full(composition)});
        more.iter().position(|m| *m == item).unwrap_or_else(|| {
            more.push(item);
            more.len() - 1
        })
    }
    /// What each terminal row of the popup's footer answers: the keys the picture drew on it.
    pub(super) fn popup_key_acts(&mut self) {
        let Some(metrics) = self.instrument_metrics.as_ref() else {
            return;
        };
        let Some(picture) = self.placed.first() else {
            return;
        };
        let cell = render::kitty::cell_size();
        let (cols, rows) = (picture.cols, picture.rows as f32 * cell.1 as f32);
        let at = |y: f32| y / metrics.height * rows;
        let col = |x: f32| (metrics.content_left + x / 605. * metrics.content_width) * cols as f32;
        let mut by_row: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
        for (key, left, right, top, bottom) in &metrics.popup_keys {
            let first = (at(*top) / cell.1 as f32).floor().max(0.) as usize;
            let last = (at(*bottom) / cell.1 as f32).floor().max(0.) as usize;
            for row in first..=last {
                by_row.entry(row).or_default().push(json!([
                    col(*left).floor().max(0.) as usize,
                    col(*right).ceil() as usize,
                    key
                ]));
            }
        }
        for (row, keys) in by_row {
            self.acts
                .insert(row, json!({"key": "legend", "keys": keys}));
        }
    }
    /// The text the watch loop should put on the clipboard, once.
    pub fn take_copy(&mut self) -> Option<String> {
        self.copy_out.take()
    }
    /// The items a step in the popup goes through, in the order the pane draws them: Confused
    /// Claude's, the should-be's, then the story. A shortened row steps among its own kind.
    pub(super) fn walk(&self, at: (ObsCard, usize)) -> Vec<(ObsCard, usize)> {
        let story = self.story.map(|i| (ObsCard::More, i));
        if at.0 == ObsCard::Lost {
            return (0..self.obs_lines[ObsCard::Lost as usize].len())
                .map(|i| (ObsCard::Lost, i))
                .collect();
        }
        if at.0 == ObsCard::More && story != Some(at) {
            return (0..self.obs_lines[ObsCard::More as usize].len())
                .map(|i| (ObsCard::More, i))
                .collect();
        }
        [ObsCard::Confusing, ObsCard::ShouldBe]
            .into_iter()
            .flat_map(|card| (0..self.obs_lines[card as usize].len()).map(move |i| (card, i)))
            .chain(story)
            .collect()
    }
    /// Recheck a displayed invitation at copy time, even before the next frame. The time is the
    /// frame's clock carried forward, so a member who left since that frame is still seen to be gone.
    pub(super) fn team_invitation_current(&self, popup: &Popup) -> bool {
        if popup.card != ObsCard::Bridge || popup.line != bridge_view::TEAM_ID {
            return true;
        }
        let Some(item) = self.pinned_items.get(popup.index) else {
            return false;
        };
        if item["invitation"].is_null() {
            return true;
        }
        let viewer = crate::bridge::team::Viewer {
            session: &self.sid,
            ..Default::default()
        };
        let snap = bridge_view::load_for_pane(
            &self.paths.keep,
            &self.root,
            viewer,
            crate::bridge::store::now_secs() - self.clock_ahead,
            false,
            &mut bridge_view::FrameRuns::new(&mut Default::default()),
        );
        snap.team_invitation
            .and_then(|invite| serde_json::to_value(invite).ok())
            .is_some_and(|invite| invite == item["invitation"])
    }

    /// Whether the frame last drawn is of the popup that is open now.
    pub(super) fn popup_drawn(&self) -> bool {
        self.popup_for.as_ref().map(|(card, line)| (*card, line))
            == self.popup.as_ref().map(|p| (p.card, &p.line))
    }
    /// `j` and `k` on the "What CSR told Claude" popup: three rows a press, never past the
    /// popup's last row as the last picture drew it.
    pub(super) fn scroll_popup(&mut self, by: isize) {
        let max = self
            .instrument_metrics
            .as_ref()
            .map_or(self.text_popup_max, |m| m.popup_scroll_max);
        if let Some(popup) = self.popup.as_mut() {
            popup.scroll = (popup.scroll as isize + 3 * by).clamp(0, max as isize) as usize;
        }
    }
    /// `s`: type the popup's message into the agent's prompt, never pressing Enter, and say how it went.
    pub(super) fn send_popup(&mut self) {
        let Some(text) = self.popup_send.clone().filter(|_| self.popup_drawn()) else {
            return;
        };
        let provider = vendor_copy::session_provider(&self.sid);
        let outcome = match send::agent_pane(self.agent.as_deref()) {
            None => vendor_copy::SendOutcome::NoPane,
            Some(agent)
                if send::send_draft_for(
                    Some(&agent),
                    &text,
                    self.agent.as_deref(),
                    provider,
                    Some((&self.paths, &self.sid)),
                ) =>
            {
                send::focus_back();
                vendor_copy::SendOutcome::Typed
            }
            Some(_) => vendor_copy::SendOutcome::NotAtPrompt,
        };
        if let Some(popup) = self.popup.as_mut() {
            popup.copied = false;
            popup.note = Some(vendor_copy::send_popup_note(provider, outcome));
        }
    }
    /// `x`: hide the popup's item for this session, record it as a no in the likes log, close.
    pub(super) fn dismiss_popup(&mut self) {
        let Some(popup) = self.popup.clone() else {
            return;
        };
        let card = match popup.card {
            ObsCard::Confusing => "confusing_claude",
            ObsCard::ShouldBe => "should_be",
            ObsCard::More | ObsCard::Lost | ObsCard::Handed | ObsCard::Bridge => return,
        };
        let key = observation::dismiss_key(&self.sid, card, &popup.line);
        // A PNG export reads the owner's log and never writes to it.
        if !self.exporting {
            let act = json!({"key": key, "source": "observation", "title": popup.line});
            let _ = send::keep_like(&self.paths, &act, false, paths::now());
        }
        self.dismissed.insert(key);
        // A key that comes before the next frame must not find it either.
        self.obs_lines[popup.card as usize].retain(|l| *l != popup.line);
        self.drawn_items[popup.card as usize].retain(|item| item["line"] != popup.line);
        self.close_popup();
    }
}

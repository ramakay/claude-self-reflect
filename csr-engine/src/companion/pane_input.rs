use super::*;
use crate::companion::{bridge_view, codex_compact, paths, render};

/// What `c` copies and `s` types for a popup: nothing when the popup has no such text yet (a
/// handoff still being read), so a key then does nothing and never copies an empty draft.
pub(super) fn action_texts(
    detail: Option<&observation::Detail>,
) -> (Option<String>, Option<String>) {
    let keep = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    detail.map_or((None, None), |d| (keep(&d.copy), keep(&d.send)))
}

#[derive(Default)]
pub(super) struct BridgeActions {
    targets: BTreeMap<String, (Value, bool)>,
    opened: Option<Value>,
}

impl BridgeActions {
    pub(super) fn refresh(&mut self, items: &[Value]) {
        self.targets.clear();
        for item in items.iter().filter(|item| item["prompt_item"].is_object()) {
            self.targets.insert(
                string(&item["id"]).to_owned(),
                (item["prompt_item"].clone(), item["primary_action"] == true),
            );
        }
    }

    pub(super) fn open(&mut self, id: &str) -> Option<String> {
        self.opened = self.targets.get(id).map(|(item, _)| item.clone());
        self.opened
            .as_ref()
            .and_then(|item| item["id"].as_str())
            .or_else(|| id.starts_with("b1_").then_some(id))
            .map(str::to_owned)
    }

    pub(super) fn restore(&mut self, items: &mut [Value], id: &str) {
        if let Some(item) = items.iter_mut().find(|item| item["id"] == id) {
            if item["prompt_item"].is_object() {
                self.opened = Some(item["prompt_item"].clone());
            } else if let Some(target) = &self.opened {
                // Acknowledgement can remove the prompt from the next live snapshot.
                item["prompt_item"] = target.clone();
            }
        }
    }
}

impl Pane {
    /// The keys of a Codex compaction that counts down or is offered, for the legend.
    pub(super) fn compact_keys(&self) -> Vec<(&'static str, &'static str)> {
        let view = codex_compact::view(&self.paths, &self.sid, paths::now());
        match view["state"].as_str() {
            Some("countdown") => vec![("1", "compact"), ("0", "cancel")],
            Some("offer") => vec![("1", "compact"), ("0", "not now")],
            _ => vec![],
        }
    }

    /// Whether the picture panel draws this pane: its own card says and presses the compactor's
    /// things (`compact_card.rs`), so a key here would act on what is not in the picture.
    fn compact_has_card(&self) -> bool {
        #[cfg(feature = "rune-native")]
        return self.native;
        #[cfg(not(feature = "rune-native"))]
        false
    }
    /// The Codex compactor's line for the page, unless a card of its own says it.
    pub(super) fn compact_notice(&self, view: &Value, now: f64) -> Value {
        if self.compact_has_card() {
            return Value::Null;
        }
        codex_compact::notice(view, now)
    }

    /// A key of the Codex compactor's own actions; false when it is not one now.
    fn compact_key(&mut self, key: &str) -> bool {
        if self.exporting
            || self.compact_has_card()
            || self.view != "main"
            || !matches!(key, "0" | "1" | "A" | "C")
        {
            return false;
        }
        let now = paths::now();
        let view = codex_compact::view(&self.paths, &self.sid, now);
        let Some(id) = array(&view["actions"])
            .iter()
            .find(|action| action["key"] == key)
            .and_then(|action| action["id"].as_str())
        else {
            return false;
        };
        let said = codex_compact::act(&self.paths, &self.sid, id)
            .unwrap_or_else(|_| "Could not do that. Try again.".into());
        self.bridge_notice = Some((said, now + 4.));
        true
    }

    pub fn key(&mut self, key: &str) -> bool {
        if self.handle_goal_key(key) {
            return true;
        }
        if self.popup.is_none() && self.compact_key(key) {
            return true;
        }
        let key = match key {
            "j/k" => "j",
            // The compactor's own keys, when it has nothing to do with them.
            "A" => "a",
            "C" => "c",
            key => key,
        };
        if self.popup_key(key) {
            return true;
        }
        match key {
            "s" | "x" if self.view == "main" && self.instrument_open.bridge => {
                self.bridge_action(key, false);
                return true;
            }
            // T (or a tap on the header's team row): the Team sheet, every session in the room.
            // N (or a tap on the name): "Where the work stands".
            "T" | "N" if self.view == "main" => {
                self.open_sheet(if key == "T" {
                    bridge_view::TEAM_ID
                } else {
                    crate::companion::stands::ID
                });
                return true;
            }
            "o" if self.view == "main" => {
                if let Some(card) = self.first_card() {
                    self.open_observation(card, 0);
                }
                return true;
            }
            // e: open the stack's first folded card under it, or close the one open.
            "e" if self.view == "main" => {
                let kinds = self.stack_kinds();
                if self.instrument_open.stack.is_some() {
                    self.instrument_open.stack = None;
                } else if let Some(first) = kinds.first() {
                    self.instrument_open = render::instrument::Open {
                        stack: Some(*first),
                        ..Default::default()
                    };
                }
                return true;
            }
            // n: the next folded card, while one is open.
            "n" if self.view == "main" && self.instrument_open.stack.is_some() => {
                let kinds = self.stack_kinds();
                let here = self.instrument_open.stack;
                let at = kinds.iter().position(|k| Some(*k) == here);
                self.instrument_open.stack = at.map_or(kinds.first().copied(), |i| {
                    kinds.get((i + 1) % kinds.len()).copied()
                });
                return true;
            }
            _ if key.starts_with("stack:") => {
                let kind = key["stack:".len()..].parse::<usize>().ok();
                if self.instrument_open.stack == kind {
                    self.instrument_open.stack = None;
                } else if kind.is_some_and(|k| self.stack_kinds().contains(&k)) {
                    self.instrument_open = render::instrument::Open {
                        stack: kind,
                        ..Default::default()
                    };
                }
                self.view = "main".into();
                return true;
            }
            "a" if self.view == "main" => {
                self.instrument_open.stack = None;
                self.instrument_open.agents = !self.instrument_open.agents;
                self.instrument_open.changes = false;
                self.instrument_open.threads = false;
                self.instrument_open.dreams = false;
                self.instrument_open.usage = false;
                self.instrument_open.bridge = false;
                self.instrument_open.scroll = 0;
                return true;
            }
            "v" if self.view == "main" => {
                self.instrument_open = render::instrument::Open {
                    usage: !self.instrument_open.usage,
                    ..Default::default()
                };
                return true;
            }
            "g" if self.view == "main" => {
                self.instrument_open.usage = false;
                self.instrument_open.stack = None;
                self.instrument_open.bridge = !self.instrument_open.bridge;
                self.instrument_open.changes = false;
                self.instrument_open.threads = false;
                self.instrument_open.dreams = false;
                self.instrument_open.agents = false;
                self.instrument_open.scroll = 0;
                return true;
            }
            "w" if self.view == "main"
                && (self.instrument_open.bridge || self.home_card_visible()) =>
            {
                if !self.exporting {
                    let now = paths::now();
                    match bridge_view::enable_bridge(&self.paths.keep, &self.paths.home) {
                        Ok(turned_on) => {
                            self.bridge_look.set(None);
                            self.bridge_notice = Some((
                                if turned_on {
                                    "Live bridge turned on.".into()
                                } else {
                                    bridge_view::BRIDGE_OFF_CLI_HINT.into()
                                },
                                now + 6.0,
                            ));
                        }
                        Err(e) => {
                            self.bridge_notice =
                                Some((format!("Couldn't enable bridge: {e}"), now + 6.0));
                        }
                    }
                }
                return true;
            }
            "u" if self.view == "main" && self.instrument_open.bridge => {
                if !self.exporting {
                    let now = paths::now();
                    if let Some(msg) =
                        bridge_view::toggle_mute_peer(&self.paths.keep, &self.root, &self.sid, now)
                    {
                        self.bridge_look.set(None);
                        self.bridge_notice = Some((msg, now + 6.0));
                    }
                }
                return true;
            }
            "h" if self.view == "main" => {
                if let Some(offer) = self.bridge_offer.clone().filter(|_| !self.exporting) {
                    let now = paths::now();
                    if let Some(msg) = bridge_view::accept_handoff_offer(
                        &self.paths.keep,
                        &self.root,
                        &self.sid,
                        &offer,
                        now,
                    ) {
                        self.bridge_look.set(None);
                        self.bridge_offer = None;
                        self.bridge_notice = Some((msg, now + 6.0));
                    }
                }
                return true;
            }
            "b" => {
                self.theme.toggle();
                return true;
            }
            "i" => {
                self.instrument_open.stack = None;
                self.instrument_open.figure = !self.instrument_open.figure;
                self.instrument_open.gauge = None;
                // The figure lives on Usage.
                self.instrument_open.changes = false;
                self.instrument_open.threads = false;
                self.instrument_open.usage = true;
                self.instrument_open.bridge = false;
                self.instrument_open.agents = false;
                self.instrument_open.dreams = false;
                self.view = "main".into();
                return true;
            }
            // A tap on one quota circle: the `i` page cut to that circle. Tapping the circle
            // that is open closes the page, as `i` does.
            _ if key.starts_with("gauge:") => {
                let Some(gauge) = render::instrument::Gauge::from_code(&key["gauge:".len()..])
                else {
                    return true;
                };
                let open = &mut self.instrument_open;
                open.usage = true;
                open.bridge = false;
                open.changes = false;
                open.threads = false;
                // The figure page replaces the accordion; closing it never brings one back.
                open.stack = None;
                if open.figure && open.gauge == Some(gauge) {
                    open.figure = false;
                    open.gauge = None;
                } else {
                    open.figure = true;
                    open.gauge = Some(gauge);
                }
                self.view = "main".into();
                return true;
            }
            "l" | "m" => {
                self.instrument_open.stack = None;
                self.instrument_open.changes = !self.instrument_open.changes;
                self.instrument_open.threads = false;
                self.instrument_open.dreams = false;
                self.instrument_open.usage = false;
                self.instrument_open.bridge = false;
                self.instrument_open.scroll = 0;
                self.instrument_open.agents = false;
                self.view = "main".into();
                return true;
            }
            "t" | "f" => {
                self.instrument_open.stack = None;
                self.instrument_open.threads = !self.instrument_open.threads;
                self.instrument_open.changes = false;
                self.instrument_open.dreams = false;
                self.instrument_open.usage = false;
                self.instrument_open.bridge = false;
                self.instrument_open.scroll = 0;
                self.instrument_open.agents = false;
                self.view = "main".into();
                return true;
            }
            "d" => {
                self.instrument_open.stack = None;
                self.instrument_open.dreams = !self.instrument_open.dreams;
                self.instrument_open.changes = false;
                self.instrument_open.threads = false;
                self.instrument_open.usage = false;
                self.instrument_open.bridge = false;
                self.instrument_open.scroll = 0;
                self.instrument_open.agents = false;
                self.view = "main".into();
                return true;
            }
            "y" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" if self.view == "main" => {
                if key == "y" && (self.waiting.is_none() || !self.home_card_visible()) {
                    return true;
                }
                let index = key.parse::<usize>().unwrap_or(1) - 1;
                if key == "1" && self.home_card_visible() {
                    if let Some(idx) = self.waiting {
                        self.open_observation(ObsCard::Bridge, idx);
                        return true;
                    }
                }
                if self.instrument_open.bridge {
                    let item = self
                        .instrument_metrics
                        .as_ref()
                        .and_then(|m| {
                            m.observation_rows
                                .iter()
                                .filter(|(card, _, _)| *card == ObsCard::Bridge)
                                .nth(index)
                                .map(|(_, item, _)| *item)
                        })
                        .or_else(|| {
                            self.bridge_turn_keys
                                .get(self.instrument_open.scroll + index)
                                .copied()
                        });
                    if let Some(item) = item {
                        self.open_observation(ObsCard::Bridge, item);
                    }
                    return true;
                }
                let answer = self
                    .acts
                    .iter()
                    .find(|(_, a)| a["dream"].is_string())
                    .map(|(r, a)| (*r, a.clone()));
                if let Some((row, act)) = answer {
                    if let Some(span) = array(&act["spans"]).get(index) {
                        // The middle of the span, so a shared edge cell can't answer for a neighbor.
                        let col = (num(&span[0]) + num(&span[1])) / 2.;
                        return self.click(row, col as usize, paths::now());
                    }
                }
                if matches!(key, "1" | "y")
                    && self
                        .acts
                        .values()
                        .any(|a| a["key"] == "instrument:dreams-on")
                {
                    return self.press_dreams_offer();
                }
                // With no dream asking for an answer, the number keys open the first card's items.
                if let Some(card) = self.first_card() {
                    self.open_observation(card, index);
                }
                return true;
            }
            "escape" if self.view == "main" => {
                self.instrument_open = Default::default();
            }
            _ => (),
        }
        match key {
            "q" => return false,
            "d" | "l" => {
                self.view = if key == "d" { "main" } else { "log" }.into();
                self.open = Value::Null;
            }
            "s" => {
                let view = match key {
                    "s" => "summary",
                    _ => "summary",
                };
                self.view = if self.view == view { "main" } else { view }.into();
                self.open = Value::Null;
                if self.view == "threads" {
                    self.threads_top = 0;
                }
            }
            "r" => {
                self.loaded = 0.;
                self.hold = None;
            }
            "escape" if matches!(self.view.as_str(), "summary" | "threads") => {
                self.view = "main".into();
                self.open = Value::Null;
            }
            "escape" => {
                self.open = Value::Null;
                self.top = 0;
                self.tall = false;
            }
            "m" => self.map_key(),
            "z" => {
                self.phone.zoom_key(self.herdr.as_ref());
            }
            "j" | "down" => self.scroll(3),
            "k" | "up" => self.scroll(-3),
            " " => self.scroll(12),
            _ => (),
        }
        true
    }

    /// Open the Bridge popup item `id` (the Team sheet, "Where the work stands") when it is there.
    fn open_sheet(&mut self, id: &str) {
        if let Some(at) = (self.obs_lines[ObsCard::Bridge as usize].iter()).position(|i| i == id) {
            self.open_observation(ObsCard::Bridge, at);
        }
    }

    fn first_visible_bridge_block(&self) -> Option<usize> {
        match &self.instrument_metrics {
            Some(metrics) => metrics
                .observation_rows
                .iter()
                .find_map(|(card, index, _)| (*card == ObsCard::Bridge).then_some(*index)),
            None => self
                .hits
                .values()
                .find_map(|(card, index)| (*card == ObsCard::Bridge).then_some(*index)),
        }
    }

    fn bridge_action(&mut self, key: &str, from_popup: bool) {
        if self.exporting || !crate::bridge::scope::is_enabled(&self.paths.keep) {
            return;
        }
        let page_item = (!from_popup)
            .then(|| self.first_visible_bridge_block())
            .flatten()
            .and_then(|index| self.obs_lines[ObsCard::Bridge as usize].get(index));
        let target = if from_popup {
            self.bridge_actions.opened.as_ref()
        } else {
            page_item
                .and_then(|id| self.bridge_actions.targets.get(id))
                .and_then(|(item, waiting)| waiting.then_some(item))
        };
        let Some(target) = target else {
            return;
        };
        if key == "x" {
            if let Some(id) = target["id"].as_str() {
                bridge_view::mark_opened(&self.paths.keep, &self.sid, &[id.to_owned()]);
                self.bridge_look.set(None);
                if from_popup {
                    self.close_popup();
                } else if let Some((_, waiting)) =
                    page_item.and_then(|id| self.bridge_actions.targets.get_mut(id))
                {
                    *waiting = false;
                    self.bridge_notice = Some(("Bridge item dismissed.".into(), paths::now() + 6.));
                }
            }
            return;
        }
        let Some((provider, prompt)) = observation::bridge_draft(target) else {
            return;
        };
        let note = match send::agent_pane(self.agent.as_deref()) {
            None => ("No agent pane to type into.", false),
            Some(agent)
                if send::send_draft_for(
                    Some(&agent),
                    &prompt,
                    self.agent.as_deref(),
                    provider,
                    from_popup.then_some((&self.paths, self.sid.as_str())),
                ) =>
            {
                send::focus_back();
                (
                    "Draft is in the agent's prompt. Press Enter there to send.",
                    true,
                )
            }
            Some(_) => ("The agent is not at its prompt. Nothing was typed.", false),
        };
        if from_popup {
            if let Some(popup) = self.popup.as_mut() {
                popup.copied = false;
                popup.note = Some(note);
            }
        } else {
            self.bridge_notice = Some((note.0.into(), paths::now() + 6.));
        }
    }

    /// Keys while the popup is up. It is modal: nothing else on the pane answers until it closes.
    pub(super) fn popup_key(&mut self, key: &str) -> bool {
        let Some(popup) = self.popup.clone() else {
            return false;
        };
        let (card, at) = (popup.card, self.popup_place(&popup).unwrap_or(0));
        // "What Self-Reflect used" (csr_use.rs) is a sectioned popup on the More card: it scrolls
        // as "What CSR told Claude" does, and steps to no other item.
        let sectioned = matches!(card, ObsCard::Handed | ObsCard::Bridge)
            || (card == ObsCard::More
                && self
                    .more
                    .get(at)
                    .is_some_and(|m| m["title"] == crate::companion::csr_use::TITLE));
        let walk = self.walk((card, at));
        let step = |by: isize| {
            let here = walk.iter().position(|w| *w == (card, at)).unwrap_or(0);
            walk.get((here as isize + by).rem_euclid(walk.len().max(1) as isize) as usize)
                .copied()
        };
        let stands = card == ObsCard::Bridge && popup.line == crate::companion::stands::ID;
        match key {
            // From "Where the work stands": T goes to the Team sheet, N closes it as it opened.
            "T" if stands => {
                self.close_popup();
                self.open_sheet(bridge_view::TEAM_ID);
            }
            "N" if stands => self.close_popup(),
            "s" | "x" if card == ObsCard::Bridge => self.bridge_action(key, true),
            "g" if card == ObsCard::Bridge => self.close_popup(),
            "escape" | "esc" | "q" => self.close_popup(),
            "c" => {
                if let Some(text) = self.popup_copy.clone().filter(|_| self.popup_drawn()) {
                    if !self.team_invitation_current(&popup) {
                        self.close_popup();
                        self.popup_copy = None;
                        self.popup_send = None;
                        self.popup_for = None;
                        return true;
                    }
                    self.copy_out = Some(text);
                    if let Some(popup) = self.popup.as_mut() {
                        popup.copied = true;
                        popup.note = None;
                    }
                }
            }
            // "What Self-Reflect used" is figures to read: nothing to type into Claude.
            "s" if sectioned && card == ObsCard::More => {}
            "s" => self.send_popup(),
            // Resume: the same text `s` types, for the popup that has this key.
            "r" if card == ObsCard::Handed => self.send_popup(),
            "j" | "down" if sectioned => self.scroll_popup(1),
            "k" | "up" if sectioned => self.scroll_popup(-1),
            "x" if card != ObsCard::Handed => self.dismiss_popup(),
            "n" | "right" | "tab" | "p" | "left" | "shift+tab" if sectioned => {}
            "j" | "down" | "n" | "right" | "tab" => {
                if let Some((card, to)) = step(1) {
                    self.open_observation(card, to);
                }
            }
            "k" | "up" | "p" | "left" | "shift+tab" => {
                if let Some((card, to)) = step(-1) {
                    self.open_observation(card, to);
                }
            }
            "b" => self.theme.toggle(),
            digit
                if !matches!(card, ObsCard::Handed | ObsCard::Bridge)
                    && digit.len() == 1
                    && ('1'..='9').contains(&digit.chars().next().unwrap_or(' ')) =>
            {
                let to = digit.parse::<usize>().unwrap_or(1) - 1;
                self.open_observation(card, to);
            }
            _ => (),
        }
        true
    }
}

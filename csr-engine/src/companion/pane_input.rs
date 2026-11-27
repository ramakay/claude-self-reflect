use super::*;
use crate::companion::{bridge_view, paths, render};

impl Pane {
    pub fn key(&mut self, key: &str) -> bool {
        if self.popup_key(key) {
            return true;
        }
        match key {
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
                    match bridge_view::toggle_bridge(&self.paths.keep, &self.paths.home) {
                        Ok(on) => {
                            self.bridge_look.set(None);
                            self.bridge_notice = Some((
                                if on {
                                    "Live bridge turned on.".into()
                                } else {
                                    "Live bridge turned off.".into()
                                },
                                now + 6.0,
                            ));
                        }
                        Err(e) => {
                            self.bridge_notice =
                                Some((format!("Couldn't switch bridge: {e}"), now + 6.0));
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
}

//! Pointer hit-testing and click dispatch for `Pane`.
use super::*;

impl Pane {
    // Both the pointer and number keys use this route. An Ask is a review request.
    // Keep the question open so the person can still rate it after the reply. A configured
    // editor (`CSR_ASK_SOCKET`) keeps its own verified route (`send::ask`).
    fn codex_dream_review(&mut self, act: &Value, now: f64) -> bool {
        if !act["dream"].is_string() {
            return false;
        }
        let id = string(&act["dream"]);
        self.dreams.poll(&self.paths);
        let root = self.root.to_string_lossy();
        let current = self
            .dreams
            .dreams(&root)
            .into_iter()
            .find(|d| d["id"] == id && d["session"] == self.sid && d["answer"].is_null());
        if let Some(dream) = &current {
            let notice = if dream["verdict"].is_object() {
                "Answered"
            } else {
                match string(&dream["duck"]) {
                    "sent" => "Sent to the agent",
                    "in_prompt" => "Press Enter there to send",
                    "unsure" => "Not confirmed",
                    _ => "",
                }
            };
            if !notice.is_empty() {
                self.bridge_notice = Some((notice.into(), now + 6.0));
                return true;
            }
        }
        if !self.sid.starts_with("codex:") || std::env::var_os("CSR_ASK_SOCKET").is_some() {
            return false;
        }
        let notice = if current.is_some() {
            send::dream_ask::request(
                &self.paths,
                &self.root,
                self.agent.as_deref(),
                &self.sid,
                id,
            )
        } else {
            "Dream changed · Refresh"
        };
        self.bridge_notice = Some((notice.into(), now + 6.0));
        true
    }
    // Deck navigation is read-only. The terminal's featured dream and its
    // pointer map stay intact, even when a previous question is selected.
    #[cfg(feature = "rune-native")]
    pub fn native_dreams(&self) -> Vec<Value> {
        let root = self.root.to_string_lossy();
        let mut cards = self.dreams.shown(&root);
        cards.retain(|d| {
            !self.sid.is_empty()
                && d["session"] == self.sid
                && (d["repo"].is_null() || d["repo"] == root.as_ref())
                && !string(&d["id"]).is_empty()
                && (d["answer"].is_null()
                    || matches!(string(&d["answer"]), "ask_claude" | "sent")
                    || d["label"].is_string())
        });
        cards
    }
    #[cfg(feature = "rune-native")]
    pub fn native_repeat_preview(&self, d: &Value) -> Option<(String, String)> {
        if d["answer"].is_null() {
            return None;
        }
        let ticket = send::ask::repeat_ticket(&self.paths, &self.sid, string(&d["id"]))?;
        Some((ticket, send::dream_draft(d)))
    }
    #[cfg(feature = "rune-native")]
    pub fn native_dream_choice(
        &mut self,
        shown: &Value,
        choice: &str,
        ticket: Option<&str>,
        now: f64,
    ) -> &'static str {
        use send::ask::Outcome;
        if !self.native
            || self.view != "main"
            || self.popup.is_some()
            || self.exporting
            || self.instrument_open.bridge
            || std::env::var("CSR_COMPANION_RENDERER").as_deref() != Ok("rune-v3-test")
        {
            return "Unavailable";
        }
        if std::env::var_os("CSR_RUNE_SNAPSHOT").is_some() {
            return "Snapshot · No changes made";
        }
        self.dreams.poll(&self.paths);
        let kept = self.native_dreams();
        let Some(kept) = kept.iter().find(|d| dreams::same_question(shown, d)) else {
            return "Question changed";
        };
        let id = string(&shown["id"]);
        let ask = choice == "ask_claude" && shown["answer"].is_null();
        if ask && std::env::var_os("CSR_ASK_SOCKET").is_none() {
            if kept["verdict"].is_object() {
                return "Answered";
            }
            if kept["duck"] == "sent" {
                return "Sent to the agent";
            }
            if let Some(said) = self.duck_ask(shown) {
                return said;
            }
            // Without the Bridge, a Claude pane still gets the question in its prompt, unsent.
            if !self.native_asks_in_prompt() {
                return "Enable Bridge for this agent";
            }
        }
        if ask && self.duck_handed(id) {
            return "Goes with your next message";
        }
        // Any answer stops the dream on its way to the agent by itself.
        let stopped = self.duck_stop(id);
        if ask {
            if kept["verdict"].is_object() || kept["duck"] == "sent" {
                return "The agent has it already";
            }
            if kept["duck"] == "in_prompt" {
                return "Press Enter there to send";
            }
            if !stopped {
                return "Not confirmed";
            }
        }
        if choice == "repeat" {
            let Some(ticket) = ticket.filter(|_| !shown["answer"].is_null()) else {
                return "Review first";
            };
            let result = send::ask::repeat(
                &self.paths,
                &self.sid,
                self.agent.as_deref(),
                id,
                &send::dream_draft(shown),
                ticket,
            );
            self.sent = json!([
                format!("dream:{id}"),
                result == Outcome::Verified,
                now,
                format!("{result:?}")
            ]);
        } else if !shown["answer"].is_null() {
            return "Already answered";
        } else if choice == "ask_claude"
            && self.sid.starts_with("codex:")
            && std::env::var_os("CSR_RUNE_IN_PANE").is_some()
            && std::env::var_os("CSR_ASK_SOCKET").is_none()
        {
            // Nothing is ever drafted into a Codex window.
            return "Turn on the Bridge for Codex first";
        } else if choice == "ask_claude" && self.native_asks_in_prompt() {
            return self.ask_in_prompt(id, &send::dream_draft(shown), now);
        } else if choice == "ask_claude" {
            self.ask_dream(
                &json!({"key":format!("dream:{id}"),"dream":id,"send":send::dream_draft(shown)}),
                now,
            );
        } else if matches!(choice, "helpful" | "thought_of_it" | "not_relevant") {
            if dreams::keep(
                &self.paths,
                &json!({"kind":"answer","id":id,"answer":choice,"at":now,"by":"pane"}),
            )
            .is_err()
            {
                return "Couldn’t save";
            }
            self.answered = Some((id.into(), choice.into(), now));
            self.hold = None;
            return "Saved";
        } else {
            return "Unavailable";
        }
        match string(&self.sent[3]) {
            "Verified" => "Draft prepared · Not sent",
            "Unresolved" => "Check the existing draft",
            _ => "Draft unavailable",
        }
    }
    /// Rune's panel beside a Claude session gives a question to the agent as the old pane does,
    /// as a line in its prompt. The separate window and configured editor use
    /// (`send::ask`), which is also the only one that can ask a second time.
    #[cfg(feature = "rune-native")]
    pub fn native_asks_in_prompt(&self) -> bool {
        std::env::var_os("CSR_RUNE_IN_PANE").is_some()
            && crate::companion::vendor_copy::is_claude_sid(&self.sid)
    }
    /// The question is kept as asked only once it is in the prompt: one that was not typed can
    /// be asked again.
    #[cfg(feature = "rune-native")]
    fn ask_in_prompt(&mut self, id: &str, line: &str, now: f64) -> &'static str {
        let agent = self.agent.clone();
        // After a `/clear` the question is another session's: it is not typed into this one.
        let same = agent.as_deref().is_some_and(|a| {
            send::session_state(&self.paths, a)
                .moved_from(&self.sid)
                .is_none()
        });
        let went = same && send::draft_line(agent.as_deref(), line);
        self.sent = json!([format!("dream:{id}"), went, now]);
        if !went {
            return "Claude is not at its prompt. Nothing was typed.";
        }
        send::focus_back();
        let answer = json!({"kind":"answer","id":id,"answer":"ask_claude","at":now,"by":"pane"});
        if dreams::keep(&self.paths, &answer).is_err() {
            return "Draft is in the prompt. Couldn’t save the answer.";
        }
        self.answered = Some((id.into(), "ask_claude".into(), now));
        self.hold = None;
        "Draft is in Claude's prompt. Press Enter there to send."
    }
    /// Resolve evidence only when the user opens the read-only inspector.
    #[cfg(feature = "rune-native")]
    pub fn native_latest_evidence(&self) -> (bool, Option<Value>) {
        let root = self.root.to_string_lossy();
        let settings =
            crate::companion::paths::read_json(&self.paths.home.join(".claude/settings.json"));
        let active = dreams::dreams_on_for(&self.paths, &self.sid, &settings);
        let item = self.dreams.dreams(&root).into_iter().find(|d| {
            !self.sid.is_empty()
                && d["session"] == self.sid
                && d["repo"].as_str() == Some(root.as_ref())
                && d["id"].as_str().is_some_and(|id| !id.is_empty())
        });
        (active, item)
    }
    /// Write a rating at once: neither a crash nor a restart loses it, and the duck sees it. The
    /// dream stays in view as it was until [`Pane::native_settle_rating`]. `Ok` says whether an
    /// Undo gives the dream back to the duck too: only this rating stopped it.
    #[cfg(feature = "rune-native")]
    pub fn native_rate(
        &mut self,
        shown: &Value,
        rating: &str,
        now: f64,
    ) -> Result<bool, &'static str> {
        self.duck_halt();
        self.dreams.held = None;
        let id = string(&shown["id"]);
        let free = self.duck_untouched(id);
        match self.native_dream_choice(shown, rating, None, now) {
            "Saved" => {
                self.dreams.held = Some(id.to_owned());
                Ok(free)
            }
            said => Err(said),
        }
    }
    /// Write that a rating is taken back: the dream is open again. What went wrong, else nothing.
    #[cfg(feature = "rune-native")]
    pub fn native_undo_rating(
        &mut self,
        id: &str,
        rating: &str,
        free: bool,
        now: f64,
    ) -> &'static str {
        self.dreams.poll(&self.paths);
        let dreams = self.dreams.dreams(&self.root.to_string_lossy());
        let stands = dreams.iter().find(|d| d["id"] == id);
        match stands.map(|d| string(&d["answer"])) {
            Some(said) if said == rating => {
                if dreams::keep(&self.paths, &dreams::undo_row(id, rating, now)).is_err() {
                    return "Couldn’t undo";
                }
            }
            // Another panel of this session took it back.
            Some("") => {}
            _ => return "Another answer came in",
        }
        self.dreams.held = None;
        self.answered = None;
        self.duck_undone(id, free);
        ""
    }
    /// The time of the Undo is over.
    #[cfg(feature = "rune-native")]
    pub fn native_settle_rating(&mut self) {
        self.dreams.held = None;
    }
    /// Share the Team sheet's actual roster with the native Home surface. No second room read.
    #[cfg(feature = "rune-native")]
    pub fn native_team_members(&self) -> &[Value] {
        self.drawn_items[ObsCard::Bridge as usize]
            .iter()
            .find(|item| item["id"] == "team" && item["kind"] == "team")
            .and_then(|item| item["team"].as_array())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    #[cfg(feature = "rune-native")]
    pub fn native_review_count(&self, skills: bool) -> usize {
        let card = if skills {
            ObsCard::ShouldBe
        } else {
            ObsCard::Confusing
        };
        self.drawn_items[card as usize].len()
    }

    #[cfg(feature = "rune-native")]
    pub fn native_open_home_review(&mut self, skills: bool) -> bool {
        if self.popup.is_some() || self.view != "main" || self.native_review_count(skills) == 0 {
            return false;
        }
        self.open_observation(
            if skills {
                ObsCard::ShouldBe
            } else {
                ObsCard::Confusing
            },
            0,
        )
    }
    /// What a click on each terminal row opens at the last frame, as `observe:<card>:<index>`.
    pub fn hit_rows(&self) -> BTreeMap<usize, String> {
        self.hits
            .iter()
            .map(|(row, (card, index))| (*row, format!("observe:{}:{index}", *card as usize)))
            .collect()
    }
    /// The row a click on `act` is sent to: for an observation item the row that opens it, from
    /// the picture row that fills most of it; for any other act the first row that has it.
    pub fn act_row(&self, act: &str) -> Option<usize> {
        if let Some(want) = observe_key(act) {
            if let Some((row, _)) = self.hits.iter().find(|(_, hit)| **hit == want) {
                return Some(*row);
            }
        }
        self.acts
            .iter()
            .find(|(_, a)| a["key"] == act)
            .map(|(row, _)| *row)
    }
    /// What a click at `row`, `col` lands on, for the click log.
    pub fn click_target(&self, row: usize, col: usize) -> serde_json::Value {
        json!({
            "row": row,
            "col": col,
            "view": self.view,
            "popup": self.popup.is_some(),
            "act": self.acts.get(&row).map(|a| a["key"].clone()),
            "hit": self.hits.get(&row).map(|(card, index)| format!("{card:?}:{index}")),
            "foot": self.phone.foot,
            "edge": self.edge,
        })
    }
    /// What the page says instead of cards while there is no engine database to read.
    #[cfg(feature = "rune-native")]
    pub fn native_not_ready(&self) -> Option<&'static str> {
        self.db.is_none().then(|| {
            if self.paths.db.exists() {
                "Self-Reflect's database could not be read. The panel tries again by itself."
            } else {
                "Self-Reflect is not set up yet. In a terminal, run: npx claude-self-reflect setup"
            }
        })
    }
    /// An answer to the thread in the Lost and found popup, as under a row of the text page:
    /// `drop` and `later` are kept in its log and close the popup; `side` and `sub` are drafted
    /// into the agent's prompt, unsent, and the popup says how that went.
    #[cfg(feature = "rune-native")]
    pub fn native_lost_answer(&mut self, pick: &str, now: f64) -> bool {
        let shown = self.popup.as_ref().filter(|p| p.card == ObsCard::Lost);
        let Some(key) = shown.map(|p| p.line.clone()) else {
            return false;
        };
        let Some(thread) = (self.pinned_items.iter().chain(&self.lost_items))
            .find(|item| item["key"] == key.as_str())
            .cloned()
        else {
            return false;
        };
        let act = json!({
            "item": format!("lost:{key}"),
            "lost": key,
            "asks": threads::lost_asks(&thread),
            "thread": thread,
            "spans": [[0, 1, pick]],
        });
        self.lost_click(&act, 0, now);
        if matches!(pick, "drop" | "later") {
            self.close_popup();
        } else if let Some(popup) = self.popup.as_mut() {
            popup.copied = false;
            popup.note = Some(if self.sent[1] == true {
                (
                    "Draft is in the agent's prompt. Press Enter there to send.",
                    true,
                )
            } else {
                ("The agent is not at its prompt. Nothing was typed.", false)
            });
        }
        true
    }
    /// A press on the offer to turn dreams on, as on the old page's own row.
    #[cfg(feature = "rune-native")]
    pub fn native_enable_dreams(&mut self) -> bool {
        self.press_dreams_offer()
    }
    /// `z` fills the screen on a phone only, or takes that back.
    #[cfg(feature = "rune-native")]
    pub fn native_can_zoom(&self) -> bool {
        self.phone.zoomed || self.phone.foot.is_some_and(|(phone, _)| phone)
    }
    /// A popup's words are waiting for `take_copy`.
    #[cfg(feature = "rune-native")]
    pub fn native_copy_waits(&self) -> bool {
        self.copy_out.as_ref().is_some_and(|text| !text.is_empty())
    }
    /// The title bar's copy icon: who this session is, for pasting. False where copying is off.
    #[cfg(feature = "rune-native")]
    pub fn native_copy_session(&mut self) -> bool {
        let text = self.edition.facts.session.to_paste();
        if text.is_empty()
            || std::env::var_os("CSR_RUNE_SNAPSHOT").is_some()
            || std::env::var("CSR_RUNE_COPY").as_deref() != Ok("1")
        {
            return false;
        }
        self.copy_out = Some(text);
        true
    }
    /// The cards the page folded away, as drawn: the kind `stack:<kind>` opens, and its title.
    #[cfg(feature = "rune-native")]
    pub fn native_folded(&self) -> Vec<(usize, &'static str)> {
        self.instrument_metrics
            .as_ref()
            .and_then(|m| m.stack.as_ref())
            .map(|s| s.kinds.iter().copied().zip(s.titles.clone()).collect())
            .unwrap_or_default()
    }
    /// The rows the page drew of a card whose words open in a popup: title and line.
    #[cfg(feature = "rune-native")]
    pub fn native_lines(&self, card: ObsCard) -> Vec<(String, String)> {
        let items = match card {
            ObsCard::More => &self.more,
            ObsCard::Lost => &self.lost_items,
            _ => &self.drawn_items[card as usize],
        };
        let text = |i: &Value, keys: &[&str]| {
            keys.iter()
                .map(|k| string(&i[*k]))
                .find(|v| !v.is_empty())
                .unwrap_or_default()
                .to_owned()
        };
        items
            .iter()
            .map(|i| (text(i, &["title"]), text(i, &["line", "text"])))
            .collect()
    }
    #[cfg(feature = "rune-native")]
    pub fn native_open_line(&mut self, card: ObsCard, index: usize) -> bool {
        self.open_observation(card, index)
    }
    /// Only these two review cards are pure detail opens. Even reading a Bridge
    /// item may acknowledge it, so it must never be replayed after a redraw.
    #[cfg(feature = "rune-native")]
    pub fn native_review_rows(&self) -> BTreeMap<usize, (usize, usize, Value)> {
        if self.view != "main"
            || self.popup.is_some()
            || self.phone.foot == Some((true, true))
            || self.edge.is_some()
        {
            return BTreeMap::new();
        }
        self.hits
            .iter()
            .filter_map(|(&row, &(card, index))| {
                if !matches!(card, ObsCard::Confusing | ObsCard::ShouldBe)
                    || self.acts.get(&row).is_some_and(|a| a["key"] == "legend")
                {
                    return None;
                }
                let item = self.drawn_items[card as usize].get(index)?;
                let line = self.obs_lines[card as usize].get(index)?;
                if line.is_empty() || item["line"].as_str() != Some(line.as_str()) {
                    return None;
                }
                Some((row, (card as usize, index, item.clone())))
            })
            .collect()
    }
    #[cfg(feature = "rune-native")]
    pub fn native_open_review_row(&mut self, row: usize) -> bool {
        match self.hits.get(&row).copied() {
            Some((card @ (ObsCard::Confusing | ObsCard::ShouldBe), index)) => {
                self.open_observation(card, index)
            }
            _ => false,
        }
    }
    /// An authenticated UI event can select the displayed action but cannot supply a draft,
    /// a terminal address or a generic keystroke.
    pub fn ask_displayed_dream(&mut self, id: &str, preview: &str, now: f64) -> bool {
        if std::env::var("CSR_COMPANION_RENDERER").as_deref() != Ok("rune-v3-test")
            || self.view != "main"
            || self.popup.is_some()
            || self.exporting
            || self.instrument_open.bridge
        {
            return false;
        }
        let Some(act) = self
            .acts
            .values()
            .find(|a| {
                a["dream"] == id
                    && a["send"] == preview
                    && !a["lost"].is_string()
                    && a["spans"][3][2] == "ask_claude"
            })
            .cloned()
        else {
            return false;
        };
        self.ask_dream(&act, now)
    }
    fn ask_dream(&mut self, act: &Value, now: f64) -> bool {
        use send::ask::Outcome;
        let id = string(&act["dream"]);
        if self
            .answered
            .as_ref()
            .is_some_and(|(answered, choice, _)| answered == id && choice == "ask_claude")
        {
            return true;
        }
        let mut result = send::ask::deliver(
            &self.paths,
            &self.sid,
            self.agent.as_deref(),
            id,
            string(&act["send"]),
        );
        if result == Outcome::Verified {
            use send::ask::recovery::{review, Decision, Status};
            if matches!(
                review(
                    &self.paths,
                    &self.sid,
                    id,
                    string(&act["send"]),
                    now,
                    Decision::ConfirmSave
                ),
                Status::Recorded | Status::AlreadySaved
            ) {
                self.answered = Some((id.into(), "ask_claude".into(), now));
                self.hold = None;
            } else {
                result = Outcome::Unresolved;
            }
        }
        self.sent = json!([
            act["key"],
            result == Outcome::Verified,
            now,
            format!("{result:?}")
        ]);
        true
    }
    pub fn click(&mut self, row: usize, col: usize, now: f64) -> bool {
        let act = self.acts.get(&row).cloned();
        if let Some(legend) = act.as_ref().filter(|a| a["key"] == "legend") {
            if let Some(key) = array(&legend["keys"])
                .iter()
                .find(|span| num(&span[0]) <= col as f64 && (col as f64) < num(&span[1]))
                .and_then(|span| span[2].as_str())
            {
                // Only a deliberate keyboard q closes the pane.
                return key == "q" || self.key(key);
            }
        }
        if self.popup.is_some() {
            if self.goal_sheet_open() {
                return self.key("escape");
            }
            self.close_popup();
            return true;
        }
        if act.as_ref().is_some_and(|a| a["key"] == "legend") {
            return true;
        }
        // On a phone's narrow column a tap anywhere but the legend and the masthead (the i
        // page) fills the screen.
        if self.phone.foot == Some((true, true))
            && self.view == "main"
            && !act
                .as_ref()
                .is_some_and(|a| a["key"] == "legend" || string(&a["key"]).starts_with("view:"))
        {
            self.phone.zoom_key(self.herdr.as_ref());
            return true;
        }
        // a click on the gauge strip is on no row
        if self
            .edge
            .is_some_and(|(edge, rows)| col >= edge && row < rows)
        {
            return true;
        }
        // The picture row that fills most of this terminal row.
        if self.view == "main" {
            if let Some((card, index)) = self.hits.get(&row).copied() {
                self.open_observation(card, index);
                return true;
            }
        }
        let Some(act) = act else {
            self.open = Value::Null;
            return true;
        };
        if let Some((card, index)) = observe_key(string(&act["key"])) {
            self.open_observation(card, index);
            return true;
        }
        if let Some(key) = string(&act["key"]).strip_prefix("instrument:") {
            if key == "dreams-on" {
                return self.press_dreams_offer();
            }
            // The cell under the tap decides which circle of the figure it is on.
            if key == "figure" {
                if let Some(span) = array(&act["gauges"])
                    .iter()
                    .find(|s| num(&s[0]) <= col as f64 && (col as f64) < num(&s[1]))
                {
                    return self.key(&format!("gauge:{}", string(&span[2])));
                }
            }
            // A tap on a title in the stack row opens that card; elsewhere on the row, the first.
            if key == "stack" {
                if let Some(span) = array(&act["stack"])
                    .iter()
                    .find(|s| num(&s[0]) <= col as f64 && (col as f64) < num(&s[1]))
                {
                    return self.key(&format!("stack:{}", num(&span[2]) as usize));
                }
                return self.key("e");
            }
            return self.key(match key {
                "dreams" => "d",
                "threads" => "t",
                "figure" => "i",
                "changes" => "l",
                "agents" => "a",
                "bridge" => "g",
                "handoff" => "h",
                // The header: its name rows open the sheet, its team row the Team sheet.
                "team" => "N",
                "roster" => "T",
                _ => "escape",
            });
        }
        if let Some(h) = act["heart"].as_array() {
            if col as f64 >= num(&h[0]) && (col as f64) < num(&h[1]) {
                let likes = send::read_likes(&self.paths);
                let key = act["like"].as_str().unwrap_or(string(&act["key"]));
                let _ = send::keep_like(&self.paths, &act, likes[key] != true, now);
                return true;
            }
        }
        if act["lost"].is_string() && act["spans"].is_array() {
            self.lost_click(&act, col, now);
            return true;
        }
        if let Some(span) = array(&act["spans"])
            .iter()
            .find(|s| num(&s[0]) <= col as f64 && (col as f64) < num(&s[1]))
        {
            if span[2] == "ask_claude" && self.codex_dream_review(&act, now) {
                return true;
            }
            if span[2] == "ask_claude"
                && send::ask::protected(&self.paths, &self.sid, string(&act["dream"]))
            {
                return self.ask_dream(&act, now);
            }
            let _ = dreams::keep(
                &self.paths,
                &json!({
                    "kind": "answer",
                    "id": act["dream"],
                    "answer": span[2],
                    "at": now,
                    "by": "pane",
                }),
            );
            if span[2] == "ask_claude" {
                let agent = send::agent_pane(self.agent.as_deref());
                let went = send::send_single_line(agent.as_deref(), string(&act["send"]));
                self.sent = json!([act["key"], went, now]);
                send::focus_back();
            }
            self.answered = Some((string(&act["dream"]).into(), string(&span[2]).into(), now));
            self.hold = None;
            return true;
        }
        if !array(&act["spans"]).is_empty() {
            // A click that misses a row's answers closes whatever is open.
            self.open = Value::Null;
            return true;
        }
        let key = string(&act["key"]);
        if let Some(view) = key.strip_prefix("view:") {
            if matches!(view, "main" | "log" | "summary" | "threads") {
                self.view = view.into();
                self.open = Value::Null;
            }
            return true;
        }
        if let Some(fold) = key.strip_prefix("fold:") {
            let v = json!(fold);
            if self.folds.contains(&v) {
                self.folds.retain(|s| s != &v);
            } else {
                self.folds.push(v);
            }
            self.hold = None;
            return true;
        }
        if let Some(back) = act["back"].as_str() {
            self.feed.back(back, now);
            self.open = Value::Null;
            self.hold = None;
            self.top = 0;
            return true;
        }
        if act["refresh"] == true {
            // The shift map's refresh: csr-engine tells the story again, detached; the pane
            // waits for a new telling.
            let cwd = self
                .session
                .as_ref()
                .and_then(|s| crate::companion::session::session_record(&self.paths, &s.id))
                .and_then(|record| record["cwd"].as_str().map(str::to_owned))
                .filter(|cwd| !cwd.is_empty())
                .unwrap_or_else(|| self.root.to_string_lossy().into_owned());
            let transcript = self
                .session
                .as_ref()
                .and_then(|s| s.path.as_ref())
                .map(|p| p.to_string_lossy().into_owned());
            self.map.start_refresh(
                crate::companion::shiftmap::engine_binary(),
                transcript.as_deref(),
                &cwd,
            );
            return true;
        }
        if act["key"] != self.open {
            self.open = act["key"].clone();
            if self.view == "main" {
                self.anchor = Some((key.to_owned(), row));
            }
            self.sent = Value::Null;
            self.hold = None;
            if let Some(sig) = act["expand"].as_str() {
                // Opening an entry is the expand signal: kept once, never sent anywhere.
                let _ = send::keep_shift_signal(&self.paths, sig, string(&act["title"]), now);
            }
        } else if act["nosend"] == true {
            // A report is its words, not yours: a second click folds the row, it sends nothing.
            self.open = if act["expand"].is_string() {
                json!("shifts")
            } else {
                Value::Null
            };
            self.sent = Value::Null;
        } else if self.codex_dream_review(&act, now) {
            return true;
        } else if act["dream"].is_string()
            && send::ask::protected(&self.paths, &self.sid, string(&act["dream"]))
        {
            return self.ask_dream(&act, now);
        } else {
            let agent = send::agent_pane(self.agent.as_deref());
            let went = send::send_single_line(agent.as_deref(), string(&act["send"]));
            self.sent = json!([act["key"], went, now]);
            if went && act["lost"].is_string() {
                threads::keep_lost(
                    &self.paths,
                    string(&act["lost"]),
                    "sent",
                    now,
                    threads::project_of(self.session.as_ref()).as_deref(),
                    json!({"how": "side"}),
                );
            }
            if went && act["dream"].is_string() {
                let _ = dreams::keep(
                    &self.paths,
                    &json!({
                        "kind": "answer",
                        "id": act["dream"],
                        "answer": "ask_claude",
                        "at": now,
                        "by": "pane",
                    }),
                );
                self.answered = Some((string(&act["dream"]).into(), "ask_claude".into(), now));
                self.hold = None;
            }
            send::focus_back();
        }
        true
    }
}

pub(super) fn register_bridge_node_hits(
    acts: &mut BTreeMap<usize, Value>,
    hits: &[(f32, f32, f32, f32)],
    to_row: impl Fn(f32) -> usize,
) {
    for &(_x, y, _w, h) in hits {
        for row in to_row(y)..=to_row(y + h) {
            acts.insert(row, json!({"key": "instrument:bridge"}));
        }
    }
}

/// The name row's share of a two-row header (`header.rs`: `ROW1 / (ROW1 + ROW2)`).
const NAME_SHARE: f32 = 30. / 54.;
/// The act of a header row on the name: it opens "Where the work stands".
pub(super) const NAME_ACT: &str = "instrument:team";

pub(super) fn register_text_masthead(
    acts: &mut BTreeMap<usize, Value>,
    composition: &crate::companion::render::instrument::Composition,
    open: crate::companion::render::instrument::Open,
    cols: usize,
    rows: usize,
) {
    use crate::companion::render::{header, instrument::Batch, text};
    let has_name = open.popup.is_none() && header::text_row(composition, cols).is_some();
    let start = usize::from(has_name);
    if has_name {
        acts.insert(0, json!({"key": NAME_ACT}));
    }
    if composition.dream.state == Batch::Ready {
        let question_rows =
            text::wrap(&format!("☾ {}", composition.question()), cols.max(1), 1000).len();
        for row in start..(start + question_rows).min(rows) {
            acts.entry(row)
                .or_insert_with(|| json!({"key":"instrument:dreams"}));
        }
    }
}

/// The header's taps: a row on the name opens "Where the work stands", a row on the team row
/// (`instrument:roster`) the Team sheet. The name rows keep the act name the header always had,
/// `instrument:team`, which the instrument fixtures pin. Registered after the cards under it: a
/// terminal row the header covers at least half of is the header's, and it goes to the header
/// row it covers more of. A short pane's one-line header covers less than a row and leaves it to
/// the card under it; `N` and `T` still open the sheets.
pub(super) fn register_header_taps(
    acts: &mut BTreeMap<usize, Value>,
    metrics: &crate::companion::render::instrument::Metrics,
    picture_h: u32,
    cell_h: u32,
) {
    let Some(head) = metrics.cards.iter().find(|c| c.title == "header") else {
        return;
    };
    let row_pt = cell_h as f32 * metrics.height / picture_h.max(1) as f32;
    for (row, key) in header_rows(head.top, head.height, head.body_rows, row_pt) {
        acts.insert(row, json!({ "key": key }));
    }
}

/// The terminal rows `row_pt` tall that a header at `top`, `height` tall with `body_rows` rows
/// owns, each with the act it opens.
pub(super) fn header_rows(
    top: f32,
    height: f32,
    body_rows: usize,
    row_pt: f32,
) -> Vec<(usize, &'static str)> {
    if row_pt <= 0. {
        return vec![];
    }
    let bottom = top + height;
    let name_end = if body_rows >= 2 {
        top + height * NAME_SHARE
    } else {
        bottom
    };
    let first = (top / row_pt).floor().max(0.) as usize;
    let last = (bottom / row_pt).floor().max(0.) as usize;
    let mut rows = vec![];
    for row in first..=last {
        let (from, to) = (row as f32 * row_pt, (row + 1) as f32 * row_pt);
        let cover = |a: f32, b: f32| (b.min(to) - a.max(from)).max(0.);
        if cover(top, bottom) >= row_pt / 2. {
            let name = cover(top, name_end) >= cover(name_end, bottom);
            rows.push((row, if name { NAME_ACT } else { "instrument:roster" }));
        }
    }
    rows
}

pub(super) fn register_gauge_taps(
    acts: &mut BTreeMap<usize, Value>,
    gauges: &[crate::companion::render::instrument_gfx::QuotaGauge],
    cols: usize,
    to_col: impl Fn(f32) -> f32,
    to_row: impl Fn(f32) -> usize,
) {
    let mut taps: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
    for gauge in gauges {
        let Some((x0, y0, x1, y1)) = gauge.tap else {
            continue;
        };
        let span = json!([
            to_col(x0).ceil().max(0.) as usize,
            (to_col(x1).floor().max(0.) as usize).min(cols),
            gauge.code
        ]);
        for row in to_row(y0)..=to_row(y1) {
            taps.entry(row).or_default().push(span.clone());
        }
    }
    for (row, spans) in taps {
        if let Some(act) = acts
            .get_mut(&row)
            .filter(|a| a["key"] == "instrument:figure")
        {
            act["gauges"] = json!(spans);
        }
    }
}

/// The row where the text Lost and found card's thread starts. The card draws last, so the last
/// match wins over the observation lists above it, which can wrap to the same words. The whole
/// thread must follow the title, so a thread that repeats the title is not its own card. A card
/// cut short still has its title and first line.
pub(super) fn lost_card_first_row(
    rows: &[String],
    title: &[String],
    wrapped: &[String],
) -> Option<usize> {
    if title.is_empty() || wrapped.is_empty() {
        return None;
    }
    let with_lines = |lines: usize| {
        rows.windows(title.len() + lines).rposition(|w| {
            w[..title.len()] == *title && Some(&w[title.len()..]) == wrapped.get(..lines)
        })
    };
    with_lines(wrapped.len())
        .or_else(|| with_lines(1))
        .map(|row| row + title.len())
}

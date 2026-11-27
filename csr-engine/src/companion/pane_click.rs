//! Pointer hit-testing and click dispatch for `Pane`.
use super::*;

impl Pane {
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
    pub fn click(&mut self, row: usize, col: usize, now: f64) -> bool {
        let act = self.acts.get(&row).cloned();
        if self.popup.is_some() {
            // The popup's footer keys answer; any other click closes it.
            let pressed = act.as_ref().filter(|a| a["key"] == "legend").and_then(|a| {
                array(&a["keys"])
                    .iter()
                    .find(|s| num(&s[0]) <= col as f64 && (col as f64) < num(&s[1]))
                    .and_then(|s| s[2].as_str().map(str::to_owned))
            });
            return match pressed.as_deref() {
                Some("c" | "s" | "r" | "x" | "tab" | "b") => {
                    self.key(pressed.as_deref().unwrap_or(""))
                }
                _ => {
                    self.close_popup();
                    true
                }
            };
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
                _ => "escape",
            });
        }
        if act["key"] == "legend" {
            if let Some(span) = array(&act["keys"])
                .iter()
                .find(|s| num(&s[0]) <= col as f64 && (col as f64) < num(&s[1]))
            {
                // Closing requires a deliberate keyboard q, never a stray mouse click.
                if span[2] == "q" {
                    return true;
                }
                if matches!(
                    string(&span[2]),
                    "d" | "l"
                        | "r"
                        | "s"
                        | "f"
                        | "t"
                        | "i"
                        | "b"
                        | "q"
                        | "z"
                        | "e"
                        | "n"
                        | "g"
                        | "w"
                        | "u"
                        | "h"
                ) {
                    return self.key(string(&span[2]));
                }
                return true;
            }
            return true;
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
                let went = send::send_text(agent.as_deref(), string(&act["send"]));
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
        } else {
            let agent = send::agent_pane(self.agent.as_deref());
            let went = send::send_text(agent.as_deref(), string(&act["send"]));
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

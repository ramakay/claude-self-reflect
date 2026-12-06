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

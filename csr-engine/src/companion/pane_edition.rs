//! What Rune's own pages draw of a frame: facts as words, from the same composition the old page
//! draws. Moved out of `pane.rs` (over the 2,000-line cap), and the pages of the sections that
//! Rune showed only as the old picture were added here.
use super::super::render::{
    instrument::page_facts::{self, Facts},
    instrument::{self, Composition, RiverRow},
    observation::{self, ObsCard, PopupAt},
};
use super::super::{array, pages, string, threads, vendor_copy};
use super::Pane;
use serde_json::Value;

/// Only data already available to the displayed pane, from the same frame.
#[derive(Default)]
pub struct EditionFrame {
    pub detail: Option<observation::Detail>,
    pub question: String,
    pub reader: &'static str,
    pub reader_status: String,
    pub queue: Vec<String>,
    pub timeline: Vec<RiverRow>,
    pub shifts: Vec<Value>,
    pub turns: Vec<(String, String, String)>,
    pub unread: usize,
    pub bridge_enabled: bool,
    pub bridge_note: Option<String>,
    /// The other session `u` mutes for an hour, and whether it is muted now.
    pub peer: Option<(String, bool)>,
    /// A handoff waits for `h`.
    pub handoff: bool,
    pub note: Option<String>,
    pub offer: bool,
    /// The section the old page has open that has no page of Rune's own.
    pub page: Option<EditionPage>,
    /// The room as the node map and Home's card read it.
    pub map: super::super::bridge_view::map::MapData,
    /// What the old pages say, for the pages of Rune's own.
    pub facts: Facts,
    /// For a session that is new: what the last one here did, then the ones before it.
    pub before: Vec<(String, String)>,
    /// The Bridge's notes that can be opened: id and line.
    pub notes: Vec<(String, String)>,
}
/// The old page's "Last time here" and "Earlier here".
fn before_of(c: &Composition) -> Vec<(String, String)> {
    let Some(last) = &c.repo_recap else {
        return vec![];
    };
    let mut rows = vec![(format!("Last time here, {}", last.age), last.text.clone())];
    rows.extend(last.history.iter().take(3).map(|one| {
        let asked = one.intent.strip_prefix("you asked: ");
        let ended = match one.outcome.as_str() {
            "done" => ", done",
            "open" => ", still open",
            _ => "",
        };
        let said = asked.unwrap_or(&one.intent).to_owned();
        (format!("Earlier here, {}{ended}", one.age), said)
    }));
    rows
}
/// A section as words: each row a line, and what is said of it under it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditionPage {
    pub title: String,
    pub note: String,
    pub rows: Vec<(String, String)>,
}

fn page_of(c: &Composition, open: instrument::Open, facts: &Facts) -> Option<EditionPage> {
    let page = |title: &str, note: &str, rows: Vec<(String, String)>| {
        Some(EditionPage {
            title: title.into(),
            note: note.into(),
            rows,
        })
    };
    if open.agents {
        // The session's own record and the Bridge: either one alone misses agents that work.
        let crew = &facts.crew;
        let rows: Vec<_> = crew
            .mine
            .iter()
            .chain(&crew.runs)
            .chain(&crew.others)
            .map(|w| (w.name.clone(), w.state.clone()))
            .collect();
        let note = match (rows.is_empty(), crew.bridge) {
            (false, _) => "",
            (true, true) => "No agents at work in this session, and no Bridge workers.",
            (true, false) => "No agents at work in this session. Bridge is off.",
        };
        return page("Agents", note, rows);
    }
    if open.figure {
        // Wide enough that a fact is not broken: the page wraps it.
        let rows = instrument::figure_text_rows(c, 400, true, open.gauge);
        let words = |l: &String| super::super::render::text::plain(l).trim().to_owned();
        let rows = rows
            .iter()
            .map(words)
            .filter(|l| !l.is_empty())
            .map(|l| (String::new(), l))
            .collect();
        return page("Quota figure", "Each window, one fact to a row", rows);
    }
    let kind = open.stack?;
    // The names Home and the menu use.
    let title = match kind {
        0 => "Same page?",
        1 => "Skills",
        _ => instrument::STACKABLE.get(kind)?.1,
    };
    let seen = |items: &[Value]| {
        let of = |i: &Value| {
            (
                string(&i["line"]).to_owned(),
                string(&i["evidence"]).to_owned(),
            )
        };
        items.iter().map(of).collect()
    };
    match kind {
        0 => page(title, "", seen(&c.confusing)),
        1 => page(title, "", seen(&c.should_be)),
        2 => page(title, &c.story_age, vec![(String::new(), c.story.clone())]),
        _ => {
            let card = c.soak.as_ref()?;
            let mut rows = vec![(card.line1.clone(), card.line2.clone())];
            rows.extend(
                card.rows
                    .iter()
                    .map(|r| (String::new(), format!("{} {}", r.mark, r.text))),
            );
            page(title, card.warning.as_deref().unwrap_or_default(), rows)
        }
    }
}

impl Pane {
    pub(super) fn keep_edition(&mut self, c: &Composition, popup_at: Option<PopupAt>) {
        if !self.native || std::env::var("CSR_RUNE_HOME").as_deref() != Ok("edition") {
            return;
        }
        let open = self.instrument_open;
        let me = super::super::paths::vendor_session(&self.sid).map_or(&*self.sid, |(_, id)| id);
        let mut map = super::super::bridge_view::map::build(&c.bridge, c.now);
        let compactions = if open.threads || (open.bridge && map.room.enabled) {
            self.room_compactions(c)
        } else {
            Vec::new()
        };
        if open.bridge && map.room.enabled {
            for (at, text) in &compactions {
                map.room.add_event(*at, text.clone());
            }
        }
        let facts = page_facts::build(c, &map, &self.paths.keep);
        self.edition = EditionFrame {
            peer: (c.bridge.peers.iter())
                .find(|p| p.session != me)
                .map(|p| (p.label.clone(), p.muted)),
            handoff: c.bridge.offer_summary.is_some(),
            detail: popup_at.and_then(|at| c.detail(at)),
            question: c.question(),
            reader: c.dream.reader,
            reader_status: c.dream.reader_status.clone(),
            // What a compact came to stands on the compact card.
            note: (c.notice.clone().filter(|n| !n.starts_with("Compacted.")))
                .or_else(|| c.offer_notice.clone()),
            offer: c.offer,
            queue: if open.dreams {
                c.dream
                    .queue
                    .iter()
                    .filter_map(|v| v["line"].as_str().map(str::to_owned))
                    .collect()
            } else {
                vec![]
            },
            timeline: if open.threads {
                let mut river = c.river.clone();
                use instrument::RiverKind;
                for (at, text) in compactions {
                    if let Some(row) = river
                        .iter_mut()
                        .find(|r| r.kind == RiverKind::Compact && r.at == at)
                    {
                        row.line = text;
                    } else {
                        river.push(RiverRow {
                            at,
                            when: Some(at),
                            kind: RiverKind::Compact,
                            lead: "♻ ",
                            line: text,
                            mood: "made room",
                            thread: None,
                        });
                    }
                }
                river.sort_by(|a, b| b.at.total_cmp(&a.at));
                river
            } else {
                vec![]
            },
            shifts: if open.changes {
                c.shifts.clone()
            } else {
                vec![]
            },
            unread: c.bridge.unread,
            bridge_enabled: c.bridge.enabled,
            bridge_note: c
                .bridge
                .action_notice
                .clone()
                .or_else(|| c.bridge.offer_summary.clone()),
            turns: if open.bridge {
                c.bridge
                    .rows
                    .iter()
                    .map(|r| (r.id.clone(), r.headline.clone(), r.caption.clone()))
                    .collect()
            } else {
                vec![]
            },
            page: page_of(c, open, &facts),
            map,
            facts,
            before: before_of(c),
            notes: (c.bridge.rows.iter())
                .map(|r| (r.id.clone(), r.headline.clone()))
                .collect(),
        };
    }
    fn room_compactions(&self, c: &Composition) -> Vec<(f64, String)> {
        use super::super::app::state::k;
        use super::super::render::instrument::RiverKind;
        let compact = self.native_compact(c.now);
        let last = &compact["last"];
        let latest = last["at"].as_f64().filter(|at| *at > 0.);
        let text = || match (last["before"].as_f64(), last["after"].as_f64()) {
            (Some(before), Some(after)) => format!("Compacted {} to {}", k(before), k(after)),
            _ => "Compacted".into(),
        };
        let recorded = super::super::compact::compact_records(&self.paths, &self.sid);
        let sizes_at = |at: f64| {
            recorded
                .iter()
                .filter_map(|row| {
                    if row["outcome"] != "compacted" {
                        return None;
                    }
                    let gap = (row["at"].as_f64()? - at).abs();
                    let before = row["ctx_before"].as_f64()?;
                    let after = row["ctx_after"].as_f64()?;
                    (gap <= 5.).then_some((gap, before, after))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, before, after)| format!("Compacted {} to {}", k(before), k(after)))
        };
        let mut added = false;
        let mut events = Vec::new();
        for row in c
            .river
            .iter()
            .filter(|r| r.kind == RiverKind::Compact && r.at > 0.)
        {
            let same = latest.is_some_and(|at| (row.at - at).abs() < 3.);
            let words =
                sizes_at(row.at).unwrap_or_else(|| if same { text() } else { "Compacted".into() });
            events.push((row.at, words));
            added |= same;
        }
        if let Some(at) = latest.filter(|_| !added) {
            events.push((at, text()));
        }
        events
    }
    /// Open a Bridge item from Home: the question that waits, or the newest note.
    pub fn native_open_turn(&mut self, id: &str) -> bool {
        if self.popup.is_some() || self.view != "main" || id.is_empty() {
            return false;
        }
        let items = &self.drawn_items[ObsCard::Bridge as usize];
        match items.iter().position(|v| v["id"] == id) {
            Some(index) => self.open_observation(ObsCard::Bridge, index),
            None => false,
        }
    }
    pub fn native_open_turn_group(&mut self, ids: &[String]) -> bool {
        let Some(first) = ids.first() else {
            return false;
        };
        if !self.native_open_turn(first) {
            return false;
        }
        if ids.len() > 1 {
            if let Some(popup) = self.popup.as_mut() {
                popup.group = ids.to_vec();
            }
        }
        true
    }
    /// The commits that changed code of this session's past work, as a page. The old pane shows
    /// them only when it is started with `--page log`.
    pub fn native_log(&self) -> EditionPage {
        let data = serde_json::json!({"shifts": self.shifts, "total": self.total});
        let log = pages::page_log_for(&data, vendor_copy::session_provider(&self.sid));
        let items = array(&log["sections"][0]["items"]);
        let rows = items.iter().map(|item| {
            let mut lines = vec![string(&item["meta"]).to_owned()];
            let files = array(&item["detail"]).iter().filter_map(Value::as_str);
            lines.extend(files.map(str::to_owned));
            (string(&item["title"]).to_owned(), lines.join("\n"))
        });
        EditionPage {
            title: "Commit log".into(),
            note: if items.is_empty() {
                string(&log["quiet"]).into()
            } else {
                format!(
                    "{}. {}",
                    string(&log["head"]["title"]),
                    string(&log["head"]["facts"])
                )
            },
            rows: rows.collect(),
        }
    }
    /// Where the picture panel keeps its own small state, and the private folder around it. None
    /// for a page that is only drawn once: it writes nothing.
    pub fn native_panel_dir(&self) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
        let keep = &self.paths.keep;
        (self.persist && !self.exporting).then(|| (keep.join("panel"), keep.clone()))
    }
    /// The node map's mute button, for the one session it was pressed on.
    pub fn native_toggle_mute(&mut self, session: &str) {
        if self.exporting {
            return;
        }
        let now = super::super::paths::now();
        if let Some(msg) = super::super::bridge_view::toggle_mute(
            &self.paths.keep,
            &self.root,
            &self.sid,
            session,
            now,
        ) {
            // The old line names the vendor, which may have more sessions here than one.
            let said = match self.edition.map.node(session) {
                Some(n) if msg.starts_with("Unmuted ") => format!("Unmuted {}.", n.name),
                Some(n) => format!("Muted {} for 1 hour.", n.name),
                None => msg,
            };
            super::super::bridge_view::forget_room_reads();
            self.bridge_look.set(None);
            self.bridge_notice = Some((said, now + 6.0));
        }
    }
    /// The newest compaction summary as a page. It is found by reading the whole transcript, so
    /// the page reads it once, when it opens; the old pane reads it for every draw.
    pub fn native_summary(&self) -> EditionPage {
        let summary = threads::newest_summary(self.transcript());
        let text = string(&summary["text"]);
        let count = summary["count"].as_f64().unwrap_or(0.) as i64;
        EditionPage {
            title: "Summary".into(),
            note: match count {
                0 => "No compaction summary yet.".into(),
                1 => "The one compaction of this session".into(),
                n => format!("The newest of {n} compactions"),
            },
            rows: text
                .split("\n\n")
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| (String::new(), p.to_owned()))
                .collect(),
        }
    }
}

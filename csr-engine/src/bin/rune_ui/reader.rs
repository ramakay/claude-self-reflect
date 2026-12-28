//! Read-only bridge summaries merged into Rune's Threads timeline.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use csr_engine::bridge::{
    feed::{self, FeedOptions},
    scope,
    store::{self, BridgeStore},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub at: f64,
    pub room: String,
    pub author: String,
    pub mood: &'static str,
    pub summary: String,
    pub room_id: String,
    pub session: String,
    pub provider: String,
    pub recipient: Option<String>,
    pub state: String,
    pub agent: Option<String>,
    pub agent_id: Option<String>,
    pub ids: Vec<String>,
    pub event: bool,
    pub file: Option<String>,
}

#[derive(Default)]
pub struct Reader {
    keep: Option<PathBuf>,
    rooms: Vec<(String, String)>,
    pub rows: Vec<Item>,
    pub status: String,
    pending: Option<Receiver<Result<Vec<Item>, String>>>,
    last_started: Option<Instant>,
}

impl Reader {
    pub fn new(keep: &Path, repo: &Path) -> Self {
        let mut rooms = Vec::new();
        if let Some((room, _)) =
            scope::resolve_room_in(keep, repo, Instant::now() + Duration::from_millis(250))
        {
            let local_label = std::env::var("CSR_RUNE_READER_ROOMS")
                .ok()
                .and_then(|s| {
                    s.split(',').find_map(|v| {
                        let (id, label) = v.trim().split_once('=')?;
                        (id.trim() == room && !label.trim().is_empty())
                            .then(|| label.trim().to_string())
                    })
                })
                .unwrap_or_else(|| "This room".to_string());
            rooms.push((room.clone(), local_label));
        }
        let mut seen: HashSet<String> = rooms.iter().map(|r| r.0.clone()).collect();
        if let Ok(extra) = std::env::var("CSR_RUNE_READER_ROOMS") {
            for entry in extra.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let Some((id, label)) = entry.split_once('=') else {
                    continue;
                };
                let id = id.trim();
                let label = label.trim();
                if valid_room(id) && !label.is_empty() && seen.insert(id.to_owned()) {
                    rooms.push((id.to_owned(), label.chars().take(24).collect()));
                }
            }
        }
        Self {
            keep: Some(keep.to_path_buf()),
            rooms,
            status: String::new(),
            ..Self::default()
        }
    }

    /// Called by the pane's normal tick. Starts at most one background read and
    /// applies a completed snapshot only while Threads is visible.
    pub fn tick(&mut self, active: bool, now: f64) -> bool {
        if !active {
            let changed = !self.rows.is_empty() || !self.status.is_empty();
            self.rows.clear();
            self.status.clear();
            self.pending = None;
            self.last_started = None;
            return changed;
        }
        let Some(keep) = self.keep.clone() else {
            return false;
        };
        if !scope::is_enabled(&keep) || scope::kill_switched() {
            let changed = !self.rows.is_empty() || !self.status.is_empty();
            self.rows.clear();
            self.status.clear();
            self.pending = None;
            self.last_started = None;
            return changed;
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(rows)) => {
                    self.pending = None;
                    let status = freshness(now);
                    let changed = rows != self.rows || status != self.status;
                    self.rows = rows;
                    self.status = status;
                    if changed {
                        return true;
                    }
                }
                Ok(Err(_)) => {
                    self.pending = None;
                    let changed = !self.rows.is_empty() || self.status != "Bridge unavailable";
                    self.rows.clear();
                    self.status = "Bridge unavailable".into();
                    return changed;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    let changed = !self.rows.is_empty() || self.status != "Bridge unavailable";
                    self.rows.clear();
                    self.status = "Bridge unavailable".into();
                    return changed;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
            }
        }
        if self.pending.is_none()
            && self
                .last_started
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(90))
        {
            self.last_started = Some(Instant::now());
            let rooms = self.rooms.clone();
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            std::thread::spawn(move || {
                let result = (|| -> anyhow::Result<Vec<Item>> {
                    if !scope::is_enabled(&keep) || scope::kill_switched() { return Ok(Vec::new()); }
                    let db = BridgeStore::open_read_only(&store::default_path(&keep))?;
                    let mut all = Vec::new();
                    for (id, label) in rooms {
                        let feed = feed::collect(&keep, Some(&db), &id, FeedOptions { limit: 100, since_mins: Some(180.) }, now)?;
                        for row in feed.rows {
                            let event = matches!(row.kind.as_str(), "lead_change" | "run_state");
                            if !event && !include_row(&row.kind, row.state.as_deref(), row.ask_age_secs.is_some()) { continue; }
                            let summary = if row.kind == "lead_change" { format!("Lead moved to {}", row.who) } else { row.summary.trim().to_string() };
                            all.push(Item {
                                at: row.at_secs,
                                room: label.clone(),
                                author: if row.who.is_empty() { short_author(&row.model) } else { row.who },
                                mood: mood(&row.kind),
                                summary,
                                room_id: id.clone(),
                                session: row.session.unwrap_or_default(),
                                provider: row.vendor,
                                recipient: row.recipient,
                                state: row.state.unwrap_or_default(),
                                agent: row.agent_name,
                                agent_id: row.agent_id,
                                ids: row.item_id.into_iter().collect(),
                                event,
                                file: None,
                            });
                        }
                        // The feed intentionally folds context_state rows. Surface only the
                        // explicitly published checkpoint summary line, never its body/turns.
                        let conn = rusqlite::Connection::open_with_flags(
                            store::default_path(&keep),
                            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                        )?;
                        let mut stmt = conn.prepare("SELECT i.observed_at, COALESCE(NULLIF(m.model,''), i.origin_provider), i.summary, i.origin_session, i.origin_provider, i.id FROM bridge_items i LEFT JOIN bridge_session_models m ON m.session = i.origin_session WHERE i.room = ?1 AND i.expires_at > ?2 AND i.observed_at >= ?3 AND i.kind = 'context_state' AND i.summary LIKE 'Checkpoint:%' ORDER BY i.observed_at DESC LIMIT 30")?;
                        let checkpoints = stmt.query_map(rusqlite::params![id, now, now - 180. * 60.], |r| {
                            Ok((r.get::<_, f64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?))
                        })?;
                        for checkpoint in checkpoints {
                            let (at, author, summary, session, provider, item_id) = checkpoint?;
                            all.push(Item { at, room: label.clone(), author: short_author(&author), mood: "reported", summary: summary.trim().to_string(), room_id: id.clone(), session, provider, recipient: None, state: String::new(), agent: None, agent_id: None, ids: vec![item_id], event: false, file: None });
                        }
                        let mut edits = conn.prepare("SELECT observed_at, origin_provider, summary, origin_session, id,
                            CASE WHEN json_type(data, '$.path') = 'text' THEN json_extract(data, '$.path') ELSE summary END,
                            CASE WHEN json_type(data, '$.agent.desc') = 'text' THEN json_extract(data, '$.agent.desc') END,
                            CASE WHEN json_type(data, '$.agent.id') = 'text' THEN json_extract(data, '$.agent.id') END
                            FROM bridge_items WHERE room = ?1 AND expires_at > ?2 AND observed_at >= ?3 AND kind = 'file_changed' ORDER BY observed_at DESC, seq DESC LIMIT 200")?;
                        let changed = edits.query_map(rusqlite::params![id, now, now - 180. * 60.], |r| {
                            let provider: String = r.get(1)?;
                            Ok(Item { at: r.get(0)?, room: label.clone(), author: short_author(&provider), mood: "edited", summary: r.get(2)?, room_id: id.clone(), session: r.get(3)?, provider, recipient: None, state: String::new(), agent: r.get(6)?, agent_id: r.get(7)?, ids: vec![r.get(4)?], event: true, file: Some(r.get(5)?) })
                        })?;
                        for edit in changed { all.push(edit?); }
                        for (provider, at, event) in db.room_lifecycle(&id, now)? {
                            if at < now - 180. * 60. { continue; }
                            let author = short_author(&provider);
                            all.push(Item {
                                at, room: label.clone(), summary: format!("{author} {event}"), author,
                                mood: "reported", room_id: id.clone(), session: String::new(), provider,
                                recipient: None, state: String::new(), agent: None, agent_id: None,
                                ids: Vec::new(), event: true, file: None,
                            });
                        }
                    }
                    all.sort_by(|a, b| b.at.total_cmp(&a.at));
                    let mut folded = Vec::new();
                    let mut items = all.into_iter().peekable();
                    while let Some(mut item) = items.next() {
                        if let Some(path) = &item.file {
                            let mut files = HashSet::from([path.clone()]);
                            while items.peek().is_some_and(|n| n.file.is_some() && n.session == item.session && n.room_id == item.room_id && n.agent_id == item.agent_id) {
                                let next = items.next().unwrap();
                                files.extend(next.file);
                                item.ids.extend(next.ids);
                            }
                            let n = files.len();
                            let name = item.agent.as_deref().map_or(item.author.clone(), |a| format!("{} · {a}", item.author));
                            item.summary = format!("{name} edited {n} {}", if n == 1 { "file" } else { "files" });
                        }
                        folded.push(item);
                    }
                    let mut all = folded;
                    all.sort_by(|a, b| priority(a.mood).cmp(&priority(b.mood)).then_with(|| b.at.total_cmp(&a.at)));
                    all.truncate(120);
                    // Keep existing note indices ahead of the newly exposed dividers. The
                    // Threads page merges by time independently of these source indices.
                    all.sort_by(|a, b| a.event.cmp(&b.event).then_with(|| b.at.total_cmp(&a.at)));
                    Ok(all)
                })().map_err(|e| e.to_string());
                let _ = tx.send(result);
            });
        }
        false
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
}

fn valid_room(s: &str) -> bool {
    s.len() == 14 && s.starts_with("r_") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}
fn short_author(s: &str) -> String {
    let clean = s.split(['/', ':', '@']).next().unwrap_or(s).trim();
    let low = clean.to_ascii_lowercase();
    if low.contains("carbon") {
        return "Carbon".into();
    }
    if low.contains("astra") {
        return "Astra".into();
    }
    match clean.to_ascii_lowercase().as_str() {
        "carbon" => "Carbon".into(),
        "astra" => "Astra".into(),
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        "agy" => "AGY".into(),
        "neon" => "Neon".into(),
        _ => clean.chars().take(18).collect(),
    }
}
fn include_row(kind: &str, state: Option<&str>, ask_owed: bool) -> bool {
    matches!(
        kind,
        "ask" | "answer" | "decision" | "blocker" | "waiting_on" | "task"
    ) && (kind != "ask" || (ask_owed && state == Some("owed")))
}
fn mood(kind: &str) -> &'static str {
    match kind {
        "ask" => "asked",
        "answer" => "answered",
        "decision" => "decided",
        "blocker" => "blocked",
        "waiting_on" => "waited",
        "task" => "planned",
        _ => "shared",
    }
}
fn priority(mood: &str) -> u8 {
    match mood {
        "asked" => 0,
        "blocked" => 1,
        "decided" => 2,
        "answered" => 3,
        "reported" => 4,
        "waited" => 5,
        _ => 6,
    }
}
fn freshness(_now: f64) -> String {
    format!("Bridge checked · {}", chrono::Local::now().format("%H:%M"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_extra_room_ids_and_past_tense_moods() {
        assert!(valid_room("r_4c7ca347d267"));
        assert!(!valid_room("r_bad"));
        assert_eq!(mood("answer"), "answered");
        assert_eq!(mood("decision"), "decided");
        assert_eq!(short_author("carbon/session"), "Carbon");
        assert_eq!(short_author("agy"), "AGY");
        assert!(include_row("ask", Some("owed"), true));
        assert!(!include_row("ask", Some("answered"), false));
        assert!(!include_row("context_state", None, false));
    }
}

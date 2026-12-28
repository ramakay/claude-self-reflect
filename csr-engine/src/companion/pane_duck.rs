//! One background read per session per minute, never on the input path. A returned
//! memory is evidence of exposure only. We cannot infer an improvement from this log.
//! What sends a dream to the agent by itself is in `pane_duck_auto.rs`.
use super::{string, Pane, Paths, Value};
use crate::bridge::goals::duck::FRESH;
use crate::companion::{
    brief::dream_rules::{self, Line, Rule},
    duck_score::{Score, ScoreLog},
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

#[path = "pane_duck_auto.rs"]
mod auto;

#[derive(Default)]
struct Report {
    recall: Option<String>,
    trial: bool,
    score: String,
    related: Option<String>,
    /// What came of the dreams that were sent, and the log as far as it was read for that.
    stand: Score,
    log: Option<ScoreLog>,
    /// What the dreamer changed about its own questions here.
    learned: Vec<Line>,
}

fn preference(paths: &Paths, root: &Path, sid: &str) -> PathBuf {
    let token = blake3::hash(format!("{}\0{sid}", root.display()).as_bytes()).to_hex();
    paths.keep.join("duck-local").join(token.as_str())
}
fn trials_allowed(path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(raw) => raw == b"trial",
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}
#[derive(Default)]
pub(super) struct Feed {
    key: Option<(PathBuf, String, String)>,
    next: Option<Instant>,
    pending: Option<mpsc::Receiver<Report>>,
    report: Report,
    /// How many answers this session's dreams had when the report was asked for.
    answered: usize,
    auto: auto::Auto,
}

fn identity(sid: &str) -> &str {
    crate::companion::paths::vendor_session(sid).map_or(sid, |(_, raw)| raw)
}

fn recall(db: &Path, sid: &str) -> Option<String> {
    use rusqlite::{Connection, OpenFlags};
    if sid.is_empty() || sid == "mcp" {
        return None;
    }
    let db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::from_millis(35)).ok()?;
    // Query the indexed session column, without reading any transcript text.
    let (events, memories): (i64, i64) = db
        .query_row(
            "SELECT COUNT(*), COUNT(DISTINCT memory_id) FROM retrieval_events
         WHERE session_id IN (?1,?2) AND hook_phase='mcp_search' AND memory_type='chunk'",
            [sid, identity(sid)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    (events > 0).then(|| format!("{} distinct chunks · {} returns", memories, events))
}

/// A dream that may go to the agent: this session's and repository's own, unanswered, and no
/// older than an hour.
fn fresh(card: &Value, root: &str, sid: &str, now: f64) -> bool {
    let Some(at) = card["at"].as_f64() else {
        return false;
    };
    card["session"] == sid
        && card["repo"] == root
        && crate::companion::duck_window::is_open(card)
        && !string(&card["id"]).is_empty()
        && (0.0..=FRESH).contains(&(now - at))
}

impl Pane {
    fn duck_key(&self) -> Option<(PathBuf, String, String)> {
        (self.native
            && crate::companion::paths::valid_session_id(&self.sid)
            && self.sid != "mcp"
            && std::env::var_os("CSR_RUNE_SNAPSHOT").is_none()
            && std::env::var("CSR_COMPANION_RENDERER").as_deref() == Ok("rune-v3-test"))
        .then(|| {
            (
                self.root.clone(),
                self.sid.clone(),
                self.goal_room.clone().unwrap_or_default(),
            )
        })
    }
    pub(super) fn poll_duck(&mut self) {
        self.native_duck_tick();
        let key = self.duck_key();
        if key != self.duck.key {
            self.duck = Feed {
                key,
                auto: std::mem::take(&mut self.duck.auto),
                ..Default::default()
            };
        }
        // An answer that came in shows at once, not at the next minute.
        let root = self.root.to_string_lossy();
        let told = |d: &Value| {
            usize::from(!d["answer"].is_null())
                + usize::from(d["verdict"].is_object())
                + usize::from(d["duck"] == "sent")
        };
        let answered = self.dreams.dreams(&root).iter().map(told).sum();
        if self.duck.answered != answered {
            self.duck.answered = answered;
            self.duck.next = None;
        }
        let Some((root, sid, _)) = self.duck.key.as_ref() else {
            return;
        };
        if let Some(rx) = self.duck.pending.as_ref() {
            match rx.try_recv() {
                Ok(report) => self.duck.report = report,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => self.duck.report = Report::default(),
            }
            self.duck.pending = None;
        }
        let now = Instant::now();
        if self.duck.next.is_some_and(|at| at > now) {
            return;
        }
        self.duck.next = Some(now + Duration::from_secs(60));
        let (tx, rx) = mpsc::channel();
        let (paths, root, sid) = (self.paths.clone(), root.clone(), sid.clone());
        let cards: Vec<_> = self
            .dreams
            .dreams(&root.to_string_lossy())
            .into_iter()
            .filter(|d| d["repo"] == root.to_string_lossy().as_ref() && d["session"] == sid)
            .take(128)
            .collect();
        let log = self.duck.report.log.take();
        let worker = std::thread::Builder::new().name("duck-recall".into());
        if worker
            .spawn(move || {
                let trial = trials_allowed(&preference(&paths, &root, &sid));
                let (score, related) = super::duck_index::probe(&cards, trial);
                let mut log = log.unwrap_or_else(|| ScoreLog::new(&root.to_string_lossy()));
                let stand = log.score(&paths, crate::companion::paths::now());
                let rules = dream_rules::load(&paths, &root.to_string_lossy());
                let _ = tx.send(Report {
                    learned: dream_rules::lines(&rules),
                    recall: recall(&paths.db, &sid),
                    trial,
                    score,
                    related,
                    stand,
                    log: Some(log),
                });
            })
            .is_ok()
        {
            self.duck.pending = Some(rx);
        }
    }
    pub fn native_duck_trial(&self) -> (bool, &str, Option<&str>) {
        let report = &self.duck.report;
        if self.duck.key != self.duck_key() || report.score.is_empty() {
            return (false, "Waiting for session evidence", None);
        }
        (report.trial, &report.score, report.related.as_deref())
    }
    pub fn native_duck_set_trial(&mut self, yes: bool) -> bool {
        use crate::companion::private;
        let Some((root, sid, _)) = self.duck_key() else {
            return false;
        };
        if self.popup.is_some() || self.exporting || self.view != "main" {
            return false;
        }
        let path = preference(&self.paths, &root, &sid);
        let dir = self.paths.keep.join("duck-local");
        if private::ensure_dir(&dir, &self.paths.keep).is_err()
            || private::write_atomic(
                &path,
                if yes { "trial" } else { "baseline" },
                &self.paths.keep,
            )
            .is_err()
        {
            return false;
        }
        self.duck.pending = None;
        self.duck.report.trial = yes;
        self.duck.report.related = None;
        self.duck.report.score = if yes {
            "Testing in isolation"
        } else {
            "Baseline restored"
        }
        .into();
        self.duck.next = None;
        self.poll_duck();
        true
    }
    /// How the dreams of this project did in the last 30 days.
    pub fn native_duck_score(&self) -> &Score {
        &self.duck.report.stand
    }
    pub fn native_duck_learned(&self) -> &[Line] {
        &self.duck.report.learned
    }
    /// Take a trial or a kept change of the dreamer's back.
    pub fn native_duck_undo(&mut self, rule: &Rule) -> bool {
        let Some((root, ..)) = self.duck_key() else {
            return false;
        };
        let now = crate::companion::paths::now();
        let done = dream_rules::undo_now(&self.paths, &root.to_string_lossy(), rule, now);
        self.duck.next = None;
        done
    }
    pub fn native_duck_recall(&self) -> Option<String> {
        (self.duck.key == self.duck_key())
            .then(|| self.duck.report.recall.clone())
            .flatten()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn duck_only_offers_current_unanswered_evidence() {
        let mut card = json!({"repo":"/a","session":"codex:s1","id":"d1","at":100.});
        assert!(fresh(&card, "/a", "codex:s1", 120.));
        assert!(!fresh(&card, "/b", "codex:s1", 120.));
        assert!(!fresh(&card, "/a", "codex:s2", 120.));
        assert!(!fresh(&card, "/a", "codex:s1", 3900.));
        assert!(!fresh(&card, "/a", "codex:s1", 99.));
        card["answer"] = json!("helpful");
        assert!(!fresh(&card, "/a", "codex:s1", 120.));
    }
    #[test]
    fn duck_counts_returned_chunks_in_this_thread_only() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("csr.db");
        assert_eq!(recall(&db, "codex:a"), None);
        assert!(!db.exists());
        rusqlite::Connection::open(&db).unwrap().execute_batch(
            "CREATE TABLE retrieval_events(session_id TEXT,memory_id TEXT,hook_phase TEXT,memory_type TEXT);
            INSERT INTO retrieval_events VALUES ('a','1','mcp_search','chunk'),('a','1','mcp_search','chunk'),
            ('codex:a','2','mcp_search','chunk'),('mcp','3','mcp_search','chunk'),
            ('b','4','mcp_search','chunk'),('a','5','stop','chunk');").unwrap();
        assert_eq!(
            recall(&db, "codex:a").as_deref(),
            Some("2 distinct chunks · 3 returns")
        );
        assert_eq!(recall(&db, "mcp"), None);
    }
}

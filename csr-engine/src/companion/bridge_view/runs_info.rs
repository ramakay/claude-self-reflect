//! Reads run metadata, lane models, duck subscriptions, milestones, and outbox
//! notes for Bridge nodes without estimating progress or guessing roles.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bridge::item::Provider;
use crate::bridge::routing::{self, Job, Routing};
use crate::bridge::run_state::{self, Run};
use crate::bridge::schema::{Model, Provider as LaneProvider};
use crate::bridge::{config, scope, store};
use crate::companion::gate::Stamp;

use super::node_status::{lane_quotas, LiveRun, Quota, CEILING_SECS};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BridgeRunDetail {
    pub run_id: String,
    pub lane: String,
    pub label: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub milestones: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_milestone: Option<String>,
    /// Set when the run's process is gone and it left no end record: the last time its state
    /// file was written. The row reads "lost", not "working".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_since: Option<f64>,
    /// Set when the run recorded its end (`done`, `stopped`, `looping, stopped`, ...) but its
    /// session still holds a turn that never closed: the last write of the run's state file.
    /// The row reads the recorded state with its age, not "working".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_since: Option<f64>,
    /// The session that started the run. After a change of lead the run answers to the new
    /// lead; this stays who gave the work. For Rune's map only, never in the JSON.
    #[serde(skip)]
    pub started_by: Option<String>,
}

/// A lane by what a person knows it as, "Codex Sol", and what it is for.
#[derive(Clone, Debug, PartialEq)]
pub struct LaneWords {
    pub words: String,
    pub provider: Provider,
    pub job: Job,
}

/// Who started each run of the room, from the lead's record.
fn launchers(keep: &Path, room: &str) -> Value {
    fs::read(crate::bridge::lead::path(keep, room))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|mut record| record.get_mut("launchers").map(Value::take))
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub(super) struct WorkerRunInfo {
    /// Whether the run is live now (`is_run_live`). A run that is not live is never "working".
    pub live: bool,
    /// When a run that is not live last wrote its state file.
    pub ended_at: Option<f64>,
    pub provider: Provider,
    pub manual_stop_until: Option<f64>,
    pub loop_stop_until: Option<f64>,
    pub ceiling_until: Option<f64>,
    pub model: Option<String>,
    pub role: &'static str,
    pub detail: BridgeRunDetail,
}

#[derive(Default)]
pub(super) struct LaneStatus {
    pub running: Option<LiveRun>,
    pub ceiling_until: Option<f64>,
    pub quota: Vec<Option<Quota>>,
}

#[derive(Default)]
pub(super) struct RoomContext {
    pub has_live_run: bool,
    pub workers: HashMap<String, WorkerRunInfo>,
    pub ducks: HashSet<String>,
    pub session_models: HashMap<String, String>,
    pub lanes: HashMap<(Provider, String), LaneStatus>,
    pub routing: Option<Routing>,
    pub lane_words: BTreeMap<String, LaneWords>,
    configured: Vec<(Provider, String, Job)>,
}

impl RoomContext {
    pub fn lane(&self, provider: Provider, sid: &str) -> Option<&str> {
        if let Some(worker) = self.workers.get(sid).filter(|w| w.provider == provider) {
            return Some(&worker.detail.lane);
        }
        let mut matches = self.configured.iter().filter(|(p, _, _)| *p == provider);
        let (_, name, _) = matches.next()?;
        matches.next().is_none().then_some(name.as_str())
    }

    pub fn job(&self, provider: Provider, lane: &str) -> Option<Job> {
        self.configured
            .iter()
            .find(|(p, name, _)| *p == provider && name == lane)
            .map(|(_, _, job)| *job)
    }
}

fn is_run_live(r: &Run) -> bool {
    match r.state.as_str() {
        "starting" | "waiting on lead" => true,
        "done" | "error" | "denied" | "stalled-background" | "looping, stopped"
        | "budget, stopped" | "stopped" => false,
        _ => {
            run_state::alive(r)
                || r.supervisor
                    .is_some_and(|(pid, start)| scope::is_agent_process_alive(pid, Some(start)))
        }
    }
}

/// When the run last wrote its state file, unix seconds.
fn state_written_at(r: &Run) -> Option<f64> {
    fs::metadata(r.directory.join("state.json"))
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|t| t.as_secs_f64())
}

/// When a run ended: prefer the recorded `window.ended_at` over `state.json`'s mtime, which
/// post-exit writes such as `gate_delta::settle` can bump after the run has already stopped.
fn run_ended_at(r: &Run) -> Option<f64> {
    r.window
        .as_ref()
        .and_then(|w| w.ended_at)
        .or_else(|| state_written_at(r))
}

/// A run that claims to be going (`running`, `waiting on lead`) whose process is gone: no exit
/// was recorded, so it is lost. Every other state is a recorded one.
fn is_run_lost(r: &Run, live: bool) -> bool {
    matches!(r.state.as_str(), "running" | "waiting on lead") && !live
}

fn observed_run_state(r: &Run, lost: bool) -> String {
    if let Some(actor) = r.stopped_by.as_ref().filter(|_| r.state == "stopped") {
        actor.description()
    } else if lost {
        "stopped".into()
    } else {
        r.state.clone()
    }
}

fn manual_stop_until(r: &Run, now: f64) -> Option<f64> {
    r.stopped_by
        .as_ref()
        .filter(|_| r.state == "stopped")
        .map(|actor| actor.at.min(now) + 600.)
        .filter(|until| *until > now)
}

fn loop_stop_window(r: &Run, now: f64) -> (Option<f64>, Option<f64>) {
    let stopped_at = (r.state == "looping, stopped")
        .then(|| run_ended_at(r))
        .flatten()
        .map(|at| at.min(now));
    let loop_stop_until = stopped_at.map(|at| at + 600.).filter(|until| *until > now);
    let ceiling_until = stopped_at
        .filter(|_| {
            r.detail.ends_with("input token ceiling") || r.detail.ends_with("output token ceiling")
        })
        .map(|at| at + CEILING_SECS)
        .filter(|until| *until > now);
    (loop_stop_until, ceiling_until)
}

pub(super) fn parse_build_milestones(brief: &str) -> Vec<String> {
    let mut in_build = false;
    let mut out = Vec::new();
    for raw in brief.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim();
        if trimmed.starts_with("## ") {
            if in_build {
                break;
            }
            if trimmed.eq_ignore_ascii_case("## Build") {
                in_build = true;
            }
            continue;
        }
        if !in_build || line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((num_part, rest)) = trimmed.split_once(". ") else {
            continue;
        };
        if num_part.is_empty() || !num_part.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let title = if let Some(inner) = rest.strip_prefix("**").and_then(|s| s.split("**").next())
        {
            inner.trim().trim_end_matches(['.', ':']).to_owned()
        } else {
            rest.split(['.', ':'])
                .next()
                .unwrap_or(rest)
                .trim()
                .chars()
                .take(72)
                .collect()
        };
        if !title.is_empty() {
            out.push(title);
        }
    }
    out
}

pub(super) fn parse_reported_done(notes: &[String], total: usize) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let mut explicit_count: Option<usize> = None;
    let mut checked_nums: BTreeSet<usize> = BTreeSet::new();
    for text in notes {
        for raw in text.lines() {
            let trimmed = raw.trim();
            let lower = trimmed.to_ascii_lowercase();
            // Match explicit "done: K/N" or "milestones done: K" or "K/N done"
            if let Some(after) = lower
                .strip_prefix("milestones done:")
                .or_else(|| lower.strip_prefix("done:"))
            {
                let num_str: String = after
                    .trim()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(k) = num_str.parse::<usize>() {
                    explicit_count = Some(explicit_count.map_or(k, |prev| prev.max(k)));
                }
            }
            if let Some(rest) = trimmed
                .strip_prefix("- [x] ")
                .or_else(|| trimmed.strip_prefix("- [X] "))
            {
                let num_str: String = rest
                    .trim()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(idx) = num_str.parse::<usize>() {
                    if (1..=total).contains(&idx) {
                        checked_nums.insert(idx);
                    }
                }
            }
            for prefix in ["milestone ", "item "] {
                if let Some(after) = lower.strip_prefix(prefix) {
                    let num_str: String =
                        after.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(idx) = num_str.parse::<usize>() {
                        if (1..=total).contains(&idx) && after.contains("done") {
                            checked_nums.insert(idx);
                        }
                    }
                }
            }
        }
    }
    if let Some(k) = explicit_count {
        Some(k.min(total))
    } else if !checked_nums.is_empty() {
        Some(checked_nums.len().min(total))
    } else {
        None
    }
}

fn outbox_files(run_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(run_dir.join("outbox"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    files
}

fn read_outbox_notes(run_dir: &Path) -> (Option<String>, Vec<String>) {
    let mut texts = Vec::new();
    for p in &outbox_files(run_dir) {
        if let Ok(content) = fs::read_to_string(p) {
            if !content.trim().is_empty() {
                texts.push(content);
            }
        }
    }
    let last_note = texts.last().and_then(|content| {
        content
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| {
                l.trim_start_matches('#')
                    .trim_start_matches('-')
                    .trim()
                    .chars()
                    .take(120)
                    .collect()
            })
    });
    (last_note, texts)
}

/// What a run's own files say of its work: the brief's milestones, how many are reported done,
/// and the newest note.
type Progress = (Vec<String>, Option<usize>, Option<String>);
/// The brief and each note in the outbox, as they were on disk.
type ProgressFiles = (Option<Stamp>, Vec<(PathBuf, Option<Stamp>)>);
thread_local! {
    static PROGRESS: std::cell::RefCell<HashMap<PathBuf, (ProgressFiles, Progress)>> =
        std::cell::RefCell::default();
}
/// Read again only when the brief or a note moved: a room's old runs are looked at on every draw.
fn progress_of(run_dir: &Path) -> Progress {
    let brief = run_dir.join("brief.md");
    let files = (
        Stamp::of(&brief),
        outbox_files(run_dir)
            .into_iter()
            .map(|p| (p.clone(), Stamp::of(&p)))
            .collect(),
    );
    let kept = PROGRESS.with(|k| {
        k.borrow()
            .get(run_dir)
            .filter(|(seen, _)| *seen == files)
            .map(|(_, progress)| progress.clone())
    });
    kept.unwrap_or_else(|| {
        let milestones = parse_build_milestones(&fs::read_to_string(brief).unwrap_or_default());
        let (note, texts) = read_outbox_notes(run_dir);
        let done = parse_reported_done(&texts, milestones.len());
        let progress = (milestones, done, note);
        PROGRESS.with(|k| {
            k.borrow_mut()
                .insert(run_dir.to_path_buf(), (files, progress.clone()))
        });
        progress
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn load_room_context(
    keep: &Path,
    repo: &Path,
    room: &str,
    viewer: &str,
    data: &Value,
    now: f64,
    runs: &[Run],
    displayed: &HashSet<&str>,
) -> RoomContext {
    let mut ctx = RoomContext::default();
    let cfg = config::load(keep, repo)
        .ok()
        .map(|resolved| resolved.config);
    let room_runs: Vec<_> = runs.iter().filter(|r| r.room == room).collect();
    let started = if room_runs.is_empty() {
        Value::Null
    } else {
        launchers(keep, room)
    };
    if let Some(cfg) = &cfg {
        ctx.routing = routing::load(
            keep,
            cfg,
            room,
            viewer,
            runs,
            data["codex"].get("week"),
            now,
        );
        for (name, lane) in &cfg.lanes {
            let provider = match lane.provider {
                LaneProvider::Claude => Provider::Claude,
                LaneProvider::Codex => Provider::Codex,
                LaneProvider::Agy => Provider::Agy,
            };
            let choice = ctx.routing.as_ref().and_then(|r| {
                r.build_choices
                    .iter()
                    .find(|c| c.lane.as_deref() == Some(name))
            });
            let vendor = choice
                .and_then(|c| routing::group_name(c.quota_group))
                .unwrap_or(match provider {
                    Provider::Claude => "Claude",
                    Provider::Codex => "Codex",
                    Provider::Pi => "Pi",
                    Provider::Agy => "Antigravity",
                });
            let words = if let Some(c) = choice.filter(|c| c.model.is_some()) {
                format!("{vendor} {}", c.model_label)
            } else {
                match &lane.model {
                    Model::Literal(model) if !model.trim().is_empty() => {
                        let vendor =
                            routing::group_name(routing::plan_group(cfg, lane, Some(model)))
                                .unwrap_or(vendor);
                        format!("{vendor} {}", crate::bridge::team::model_word(model))
                    }
                    _ => vendor.to_owned(),
                }
            };
            let words = LaneWords {
                words,
                provider,
                job: routing::lane_job(name, lane),
            };
            ctx.lane_words.insert(name.clone(), words);
            let key = (provider, name.clone());
            ctx.configured
                .push((provider, name.clone(), routing::lane_job(name, lane)));
            ctx.lanes.entry(key).or_default().quota =
                lane_quotas(cfg, &lane.gates, keep, data, &room_runs, now);
        }
    }
    // The registry is ordered by creation. Keep the newest live run for each lane
    // and the newest run detail for each conversation.
    for r in room_runs.into_iter().rev() {
        let live = is_run_live(r);
        ctx.has_live_run |= live;
        let (loop_stop_until, ceiling_until) = loop_stop_window(r, now);
        let lane = ctx.lanes.entry((r.provider, r.lane.clone())).or_default();
        if let Some(until) = ceiling_until {
            lane.ceiling_until = Some(lane.ceiling_until.map_or(until, |old| old.max(until)));
        }
        let sid = r
            .conversation
            .as_ref()
            .filter(|sid| !sid.is_empty() && !ctx.workers.contains_key(*sid));
        let lane_live = live && lane.running.is_none();
        if sid.is_some() || lane_live {
            let role = if r.lane == "orch" { "orch" } else { "worker" };
            let model = (!r.model.trim().is_empty())
                .then(|| r.model.clone())
                .or_else(|| match &cfg.as_ref()?.lanes.get(&r.lane)?.model {
                    Model::Literal(model) if !model.trim().is_empty() => Some(model.clone()),
                    _ => None,
                });
            let manual_stop_until = manual_stop_until(r, now);
            // Every run still participates in routing, lane state and the newest-worker map.
            // Only a node or the lane's newest live run displays milestone and outbox text.
            let detail_visible = sid.is_some_and(|sid| {
                displayed.contains(sid.as_str())
                    || manual_stop_until.is_some()
                    || loop_stop_until.is_some()
                    || ceiling_until.is_some()
            });
            let (milestones, done_count, outbox_note) = if detail_visible || lane_live {
                progress_of(&r.directory)
            } else {
                (Vec::new(), None, None)
            };
            let current_milestone = if milestones.is_empty() {
                None
            } else {
                let idx = done_count.unwrap_or(0).min(milestones.len() - 1);
                milestones.get(idx).cloned()
            };
            let last_note = outbox_note.or_else(|| {
                let item = r.last_item.trim();
                (!item.is_empty()).then(|| item.to_owned())
            });
            if lane_live {
                lane.running = Some(LiveRun {
                    label: r.label.clone(),
                    since: r.created,
                    milestone: current_milestone.clone(),
                });
            }
            let ended_at =
                (!live && detail_visible).then(|| run_ended_at(r).unwrap_or(r.created).min(now));
            let lost = is_run_lost(r, live);
            if let Some(sid) = sid {
                ctx.workers.insert(
                    sid.clone(),
                    WorkerRunInfo {
                        live,
                        ended_at,
                        provider: r.provider,
                        manual_stop_until,
                        loop_stop_until,
                        ceiling_until,
                        model,
                        role,
                        detail: BridgeRunDetail {
                            run_id: r.id.clone(),
                            lane: r.lane.clone(),
                            label: r.label.clone(),
                            state: observed_run_state(r, lost),
                            last_note,
                            milestones,
                            done_count,
                            current_milestone,
                            lost_since: ended_at.filter(|_| lost),
                            ended_since: None,
                            started_by: started[&r.id]["session"]
                                .as_str()
                                .or(Some(&r.lead.session))
                                .filter(|sid| !sid.is_empty())
                                .map(str::to_owned),
                        },
                    },
                );
            }
        }
    }

    let db_path = store::default_path(keep);
    if db_path.exists() {
        if let Ok(conn) = crate::bridge::reader::Reader::open(&db_path) {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT DISTINCT sub.subscriber_session
                 FROM bridge_subscriptions sub
                 JOIN bridge_sessions s ON s.session = sub.subscriber_session
                 WHERE s.room = ?1 AND s.left_at IS NULL",
            ) {
                if let Ok(rows) = stmt.query_map(params![room], |r| r.get::<_, String>(0)) {
                    for sid in rows.flatten() {
                        ctx.ducks.insert(sid);
                    }
                }
            }
            if let Ok(mut stmt) = conn.prepare("SELECT session, model FROM bridge_session_models") {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                {
                    for (sid, model) in rows.flatten() {
                        ctx.session_models.insert(sid, model);
                    }
                }
            }
        }
    }

    ctx
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn sample_run(dir: &Path, state: &str, detail: &str, ended_at: Option<f64>) -> Run {
        let mut value = json!({
            "id": "run-1",
            "lane": "neon",
            "worktree": dir,
            "directory": dir,
            "label": "test-run",
            "room": "room-1",
            "lead": { "provider": "agy", "session": "lead-1", "worktree": dir },
            "task_key": "task-1",
            "conversation": "worker-1",
            "provider": "agy",
            "model": "test-model",
            "created": 1000.0,
            "pid": 0,
            "start": 0,
            "argv": "",
            "state": state,
            "detail": detail,
            "last_item": "",
            "grants": [],
            "before": [],
            "after": [],
            "attempt": 1
        });
        if let Some(ended) = ended_at {
            value["window"] = json!({ "started_at": 1000.0, "ended_at": ended, "settled": true });
        }
        serde_json::from_value(value).unwrap()
    }

    fn write_state_with_mtime(dir: &Path, mtime: f64) {
        let state_path = dir.join("state.json");
        fs::write(&state_path, "{}").unwrap();
        fs::File::open(&state_path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs_f64(mtime))
            .unwrap();
    }

    #[test]
    fn historical_run_text_is_read_only_for_visible_workers_or_the_live_lane() {
        let root = tempfile::tempdir().unwrap();
        let now = 2000.;
        let make = |sid: &str, state, detail, ended_at, created| {
            let dir = root.path().join(sid);
            fs::create_dir_all(dir.join("outbox")).unwrap();
            fs::write(dir.join("brief.md"), "## Build\n1. First\n2. Second\n").unwrap();
            fs::write(
                dir.join("outbox/report.md"),
                format!("report from {sid}\nDone: 1/2\n"),
            )
            .unwrap();
            write_state_with_mtime(&dir, now - 100.);
            let mut run = sample_run(&dir, state, detail, ended_at);
            run.id = sid.into();
            run.conversation = Some(sid.into());
            run.created = created;
            run.last_item = "stored item".into();
            run
        };
        let mut runs = vec![
            make("history", "done", "", Some(1000.), 1.),
            make("visible", "running", "", None, 2.),
            make("manual", "stopped", "", None, 3.),
            make(
                "ceiling",
                "looping, stopped",
                "input token ceiling",
                Some(now - 700.),
                4.,
            ),
            make("older-live", "starting", "", None, 5.),
            make("newest-live", "starting", "", None, 6.),
        ];
        runs[2].stopped_by = Some(crate::bridge::run_state::StoppedBy {
            at: now - 20.,
            session: Some("lead-1".into()),
            provider: Some(Provider::Agy),
        });
        let load = |displayed: &HashSet<&str>| {
            load_room_context(
                root.path(),
                root.path(),
                "room-1",
                "self",
                &Value::Null,
                now,
                &runs,
                displayed,
            )
        };
        let ctx = load(&HashSet::from(["visible"]));
        assert_eq!(
            ctx.workers.len(),
            runs.len(),
            "hidden runs retain worker identity"
        );
        assert!(ctx.has_live_run);
        for hidden in ["history", "older-live"] {
            let worker = &ctx.workers[hidden];
            assert!(worker.detail.milestones.is_empty());
            assert_eq!(worker.detail.last_note.as_deref(), Some("stored item"));
            assert_eq!(ctx.lane(Provider::Agy, hidden), Some("neon"));
        }
        for visible in ["visible", "manual", "ceiling", "newest-live"] {
            let detail = &ctx.workers[visible].detail;
            assert_eq!(detail.done_count, Some(1));
            assert_eq!(detail.current_milestone.as_deref(), Some("Second"));
            assert_eq!(
                detail.last_note.as_deref(),
                Some(format!("report from {visible}").as_str())
            );
        }
        assert_eq!(ctx.workers["visible"].detail.lost_since, Some(now - 100.));
        assert!(ctx.workers["manual"].manual_stop_until.is_some());
        assert!(ctx.workers["ceiling"].loop_stop_until.is_none());
        assert!(ctx.workers["ceiling"].ceiling_until.is_some());
        let live = ctx.lanes[&(Provider::Agy, "neon".into())]
            .running
            .as_ref()
            .unwrap();
        assert_eq!(live.milestone.as_deref(), Some("Second"));

        // A historical run whose session returns is read in that same frame; no display cache
        // can hide any newer notes. Likewise an ongoing worker's milestones remain fresh.
        fs::write(
            runs[0].directory.join("outbox/z-new.md"),
            "new report\nDone: 2/2\n",
        )
        .unwrap();
        let next = load(&HashSet::from(["history"]));
        assert_eq!(
            next.workers["history"].detail.last_note.as_deref(),
            Some("new report")
        );
        assert_eq!(next.workers["history"].detail.done_count, Some(2));
        assert_eq!(next.workers["history"].ended_at, Some(1000.));
    }

    #[test]
    fn loop_stop_prefers_recorded_ended_at_over_later_state_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let now = 2000.0;
        write_state_with_mtime(dir.path(), now + 5.0);
        let run = sample_run(dir.path(), "looping, stopped", "loop", Some(now - 599.0));
        let (loop_stop_until, ceiling_until) = loop_stop_window(&run, now);
        assert_eq!(loop_stop_until, Some(now + 1.0));
        assert!(ceiling_until.is_none());
        let (expired_loop, _) = loop_stop_window(&run, now + 1.0);
        assert!(expired_loop.is_none());
    }

    #[test]
    fn loop_stop_clamps_mid_frame_end_and_fallback_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let now = 2000.0;
        let recorded = sample_run(
            dir.path(),
            "looping, stopped",
            "step 2 · 64000 input tokens · input token ceiling",
            Some(now + 0.05),
        );
        let (loop_stop_until, ceiling_until) = loop_stop_window(&recorded, now);
        assert_eq!(loop_stop_until, Some(now + 600.0));
        assert_eq!(ceiling_until, Some(now + CEILING_SECS));

        write_state_with_mtime(dir.path(), now + 0.05);
        let fallback = sample_run(dir.path(), "looping, stopped", "repeated lines", None);
        let (fallback_loop, fallback_ceiling) = loop_stop_window(&fallback, now);
        assert_eq!(fallback_loop, Some(now + 600.0));
        assert!(fallback_ceiling.is_none());
    }

    #[test]
    fn manual_stop_clamps_mid_frame_stop_and_expires_at_ten_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let now = 2000.0;
        let mut run = sample_run(dir.path(), "stopped", "", None);
        run.stopped_by = Some(crate::bridge::run_state::StoppedBy {
            at: now + 0.05,
            session: Some("lead-1".into()),
            provider: Some(Provider::Agy),
        });
        assert_eq!(manual_stop_until(&run, now), Some(now + 600.0));
        run.stopped_by.as_mut().unwrap().at = now - 599.0;
        assert_eq!(manual_stop_until(&run, now), Some(now + 1.0));
        run.stopped_by.as_mut().unwrap().at = now - 600.0;
        assert!(manual_stop_until(&run, now).is_none());
    }
}

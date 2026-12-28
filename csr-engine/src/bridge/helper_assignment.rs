//! Evidence for helper dispatch. The assignment is written before registration;
//! subsequent run-state saves keep its observed outcome current.
use super::{
    item,
    routing::{Call, Choice},
    run_state::{self, Run},
};
use anyhow::Result;
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Assignment {
    task: String,
    #[serde(default)]
    queued_task: Option<String>,
    label: String,
    offered: Option<String>,
    #[serde(default)]
    ranked: Option<String>,
    #[serde(default)]
    offer_source: Option<String>,
    reason: String,
    chosen: String,
    provider: item::Provider,
    chooser: Option<item::Origin>,
    explicit: bool,
    #[serde(default)]
    call: Option<Call>,
    run: String,
    started_at: Option<f64>,
    end_result: Option<String>,
}

pub(super) fn record(keep: &Path, run: &Run, offer: Option<&Choice>, explicit: bool) -> Result<()> {
    let chooser = super::store::BridgeStore::open_for_hook(&super::store::default_path(keep))
        .ok()
        .and_then(|db| match super::scope::bind_mcp(&db) {
            super::scope::BindResult::Bound(caller) if caller.room == run.room => {
                Some(caller.origin)
            }
            _ => None,
        });
    let ranked = offer.and_then(|choice| choice.lane.clone());
    let offer_source = offer.and_then(|choice| {
        let lane = choice.lane.as_deref()?;
        if !explicit {
            return Some("default".to_owned());
        }
        let key = hint_key(&run.room, run.lead_term, &run.lead.session);
        if choice.task_id.as_ref().is_some_and(|task| {
            fs::read_to_string(panel_path(keep, &key, task))
                .ok()
                .as_deref()
                == Some(lane)
        }) {
            return Some("panel".to_owned());
        }
        let delivered = read_recommendation(&keep.join("bridge-helper-hints").join(&key))?;
        (delivered.task == choice.task_id
            && (delivered.lane.as_deref() == Some(lane)
                && delivered.provider == Some(choice.provider)
                || choice
                    .call
                    .and_then(|call| delivered.picks[call.index()].as_ref())
                    .is_some_and(|p| {
                        p.lane == lane && p.provider == choice.provider && p.model == choice.model
                    })))
        .then(|| "lead prompt".to_owned())
    });
    let assignment = Assignment {
        task: item::item_id(
            &run.room,
            &run.lead.session,
            item::ItemKind::Task,
            &run.task_key,
        ),
        queued_task: offer.and_then(|choice| choice.task_id.clone()),
        label: run.label.clone(),
        offered: offer_source.as_ref().and(ranked.clone()),
        ranked,
        offer_source,
        reason: offer.map_or_else(
            || "No eligible offer".into(),
            |choice| choice.offer_reason.clone(),
        ),
        chosen: run.lane.clone(),
        provider: run.provider,
        chooser,
        explicit,
        call: offer.and_then(|choice| choice.call),
        run: run.id.clone(),
        started_at: None,
        end_result: None,
    };
    save(keep, &assignment)
}

fn save(keep: &Path, assignment: &Assignment) -> Result<()> {
    let dir = run_state::control(keep, &assignment.run)?;
    crate::companion::private::write_atomic(
        &dir.join("assignment.json"),
        &serde_json::to_string(assignment)?,
        &dir,
    )?;
    Ok(())
}

fn read(keep: &Path, run: &Run) -> Result<Option<Assignment>> {
    match fs::read(run_state::control(keep, &run.id)?.join("assignment.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn defaulted(keep: &Path, run: &Run) -> Result<bool> {
    Ok(read(keep, run)?.is_some_and(|assignment| !assignment.explicit))
}

pub(super) fn default_call(keep: &Path, run: &Run) -> Result<Option<Call>> {
    Ok(read(keep, run)?
        .filter(|a| !a.explicit)
        .and_then(|a| a.call))
}

fn observe(assignment: &mut Assignment, run: &Run) -> bool {
    let mut changed = false;
    if assignment.started_at.is_none() && run.attempt > 0 {
        assignment.started_at = run.window.as_ref().map(|window| window.started_at);
        changed = assignment.started_at.is_some();
    }
    let result = if matches!(run.state.as_str(), "running" | "waiting on lead")
        && !run_state::alive(run)
        && !run
            .supervisor
            .is_some_and(|(pid, start)| super::scope::is_agent_process_alive(pid, Some(start)))
    {
        Some("interrupted (outcome unverified)".into())
    } else {
        (!matches!(
            run.state.as_str(),
            "starting" | "running" | "waiting on lead"
        ))
        .then(|| run.state.clone())
    };
    if assignment.end_result != result {
        assignment.end_result = result;
        changed = true;
    }
    changed
}

pub(super) fn update(keep: &Path, run: &Run) -> Result<()> {
    if run.seat {
        return Ok(());
    }
    if let Some(mut assignment) = read(keep, run)? {
        if observe(&mut assignment, run) {
            save(keep, &assignment)?;
        }
    }
    Ok(())
}

/// Record the successful process spawn even if it exits before the supervisor
/// can inspect its PID or save the running state.
pub(super) fn started(keep: &Path, run: &Run, at: f64) -> Result<()> {
    if let Some(mut assignment) = read(keep, run)? {
        assignment.started_at.get_or_insert(at);
        assignment.end_result = None;
        save(keep, &assignment)?;
    }
    Ok(())
}

pub(super) fn for_run(keep: &Path, run: &Run) -> Option<serde_json::Value> {
    let mut assignment = read(keep, run).ok()??;
    observe(&mut assignment, run);
    serde_json::to_value(assignment).ok()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub counts: BTreeMap<String, usize>,
    pub offers: usize,
    pub accepted: usize,
    pub complete: bool,
}

impl Tally {
    fn add(&mut self, model: Option<&str>, offer: Option<bool>) {
        *self
            .counts
            .entry(
                model
                    .filter(|m| !m.trim().is_empty())
                    .map_or("Unknown model".into(), super::team::model_word),
            )
            .or_default() += 1;
        if let Some(accepted) = offer {
            self.offers += 1;
            self.accepted += usize::from(accepted);
        }
    }

    fn line(&self) -> String {
        let count: usize = self.counts.values().sum();
        if count == 0 {
            return "Today: no recorded helper starts".into();
        }
        let vendors = self
            .counts
            .iter()
            .map(|(name, count)| format!("{count} {name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut line = format!(
            "Today: {count} {}, {vendors}.",
            if count == 1 { "helper" } else { "helpers" }
        );
        if self.offers > 0 {
            line.push_str(&format!(
                " Offer taken {} of {}.",
                self.accepted, self.offers
            ));
        }
        line
    }
}

#[cfg(test)]
pub(crate) fn today(keep: &Path, room: &str, runs: &[Run], now: f64) -> String {
    today_data(keep, room, runs, now).words()
}

pub(crate) fn today_data(keep: &Path, room: &str, runs: &[Run], now: f64) -> Tally {
    let Some(day) = Local
        .timestamp_opt(now as i64, 0)
        .single()
        .map(|at| at.date_naive())
    else {
        return Tally::default();
    };
    let same_day = |at: f64| {
        Local
            .timestamp_opt(at as i64, 0)
            .single()
            .is_some_and(|at| at.date_naive() == day)
    };
    let mut tally = Tally::default();
    for run in runs.iter().filter(|run| {
        run.room == room
            && !run.seat
            && (same_day(run.created)
                || run
                    .window
                    .as_ref()
                    .is_some_and(|window| same_day(window.started_at)))
    }) {
        let Ok(Some(assignment)) = read(keep, run) else {
            continue;
        };
        // Recover a start from state.json if the supervisor stopped between saves.
        let started = assignment.started_at.or_else(|| {
            run.window
                .as_ref()
                .filter(|_| run.attempt > 0)
                .map(|window| window.started_at)
        });
        if started.is_some_and(same_day) {
            tally.add(
                Some(&run.model),
                assignment
                    .offered
                    .as_ref()
                    .map(|offered| offered == &assignment.chosen),
            );
        }
    }
    // Child rows are already durable start records, keyed by parent and child ID.
    // A parent chose them directly; the bridge did not make an offer for those starts.
    let mut child_history_available = false;
    if let Some(mut conn) = super::fleet::open_bridge_db_readonly(keep) {
        let mut db = super::fleet::DbBudget::new(&mut conn, std::time::Duration::from_millis(50));
        if let Some(conn) = db.connection() {
            let read = || -> rusqlite::Result<Vec<(Option<String>, f64)>> {
                let mut stmt = conn.prepare("SELECT model, started_at FROM bridge_agents WHERE room=?1 AND started_at BETWEEN ?2 AND ?3")?;
                let rows = stmt.query_map(rusqlite::params![room, now - 90_000., now], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
                rows.collect()
            };
            if let Ok(rows) = read() {
                child_history_available = true;
                for (model, at) in rows {
                    if same_day(at) {
                        tally.add(model.as_deref(), None);
                    }
                }
            }
        }
    }
    tally.complete = child_history_available;
    tally
}

impl Tally {
    pub(crate) fn words(&self) -> String {
        if self.complete {
            self.line()
        } else if self.counts.is_empty() {
            "Today's helper history unavailable".into()
        } else {
            format!("{} Subagent history unavailable.", self.line())
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Recommendation {
    lane: Option<String>,
    task: Option<String>,
    provider: Option<item::Provider>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    picks: [Option<StayPick>; 2],
    class: String,
    words: String,
    #[serde(default)]
    told_at: Option<f64>,
}

impl Recommendation {
    fn same_offer(&self, other: &Self) -> bool {
        self.lane == other.lane
            && self.provider == other.provider
            && self.model == other.model
            && self.task == other.task
            && self.class == other.class
            && self
                .picks
                .iter()
                .zip(&other.picks)
                .all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => a.same_helper(b),
                    (None, None) => true,
                    _ => false,
                })
    }
}

fn read_recommendation(path: &Path) -> Option<Recommendation> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StayPick {
    pub lane: String,
    pub model: Option<String>,
    pub provider: item::Provider,
    pub until: Option<f64>,
}

impl StayPick {
    fn from_choice(choice: &Choice) -> Option<Self> {
        Some(Self {
            lane: choice.lane.clone()?,
            model: choice.model.clone(),
            provider: choice.provider,
            until: choice.stay_until,
        })
    }
    fn same_helper(&self, other: &Self) -> bool {
        self.lane == other.lane && self.model == other.model && self.provider == other.provider
    }
}

/// The delivered file is written only after a successful prompt delivery.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Delivery {
    pub at: Option<f64>,
    pub recipient: item::Provider,
    pub helper: Option<String>,
    pub picks: [Option<StayPick>; 2],
}

pub(crate) fn last_told(keep: &Path, room: &str, session: &str) -> Option<Delivery> {
    let state = super::lead::record(keep, room).ok()??;
    if state.ended || state.lead.session != session {
        return None;
    }
    let path = keep
        .join("bridge-helper-hints")
        .join(hint_key(room, state.term, session));
    let recorded = read_recommendation(&path)?;
    Some(Delivery {
        at: recorded.told_at,
        recipient: state.lead.provider,
        helper: recorded.lane,
        picks: recorded.picks,
    })
}

#[derive(Serialize, Deserialize)]
struct CachedRecommendation {
    at: f64,
    offer: Option<Recommendation>,
    #[serde(default)]
    delivered: bool,
}

/// Only the current lead can receive a hint. Cache the expensive scan for 60 seconds
/// across prompt processes; actual starts still compute a fresh ranking.
pub(super) fn hint(keep: &Path, room: &str, me: &item::Origin, now: f64) -> Option<Hint> {
    let state = super::lead::record(keep, room).ok()??;
    if state.ended || state.lead != *me || super::scope::kill_switched() {
        return None;
    }
    let key = hint_key(room, state.term, &me.session);
    let path = keep
        .join("bridge-helper-hints")
        .join(&key)
        .with_extension("cache");
    let cached: Option<CachedRecommendation> = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|c: &CachedRecommendation| (0. ..60.).contains(&(now - c.at)));
    // Nothing is sent on this hot path. Any new recommendation rechecks consent below,
    // and every actual launch independently checks it again.
    if cached
        .as_ref()
        .is_some_and(|c| c.delivered || c.offer.is_none())
    {
        return None;
    }
    let consent = super::scope::consented_vendors(keep);
    if !consent.contains(&me.provider) {
        return None;
    }
    let cached = if let Some(cached) = cached.filter(|c| {
        c.offer
            .as_ref()
            .and_then(|o| o.provider)
            .is_none_or(|provider| consent.contains(&provider))
            && c.offer.as_ref().is_none_or(|o| {
                o.picks
                    .iter()
                    .flatten()
                    .all(|pick| consent.contains(&pick.provider))
            })
    }) {
        cached
    } else {
        let offer = rank_hint(keep, room, me, now);
        let delivered = offer
            .as_ref()
            .is_some_and(|offer| refresh_stay(keep, &key, offer));
        let cache = CachedRecommendation {
            at: now,
            offer,
            delivered,
        };
        if let Ok(words) = serde_json::to_string(&cache) {
            let _ = crate::companion::private::write_atomic(&path, &words, keep);
        }
        cache
    };
    if cached.delivered {
        return None;
    }
    Hint::pending(keep, &key, cached.offer?)
}

/// When a plan resets and the same helper wins again, renew its stay without
/// pretending that a new prompt was delivered or repeating its unchanged text.
fn refresh_stay(keep: &Path, key: &str, offer: &Recommendation) -> bool {
    let path = keep.join("bridge-helper-hints").join(key);
    let Some(old) = read_recommendation(&path).filter(|old| old.same_offer(offer)) else {
        return false;
    };
    if old.picks == offer.picks {
        return true;
    }
    let Ok(lock) =
        crate::companion::private::open_private(&path.with_extension("lock"), true, keep)
    else {
        return true;
    };
    if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
        return true;
    }
    let Some(mut old) = read_recommendation(&path).filter(|old| old.same_offer(offer)) else {
        return false;
    };
    old.picks = offer.picks.clone();
    if let Ok(words) = serde_json::to_string(&old) {
        let _ = crate::companion::private::write_atomic(&path, &words, keep);
    }
    true
}

fn rank_hint(keep: &Path, room: &str, me: &item::Origin, now: f64) -> Option<Recommendation> {
    let root = super::config::repo_root(Path::new(&me.worktree)).ok()?;
    let cfg = super::config::load(keep, &root).ok()?.config;
    if cfg.lanes.is_empty() {
        return None;
    }
    let routes = super::routing::fresh_routes(keep, &cfg, room, &me.session, None, now)?;
    let offer = routes.choices.iter().find(|choice| choice.rank == Some(1));
    let first = |choices: &[Choice]| {
        choices
            .iter()
            .find(|choice| choice.rank == Some(1) && choice.lane.is_some())
            .cloned()
    };
    let choices = [
        first(&routes.architect_choices),
        first(&routes.build_choices),
    ];
    let words = hint_words(&choices, routes.next_label.as_deref(), offer)?;
    let class = offer.map_or("no eligible helper", |c| match c.call {
        Some(Call::Worker) => "worker",
        Some(Call::Architect) => "architect",
        None => c.job.label(),
    });
    Some(Recommendation {
        lane: offer.and_then(|choice| choice.lane.clone()),
        provider: offer.map(|choice| choice.provider),
        model: offer.and_then(|choice| choice.model.clone()),
        picks: choices.map(|choice| choice.as_ref().and_then(StayPick::from_choice)),
        task: routes
            .choices
            .iter()
            .find_map(|choice| choice.task_id.clone())
            .or(routes.next_label),
        class: class.into(),
        words,
        told_at: None,
    })
}

fn hint_words(
    choices: &[Option<Choice>; 2],
    task: Option<&str>,
    offer: Option<&Choice>,
) -> Option<String> {
    let render = |detail: u8, task_bytes: usize| {
        let describe = |choice: Option<&Choice>| {
            choice.map_or("none free".into(), |c| {
                let mut words = c.model_label.clone();
                if let Some(lane) = &c.lane {
                    words += &format!(", helper {lane}");
                }
                let reason = match detail {
                    2 => c.offer_reason.as_str(),
                    1 => c
                        .offer_reason
                        .split_once(", full again ")
                        .map_or(c.offer_reason.as_str(), |(before, _)| before),
                    _ => super::routing::group_name(c.quota_group).unwrap_or(""),
                };
                if !reason.is_empty() {
                    words += &format!(" ({reason})");
                }
                if c.needs_yes {
                    words += ", asks the owner first";
                }
                words
            })
        };
        let mut words = format!(
            "Worker: {}. Architect: {}.",
            describe(choices[Call::Worker.index()].as_ref()),
            describe(choices[Call::Architect.index()].as_ref())
        );
        if let Some(task) = task {
            let task = item::truncate_utf8(task, task_bytes).trim();
            words += &format!(
                " Queued{}: {}.",
                if task.is_empty() {
                    String::new()
                } else {
                    format!(" {task}")
                },
                describe(offer)
            );
        }
        Some(
            super::sanitize::scrub_bridge_text(&words)
                .ok()?
                .0
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        )
    };
    for detail in (0..=2).rev() {
        let words = render(detail, 64)?;
        if words.len() <= 300 {
            return Some(words);
        }
    }
    let words = render(0, 0)?;
    // A configured name is an identifier. Never cut one in half, even when the
    // owner has chosen unusually long custom names.
    let task_bytes = 300usize.saturating_sub(words.len() + 1).min(64);
    render(0, task_bytes)
}

fn hint_key(room: &str, term: u64, session: &str) -> String {
    blake3::hash(format!("{room}:{term}:{session}").as_bytes())
        .to_hex()
        .to_string()
}

fn panel_path(keep: &Path, key: &str, task: &str) -> std::path::PathBuf {
    let id = blake3::hash(format!("{key}:{task}").as_bytes()).to_hex();
    keep.join("bridge-helper-panel").join(id.as_str())
}

/// Record the specific task offer that a person pressed in the panel.
#[cfg(feature = "rune-native")]
pub(crate) fn panel_offer(keep: &Path, room: &str, session: &str, task: &str, lane: &str) {
    if let Ok(Some(state)) = super::lead::record(keep, room) {
        if !state.ended && state.lead.session == session {
            let key = hint_key(room, state.term, session);
            let _ =
                crate::companion::private::write_atomic(&panel_path(keep, &key, task), lane, keep);
        }
    }
}

pub(super) struct Hint {
    pub words: String,
    offer: Recommendation,
    path: std::path::PathBuf,
    _lock: fs::File,
}

impl Hint {
    fn pending(keep: &Path, key: &str, offer: Recommendation) -> Option<Self> {
        let path = keep.join("bridge-helper-hints").join(key);
        if read_recommendation(&path).is_some_and(|old| old.same_offer(&offer)) {
            return None;
        }
        let lock =
            crate::companion::private::open_private(&path.with_extension("lock"), true, keep)
                .ok()?;
        fs2::FileExt::try_lock_exclusive(&lock).ok()?;
        if read_recommendation(&path).is_some_and(|old| old.same_offer(&offer)) {
            return None;
        }
        Some(Self {
            words: offer.words.clone(),
            offer,
            path,
            _lock: lock,
        })
    }

    pub(super) fn delivered(&self, keep: &Path) {
        let mut delivered = self.offer.clone();
        delivered.told_at = Some(super::store::now_secs());
        let Ok(words) = serde_json::to_string(&delivered) else {
            return;
        };
        if crate::companion::private::write_atomic(&self.path, &words, keep).is_err() {
            return;
        }
        let path = self.path.with_extension("cache");
        let Some(mut cache) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<CachedRecommendation>(&bytes).ok())
        else {
            return;
        };
        if !cache
            .offer
            .as_ref()
            .is_some_and(|offer| offer.same_offer(&self.offer))
        {
            return;
        }
        cache.delivered = true;
        if let Ok(words) = serde_json::to_string(&cache) {
            let _ = crate::companion::private::write_atomic(&path, &words, keep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_names_both_helpers_and_keeps_approval_with_a_long_queue() {
        use super::super::routing::Job;
        let helper = |lane: &str, model: &str, plan: &str, call, needs_yes| Choice {
            task_id: None,
            lane: Some(lane.into()),
            session: None,
            provider: match plan {
                "Claude" => item::Provider::Claude,
                "Codex" => item::Provider::Codex,
                _ => item::Provider::Agy,
            },
            job: Job::Builder,
            rank: Some(1),
            reason: None,
            offer_reason: format!("{plan}: 44% left, full again Sun 12:59 pm"),
            model: Some(model.into()),
            model_label: model.into(),
            needs_yes,
            call: Some(call),
            stay_until: None,
            weekly_floor: None,
            hour_floor: None,
            free: 1,
            quota_group: match plan {
                "Claude" => "Claude",
                "Codex" => "Codex",
                "Antigravity" => "Claude and GPT models",
                _ => "Gemini Models",
            },
            role_fit: 0,
            forecast_eligible: true,
            label: lane.into(),
        };
        let architect = helper(
            "orch",
            "Neon Orchestrator",
            "Gemini",
            Call::Architect,
            false,
        );
        let worker = helper("claude", "Sonnet", "Claude", Call::Worker, false);
        let choices = [Some(architect.clone()), Some(worker)];
        let short = hint_words(&choices, None, None).unwrap();
        assert!(short.contains("Sonnet, helper claude"), "{short}");
        assert!(short.contains("Neon Orchestrator, helper orch"), "{short}");
        let architect = helper("astra", "Astra", "Codex", Call::Architect, true);
        let worker = helper("sonnet-any", "Sonnet", "Antigravity", Call::Worker, false);
        let choices = [Some(architect.clone()), Some(worker)];
        let long = hint_words(&choices, Some("Review architecture and implementation before sending the release candidate to the owner"), Some(&architect)).unwrap();
        assert!(long.len() <= 300 && !long.contains('\n'), "{long}");
        assert!(
            long.contains("helper sonnet-any") && long.matches("helper astra").count() == 2,
            "{long}"
        );
        assert!(
            long.contains("Queued") && long.matches("asks the owner first").count() == 2,
            "{long}"
        );
        assert!(
            !long.contains("full again") && long.contains("44% left"),
            "{long}"
        );
        let architect = helper(
            "astra-architecture-approval-long-lane",
            "Astra",
            "Codex",
            Call::Architect,
            true,
        );
        let worker = helper(
            "sonnet-any-long-worker-lane",
            "Sonnet",
            "Antigravity",
            Call::Worker,
            false,
        );
        let choices = [Some(architect.clone()), Some(worker)];
        let compact = hint_words(&choices, Some("Review architecture and implementation before sending the release candidate to the owner"), Some(&architect)).unwrap();
        assert!(compact.len() <= 300, "{compact}");
        assert!(
            compact.contains("helper sonnet-any-long-worker-lane")
                && compact
                    .matches("helper astra-architecture-approval-long-lane")
                    .count()
                    == 2,
            "{compact}"
        );
        assert!(
            !compact.contains("full again") && !compact.contains("44% left"),
            "{compact}"
        );
    }

    #[test]
    fn report_counts_observed_children_but_only_counts_real_offers() {
        let mut tally = Tally::default();
        assert_eq!(tally.line(), "Today: no recorded helper starts");
        for i in 0..13 {
            tally.add(Some("claude-sonnet-5-5"), (i < 4).then_some(false));
        }
        assert_eq!(
            tally.line(),
            "Today: 13 helpers, 13 Sonnet. Offer taken 0 of 4."
        );
        tally.add(Some("gpt-6.2-sol"), Some(true));
        assert_eq!(
            tally.line(),
            "Today: 14 helpers, 1 Sol, 13 Sonnet. Offer taken 1 of 5."
        );
    }

    #[test]
    fn a_hint_is_pending_until_delivery_then_only_a_change_can_repeat_it() {
        let home = tempfile::tempdir().unwrap();
        let pending = |words: &str| {
            Hint::pending(
                home.path(),
                "lead",
                Recommendation {
                    lane: Some(words.into()),
                    provider: None,
                    model: None,
                    picks: Default::default(),
                    task: None,
                    class: "eligible role".into(),
                    words: words.into(),
                    told_at: None,
                },
            )
        };
        let first = pending("Use Sol").unwrap();
        assert!(pending("Use Sol").is_none(), "another hook holds the offer");
        drop(first);
        let retry = pending("Use Sol").unwrap();
        retry.delivered(home.path());
        drop(retry);
        assert!(
            pending("Use Sol").is_none(),
            "reads the delivered value from disk"
        );
        assert!(pending("Use Neon").is_some());
    }

    #[test]
    fn a_quota_point_is_not_a_new_offer() {
        let home = tempfile::tempdir().unwrap();
        let pending = |lane: &str, percent: u8| {
            Hint::pending(
                home.path(),
                "lead",
                Recommendation {
                    lane: Some(lane.into()),
                    provider: None,
                    model: None,
                    picks: Default::default(),
                    task: None,
                    class: "weekly allowance".into(),
                    words: format!("Use {lane} for build helpers ({percent}% of its week left)."),
                    told_at: None,
                },
            )
        };
        let first = pending("Sol", 96).unwrap();
        first.delivered(home.path());
        drop(first);
        assert!(pending("Sol", 95).is_none());
        let changed = pending("Neon", 95).unwrap();
        changed.delivered(home.path());
        drop(changed);
        assert!(pending("Neon", 95).is_none());
    }

    #[test]
    fn same_helper_after_reset_renews_stay_without_recording_another_delivery() {
        let home = tempfile::tempdir().unwrap();
        let mut rec = Recommendation {
            lane: Some("sol".into()),
            provider: Some(item::Provider::Codex),
            model: Some("gpt-6.2-sol".into()),
            task: None,
            class: "worker".into(),
            words: "Workers: Sol.".into(),
            told_at: None,
            picks: [
                None,
                Some(StayPick {
                    lane: "sol".into(),
                    model: Some("gpt-6.2-sol".into()),
                    provider: item::Provider::Codex,
                    until: Some(100.),
                }),
            ],
        };
        let hint = Hint::pending(home.path(), "lead", rec.clone()).unwrap();
        hint.delivered(home.path());
        drop(hint);
        let path = home.path().join("bridge-helper-hints/lead");
        let at = read_recommendation(&path).unwrap().told_at;
        rec.picks[1].as_mut().unwrap().until = Some(200.);
        assert!(refresh_stay(home.path(), "lead", &rec));
        let renewed = read_recommendation(&path).unwrap();
        assert_eq!(renewed.told_at, at);
        assert_eq!(renewed.picks[1].as_ref().unwrap().until, Some(200.));
        rec.picks[1].as_mut().unwrap().model = Some("gpt-6-luna".into());
        assert!(
            Hint::pending(home.path(), "lead", rec).is_some(),
            "model change must repeat"
        );
    }

    #[test]
    fn room_history_counts_children_from_the_store_and_reports_empty_history() {
        use crate::bridge::{
            agents::{AgentKey, AgentRecord},
            store::{self, BridgeStore},
        };
        let home = tempfile::tempdir().unwrap();
        let keep = home.path();
        let db = BridgeStore::open(&store::default_path(keep)).unwrap();
        let now = store::now_secs();
        assert_eq!(
            today(keep, "room", &[], now),
            "Today: no recorded helper starts"
        );
        let parent = item::Origin {
            provider: item::Provider::Claude,
            session: "parent".into(),
            worktree: "/fixture".into(),
        };
        store::explicit_join(&db, "room", &parent, None, now).unwrap();
        let child = AgentRecord::new(
            AgentKey {
                parent_session: parent.session.clone(),
                agent_id: "child".into(),
            },
            item::Provider::Claude,
            "room",
            now,
        );
        assert!(db.upsert_agent(&child).unwrap());
        assert!(db.finish_agent(&child.key, now, None).unwrap());
        assert_eq!(
            today(keep, "room", &[], now),
            "Today: 1 helper, 1 Unknown model."
        );
    }
}

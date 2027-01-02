use super::*;
use crate::{
    bridge::{
        sanitize,
        schema::{Config, Gate},
    },
    transcript,
};
use std::collections::BTreeSet;

#[cfg(feature = "rune-native")]
#[path = "receipt.rs"]
pub(crate) mod receipt;

pub(crate) fn clean(raw: &str) -> String {
    clean_value(raw).unwrap_or_else(|| "Details withheld".into())
}

pub(crate) fn clean_value(raw: &str) -> Option<String> {
    sanitize::sanitize_body(raw, false)
        .ok()
        .map(|(s, _)| {
            item::truncate_utf8(&s.split_whitespace().collect::<Vec<_>>().join(" "), 240).to_owned()
        })
        .filter(|s| !s.is_empty())
}

pub(crate) fn percent_left(message: &str) -> Option<f64> {
    let (prefix, suffix) = message.split_once('%')?;
    let pct: f64 = prefix.split_whitespace().last()?.parse().ok()?;
    if !(0.0..=100.0).contains(&pct) {
        return None;
    }
    if suffix.starts_with(" left") {
        Some(pct)
    } else if suffix.starts_with(" of 7d window used") || suffix.starts_with(" used") {
        Some(100.0 - pct)
    } else {
        None
    }
}

pub(super) struct Quotas {
    pub summary: String,
    pub available: BTreeMap<String, bool>,
    pub left: BTreeMap<String, f64>,
    pub headroom: BTreeMap<String, f64>,
    pub resets: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub(super) struct QuotaReading {
    pub weekly_left_pct: Option<f64>,
    pub weekly_floor_pct: f64,
    pub five_hour_left_pct: Option<f64>,
}

pub(super) fn quota_group(provider: Provider, model: Option<&str>) -> &'static str {
    match provider {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Pi => "Pi",
        Provider::Agy => model
            .and_then(super::super::budget::agy_group)
            .unwrap_or(gates::AGY_GEMINI),
    }
}

pub(in crate::bridge) fn agy_group_from_label(label_text: &str) -> Option<&'static str> {
    if let Some(group) = super::super::budget::agy_group(label_text) {
        return Some(group);
    }
    let low = label_text.to_ascii_lowercase();
    if low.contains("claude")
        || low.contains("opus")
        || low.contains("sonnet")
        || low.contains("haiku")
        || low.contains("fable")
        || low.contains("gpt")
        || low.contains("astra")
        || low.contains("sol")
    {
        Some(gates::AGY_CLAUDE_GPT)
    } else {
        None
    }
}

/// The meter a worker on `lane` draws on: the API credit for a `billing = "api"` lane, else the
/// provider's own group.
pub(in crate::bridge) fn quota_group_for_lane(
    lane: &crate::bridge::schema::Lane,
    provider: Provider,
    model: Option<&str>,
) -> &'static str {
    if crate::bridge::api_lane::is_api(lane) {
        crate::bridge::capacity::API_GROUP
    } else {
        quota_group(provider, model)
    }
}

/// The reading a worker on `lane` is held to. A `billing = "api"` lane reads the credit gate (the
/// credit on record, less the ledger and running caps, as a percent of that credit), never the
/// plan meter: with no credit on record its reading is unknown.
pub(super) fn reading_for_lane(
    cfg: Option<&Config>,
    keep: &Path,
    lane: &crate::bridge::schema::Lane,
    provider: Provider,
    model: Option<&str>,
    now: f64,
) -> QuotaReading {
    let dir = crate::bridge::api_ledger::dir();
    reading_for_lane_in(cfg, keep, lane, provider, model, dir.as_deref(), now)
}

pub(super) fn reading_for_lane_in(
    cfg: Option<&Config>,
    keep: &Path,
    lane: &crate::bridge::schema::Lane,
    provider: Provider,
    model: Option<&str>,
    api_dir: Option<&Path>,
    now: f64,
) -> QuotaReading {
    if quota_group_for_lane(lane, provider, model) != crate::bridge::capacity::API_GROUP {
        return reading_for_model(cfg, keep, provider, model, now);
    }
    let read = api_dir
        .and_then(|dir| crate::bridge::capacity::api_percent_in(cfg.map(|c| &c.gates), dir, now));
    QuotaReading {
        weekly_left_pct: read.map(|(left, _)| left),
        weekly_floor_pct: read.map_or(0., |(_, floor)| floor),
        five_hour_left_pct: None,
    }
}

fn weekly_limits(cfg: Option<&Config>, group: &str) -> (f64, u64) {
    cfg.and_then(|c| {
        c.gates.values().find_map(|g| match g {
            Gate::Reading {
                group: grp,
                window,
                min_left_pct,
                max_age_secs,
            } if grp == group && window == "weekly" => Some((*min_left_pct, *max_age_secs)),
            _ => None,
        })
    })
    .unwrap_or_else(|| {
        let default_floor = if group == gates::AGY_GEMINI {
            15.0
        } else {
            10.0
        };
        (default_floor, 3_600)
    })
}

pub(in crate::bridge) fn cached_codex_weekly(
    cfg: Option<&Config>,
    keep: &Path,
    now: f64,
) -> Option<f64> {
    let (_, max_age) = weekly_limits(cfg, "Codex");
    crate::bridge::capacity::codex_weekly_left(keep, max_age, now)
}

pub(super) fn reading_for_model(
    cfg: Option<&Config>,
    keep: &Path,
    provider: Provider,
    model: Option<&str>,
    now: f64,
) -> QuotaReading {
    let group = quota_group(provider, model);
    let (floor, max_age) = weekly_limits(cfg, group);
    let weekly = gates::local_reading(keep, group, "weekly", max_age, now)
        .filter(|r| r.resets.is_none_or(|reset| reset > now));
    let five_hour_left_pct = if group == "Claude" {
        crate::companion::forecast::last_of(
            &keep.join(crate::companion::forecast::FILE),
            "five_hour",
        )
        .and_then(|s| gates::checked_reading(now, max_age, s.at, 100.0 - s.used, Some(s.resets)))
        .filter(|r| r.resets.is_none_or(|reset| reset > now))
        .map(|r| r.left)
    } else {
        gates::local_reading(keep, group, "5h", max_age, now)
            .filter(|r| r.resets.is_none_or(|reset| reset > now))
            .map(|r| r.left)
    };
    QuotaReading {
        weekly_left_pct: weekly.map(|r| r.left),
        weekly_floor_pct: floor,
        five_hour_left_pct,
    }
}

fn command_floor(provider: Provider, argv: &[String]) -> Option<f64> {
    match (provider, Path::new(argv.first()?).file_name()?.to_str()?) {
        (Provider::Codex, "codex-job.sh") if argv.get(1).is_some_and(|s| s == "usage") => {
            let ceiling = std::env::var("CODEX_USAGE_CEILING").unwrap_or_else(|_| "90".into());
            let ceiling: f64 = ceiling.parse().ok()?;
            (0.0..=100.0).contains(&ceiling).then_some(100. - ceiling)
        }
        (Provider::Claude, "claude-usage.sh") => {
            let cap: f64 = argv.windows(2).find(|args| args[0] == "--cap")?[1]
                .parse()
                .ok()?;
            (0.0..=100.0).contains(&cap).then_some(100. - cap)
        }
        _ => None,
    }
}

pub(crate) fn command_reset(message: &str) -> Option<String> {
    let (_, reset) = message.split_once("; resets ")?;
    let reset = reset.split(';').next()?.trim();
    (reset != "?" && !reset.is_empty()).then(|| item::truncate_utf8(&clean(reset), 36).to_owned())
}

pub(super) fn quotas(
    cfg: &Config,
    keep: &Path,
    taker: Option<Provider>,
    labels: &BTreeMap<String, String>,
    lead_gone: bool,
) -> Result<Quotas> {
    quotas_with(
        cfg,
        keep,
        taker,
        labels,
        store::now_secs(),
        lead_gone,
        false,
    )
}

/// The meters for the daemon's check of each room's lead, once a minute. It may reuse what a gate
/// command said (see [`shared_answer`]).
pub(super) fn quotas_at(
    cfg: &Config,
    keep: &Path,
    taker: Option<Provider>,
    labels: &BTreeMap<String, String>,
    now: f64,
) -> Result<Quotas> {
    quotas_with(cfg, keep, taker, labels, now, false, true)
}

/// How long the daemon's lead check reuses what a gate command said.
const ANSWER_SECS: f64 = 300.;

/// A gate command's last answer and when it was asked, by keep folder and gate.
type Answers = BTreeMap<(PathBuf, String), (f64, gates::Reading)>;

/// What the gate command `name` says, asked at most once in [`ANSWER_SECS`] for all rooms: its
/// meter belongs to the account, not to a room. Asked for each room at each check, the daemon ran
/// the command about 5,000 times a day with five rooms. An answer without a percentage serves the
/// rooms of one check only, so an unread meter is asked again at the next. A take or a launch
/// always asks afresh.
fn shared_answer(cfg: &Config, keep: &Path, name: &str, now: f64) -> Result<gates::Reading> {
    static ANSWERS: std::sync::Mutex<Answers> = std::sync::Mutex::new(BTreeMap::new());
    let answers = || {
        ANSWERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let key = (keep.to_path_buf(), serde_json::to_string(&cfg.gates[name])?);
    let last = answers().get(&key).cloned();
    if let Some((at, reading)) = last {
        let good_for = match percent_left(&reading.message) {
            Some(_) => ANSWER_SECS,
            None => 1.,
        };
        if (0.0..good_for).contains(&(now - at)) {
            return Ok(reading);
        }
    }
    // Asked with the map unlocked: the command can take seconds.
    let reading = fresh_answer(cfg, keep, name)?;
    answers().insert(key, (now, reading.clone()));
    Ok(reading)
}

fn fresh_answer(cfg: &Config, keep: &Path, name: &str) -> Result<gates::Reading> {
    gates::readings(cfg, keep, &[name.to_owned()], "lead handoff", "now")?
        .pop()
        .context("the gate command gave no reading")
}

/// `lead_gone`: the old lead is gone or absent, so an unknown meter does not refuse the take
/// (NEWSESSION1). A known reading under the floor still does. `reuse`: a gate command's recent
/// answer will do.
fn quotas_with(
    cfg: &Config,
    keep: &Path,
    taker: Option<Provider>,
    labels: &BTreeMap<String, String>,
    now: f64,
    lead_gone: bool,
    reuse: bool,
) -> Result<Quotas> {
    let mut rows = Vec::new();
    let mut available = BTreeMap::new();
    let mut percentages = BTreeMap::new();
    let mut headroom = BTreeMap::new();
    let mut resets = BTreeMap::new();
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let display = labels
            .get(provider.as_str())
            .cloned()
            .unwrap_or_else(|| label(provider, None));
        let agy_group = labels
            .get("agy")
            .and_then(|l| agy_group_from_label(l))
            .unwrap_or(gates::AGY_GEMINI);
        let mut names = BTreeSet::new();
        for (key, gate) in &cfg.gates {
            let applies = match gate {
                Gate::Reading { group, window, .. } => {
                    window == "weekly"
                        && match provider {
                            Provider::Claude => group == "Claude",
                            Provider::Codex => group == "Codex",
                            Provider::Pi => false,
                            Provider::Agy => group == agy_group,
                        }
                }
                Gate::Command { .. } => cfg.lanes.values().any(|l| {
                    let matches_provider = matches!(
                        (&l.provider, provider),
                        (super::super::schema::Provider::Codex, Provider::Codex)
                            | (super::super::schema::Provider::Claude, Provider::Claude)
                            | (super::super::schema::Provider::Agy, Provider::Agy)
                    );
                    matches_provider && l.gates.contains(key)
                }),
                _ => false,
            };
            if applies {
                names.insert(key.clone());
            }
        }
        let mut tightest: Option<(f64, Option<String>)> = None;
        let mut margin = None::<f64>;
        let mut allowed = true;
        let mut missing = false;
        let mut known_low = false;
        for name in names {
            let (left, reset, floor, blocked) = match &cfg.gates[&name] {
                Gate::Reading {
                    group,
                    window,
                    min_left_pct,
                    max_age_secs,
                } => {
                    let reading = gates::local_reading(keep, group, window, *max_age_secs, now)
                        .filter(|reading| reading.resets.is_none_or(|reset| reset > now));
                    let reset = reading
                        .as_ref()
                        .and_then(|reading| reading.resets)
                        .and_then(|at| chrono::DateTime::from_timestamp(at as i64, 0))
                        .map(|at| {
                            at.with_timezone(&chrono::Local)
                                .format("%a %b %d %H:%M %Z")
                                .to_string()
                        });
                    let left = reading.map(|reading| reading.left);
                    (
                        left,
                        reset,
                        Some(*min_left_pct),
                        left.is_none_or(|pct| pct <= *min_left_pct),
                    )
                }
                Gate::Command {
                    argv, min_left_pct, ..
                } => {
                    let reading = if reuse {
                        shared_answer(cfg, keep, &name, now)?
                    } else {
                        fresh_answer(cfg, keep, &name)?
                    };
                    let left = percent_left(&reading.message);
                    let floor = min_left_pct.or_else(|| command_floor(provider, argv));
                    (
                        left,
                        command_reset(&reading.message),
                        floor,
                        reading.blocked,
                    )
                }
                Gate::BuilderFree { .. } | Gate::Credit { .. } => continue,
            };
            allowed &= !blocked;
            // A refusal the meter actually read, as opposed to a meter nobody could read.
            known_low |= blocked && left.is_some();
            if let Some(left) = left {
                if tightest.as_ref().is_none_or(|(pct, _)| left < *pct) {
                    tightest = Some((left, reset));
                }
                if let Some(floor) = floor {
                    margin = Some(margin.map_or(left - floor, |m| m.min(left - floor)));
                    allowed &= left > floor;
                    known_low |= left <= floor;
                }
            } else if floor.is_some() {
                missing = true;
            }
        }
        let (left, reset) = tightest.unzip();
        let allowed = allowed && left.is_some() && !missing;
        let amount = left
            .map(|v| format!("{v:.1}% left"))
            .unwrap_or_else(|| "weekly quota unknown".into());
        ensure!(
            Some(provider) != taker || allowed || (lead_gone && !known_low),
            "{display} cannot take the lead. {amount}. Check the weekly gate."
        );
        if let Some(left) = left {
            let lane = provider.as_str().to_owned();
            available.insert(lane.clone(), allowed);
            if !missing {
                percentages.insert(lane.clone(), left);
                if let Some(margin) = margin {
                    headroom.insert(lane.clone(), margin);
                }
                if let Some(reset) = reset.flatten() {
                    resets.insert(lane, reset);
                }
            }
        }
        // Keep the conservative assignment advice in the handoff report.
        let duty =
            if provider == Provider::Claude && (!allowed || left.is_some_and(|pct| pct <= 20.)) {
                " (review or retrieval only)"
            } else if !allowed {
                " (unavailable for assignment)"
            } else {
                ""
            };
        rows.push(format!("{display} {amount}{duty}"));
    }
    Ok(Quotas {
        summary: rows.join(", "),
        available,
        left: percentages,
        headroom,
        resets,
    })
}

#[derive(Default)]
struct History {
    asks: Vec<String>,
    rules: Vec<String>,
    last: Option<String>,
}

fn history(keep: &Path, projects: &Path, old: &Origin) -> History {
    if !crate::companion::paths::valid_id(&old.session) {
        return History::default();
    }
    let sid = transcript_id(old);
    let crate::mcp::tools::ConversationLookup::Found(path, _) =
        transcript::resolve_session_id(projects, keep.parent(), &sid, None)
    else {
        return History::default();
    };
    let parsed = transcript::worktree_history(&path, Path::new(&old.worktree));
    parsed
        .map(|p| {
            let (asks, rules) = transcript::query::handoff_owner_quotes(&p);
            let last = p
                .entries
                .iter()
                .rev()
                .find(|entry| {
                    entry.role == transcript::Role::Assistant
                        && !entry.is_sidechain
                        && !entry.text.trim().is_empty()
                })
                .map(|entry| clean(&entry.text));
            History { asks, rules, last }
        })
        .unwrap_or_default()
}

fn transcript_id(old: &Origin) -> String {
    match old.provider {
        Provider::Claude => old.session.clone(),
        provider => format!("{}:{}", provider.as_str(), old.session),
    }
}

pub(super) fn threads(db: &BridgeStore, old: &Origin, runs: &[&Run]) -> Result<String> {
    let mut lines = Vec::new();
    for run in runs {
        if run.state == "waiting on lead" {
            lines.push(format!("{} is waiting on the lead", clean(&run.label)));
        }
        let asks: Vec<(String, Option<i64>)> = db.with_conn(|c| {
            let mut stmt = c.prepare("SELECT a.summary,json_extract(i.data,'$.question') FROM bridge_run_items a
                LEFT JOIN bridge_items i ON a.item=i.id WHERE a.run=? AND a.kind='ask'
                AND NOT EXISTS (SELECT 1 FROM bridge_run_questions q WHERE q.item=a.item AND q.answered_at IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM bridge_items b WHERE b.kind='answer' AND b.caused_by=a.item)
                ORDER BY a.seq DESC LIMIT 12")?;
            let rows = stmt.query_map([&run.id], |r| Ok((r.get(0)?,r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        for (ask, number) in asks {
            if number.is_some_and(|n| {
                run.directory
                    .join(format!("inbox/{n:03}-answer.md"))
                    .is_file()
            }) {
                continue;
            }
            lines.push(format!("{} asks: {}", clean(&run.label), clean(&ask)));
        }
    }
    let duties: Vec<String> = db.with_conn(|c| {
        let mut stmt = c.prepare("SELECT running_tool FROM bridge_turns WHERE session=? AND ended_at IS NULL AND running_tool IS NOT NULL ORDER BY updated_at DESC LIMIT 3")?;
        let rows = stmt.query_map([&old.session], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    for duty in duties {
        lines.push(format!("Lead was running {}", clean(&duty)));
    }
    if lines.is_empty() {
        return Ok("No open threads recorded.".into());
    }
    Ok(item::truncate_utf8(&lines.join("\n"), 2048).to_owned())
}

pub(crate) enum Trigger<'a> {
    TakeLead {
        notice: &'a str,
        weekly: &'a str,
        provider: Provider,
    },
    #[allow(dead_code)] // Called by the compact hooks in the next round.
    Compact,
}

/// Build one fresh room report. The take and compact hooks use the same
/// quoted owner history and resolve mutable facts from their source records.
pub(crate) fn render(
    trigger: Trigger<'_>,
    room: &str,
    keep: &Path,
    projects: &Path,
) -> Result<String> {
    ensure!(scope::is_enabled(keep), "The bridge is disabled.");
    let db = BridgeStore::open(&store::default_path(keep))?;
    let all = run_state::list(keep)?;
    let runs: Vec<_> = all
        .iter()
        .filter(|r| r.room == room && in_progress(r))
        .collect();
    let state = match record(keep, room)? {
        Some(state) => Some(state),
        None => legacy(&all, room)?,
    };
    let old = state.as_ref().map(|s| &s.lead);
    let mut sources = "Read current runs with bridge ps and current commits with git log -1 --oneline in the worktree.".to_owned();
    if let Some(old) = old {
        sources.push_str(&format!(" Read the lead transcript with csr_transcript(session={}, view=\"yourasks\") or view=\"receipt\".", serde_json::to_string(&transcript_id(old))?));
    }
    let (heading, quota, provider) = match trigger {
        Trigger::TakeLead {
            notice,
            weekly,
            provider,
        } => (notice.to_owned(), weekly.to_owned(), provider),
        Trigger::Compact => {
            let state = state.as_ref().context("No lead recorded in this room.")?;
            let root = config::repo_root(Path::new(&state.lead.worktree))?;
            let cfg = config::load(keep, &root)?.config;
            (
                "Room handoff after compaction".into(),
                quotas(&cfg, keep, None, &state.labels, false)?.summary,
                state.lead.provider,
            )
        }
    };
    let mut lines = vec![heading, format!("Weekly gates: {quota}"), sources];
    lines.extend(crate::bridge::capacity::read(None, keep, store::now_secs()).words());
    if provider == Provider::Agy {
        lines.push("AGY lead duties in default review mode require owner approval for verify, recipe install-csr-engine, steer, answer, grant and stop. Command rules match the executable and arguments, for example command(csr-engine companion bridge verify). Use the actual executable path and the specific duty arguments. AGY may also ask for unsandboxed execution.".into());
    }
    lines.push("Owner's newest asks (quoted history):".into());
    let mut lead_history = old.map(|o| history(keep, projects, o)).unwrap_or_default();
    if let Some(state) = &state {
        for sid in state.previous.iter().rev().take(3) {
            if sid == &state.lead.session {
                continue;
            }
            let Some(source) = db.session_by_id(sid)? else {
                continue;
            };
            let prev = Origin {
                provider: source.provider,
                session: source.session,
                worktree: state.lead.worktree.clone(),
            };
            let older = history(keep, projects, &prev);
            for rule in older.rules {
                if lead_history.rules.len() < 4 && !lead_history.rules.contains(&rule) {
                    lead_history.rules.push(rule);
                }
            }
            if lead_history.asks.is_empty() {
                lead_history.asks = older.asks;
            }
        }
    }
    let history = lead_history;
    if history.asks.is_empty() {
        lines.push("No owner ask available in the lead transcript.".into());
    }
    lines.extend(history.asks.iter().map(|ask| format!("“{}”", clean(ask))));
    if !history.rules.is_empty() {
        lines.push("Owner's standing rules (quoted history):".into());
        lines.extend(
            history
                .rules
                .iter()
                .map(|rule| format!("“{}”", clean(rule))),
        );
    }
    lines.push(format!("Live runs: {}", runs.len()));
    for r in runs.iter().take(12) {
        let next = match r.state.as_str() {
            "waiting on lead" => "answer the worker",
            "starting" => "worker enrollment",
            "denied" => "review the denial",
            _ => "next worker note",
        };
        lines.push(format!(
            "{} — {} · worker · {}. Next: {next}",
            clean(&r.label),
            label(r.provider, Some(&r.model)),
            clean(&r.state)
        ));
    }
    if runs.len() > 12 {
        lines.push(format!("{} more runs in bridge ps", runs.len() - 12));
    }
    if let Some(old) = old {
        lines.push(format!("Open threads:\n{}", threads(&db, old, &runs)?));
        if let Some(state) = state.as_ref() {
            if !state.closing_note.is_empty() {
                lines.push(format!("Closing note:\n{}", state.closing_note));
            } else {
                lines.extend(state.duties.values().map(|duty| clean(duty)));
                if let Some(last) = history.last {
                    lines.push(format!("Lead's last update: {last}"));
                }
            }
        }
    }
    let (scrubbed, _) = sanitize::sanitize_body(&lines.join("\n"), false)?;
    Ok(format!(
        "{}\n[[CSR:BRIDGE]]",
        item::truncate_utf8(&scrubbed, 8176)
    ))
}

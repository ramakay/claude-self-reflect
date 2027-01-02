//! The Antigravity CLI's (`agy`) plan quota, for the pane's limit bars beside Claude's and Codex's.
//!
//! `agy usage --json` prints the account's quota groups (Gemini models, Claude and GPT models),
//! each with a weekly and a five-hour bucket that says what fraction is left and when it resets;
//! `agy -p /credits` prints the AI credit balance. Each call takes about 3 s and goes to the
//! network. The frame reads `<keep>/agy-usage.json`. The daemon refreshes it and records quota
//! history. A pane can also refresh it in the background. The daemon and panes share a stamp so
//! only one reader asks at a time.
//!
//! The reading only runs when a person has used agy in this home (`agy_login::used`) and an `agy`
//! binary is found (`CSR_AGY_BIN`, then `PATH`, then `~/.local/bin/agy`). `agy_login` asks, so
//! that a signed-out agy opens no browser, and holds the next question back after a refusal.
//! `CSR_NO_AGY=1` turns it off. A reading older than `SHOWN_FOR` is not drawn: unknown is not
//! zero.
use super::contract::Limit;
use super::paths::Paths;
use super::{agy_login, forecast, private};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

pub const FILE: &str = "agy-usage.json";
const HISTORY: &str = "agy-usage-history.jsonl";
const STAMP: &str = "agy-usage.asking";
const LOG: &str = "agy-usage.log";
/// Seconds between readings.
const REFRESH: f64 = 300.;
/// A reading older than this is not drawn.
const SHOWN_FOR: f64 = 3600.;
/// A stamp older than this was left by a reader that died; it is taken over.
const STAMP_STALE: f64 = 120.;
const TIMEOUT: Duration = Duration::from_secs(30);

/// `limits` (the account's Claude windows) with the newest agy reading under `"agy"`, when there
/// is one fresh enough to draw. Asks agy again, off the frame, when the reading is due and `ask`
/// (a pane that keeps nothing, an export, only reads).
pub fn with(limits: Value, paths: &Paths, now: f64, ask: bool) -> Value {
    with_meter(limits, paths, now, ask, false)
}

pub(super) fn with_meter(
    mut limits: Value,
    paths: &Paths,
    now: f64,
    ask: bool,
    retain_old: bool,
) -> Value {
    if !enabled() {
        return limits;
    }
    let file = paths.keep.join(FILE);
    let kept = super::paths::read_json(&file);
    let at = kept["at"].as_f64();
    if ask && due(at, now) {
        ask_later(paths, now);
    }
    let age = at
        .filter(|_| kept["groups"].is_array())
        .map(|at| now - at)
        .filter(|age| *age >= -60.);
    let (key, shown) = if age.is_some_and(|age| age < SHOWN_FOR) {
        ("agy", kept)
    } else if let Some(why) =
        agy_login::words(&paths.keep).filter(|_| binary(&paths.home).is_some())
    {
        // An old reading says less than why there is no new one.
        ("agy_login", json!(why))
    } else if age.is_some() && retain_old {
        ("agy_bridge", kept)
    } else {
        return limits;
    };
    if !limits.is_object() {
        limits = json!({});
    }
    limits[key] = shown;
    limits
}

/// The agy binary to run, if a person has used agy in this home and the binary is found.
pub(super) fn binary(home: &Path) -> Option<PathBuf> {
    if !agy_login::used(home) {
        return None;
    }
    if let Some(bin) = std::env::var_os("CSR_AGY_BIN").filter(|b| !b.is_empty()) {
        return Some(bin.into());
    }
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    on_path
        .into_iter()
        .chain([home.join(".local/bin")])
        .map(|d| d.join("agy"))
        .find(|p| p.is_file())
}

pub(crate) fn enabled() -> bool {
    std::env::var_os("CSR_NO_AGY").is_none_or(|v| v.is_empty() || v == "0")
}

fn due(at: Option<f64>, now: f64) -> bool {
    at.is_none_or(|at| now - at >= REFRESH || now < at)
}

pub(crate) fn spawn_for_daemon(
    data_dir: &Path,
    shutdown: &Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    let paths = Paths {
        keep: data_dir.join("csr-companion"),
        ..Paths::from_env()
    };
    let shutdown = Arc::clone(shutdown);
    tokio::spawn(async move {
        while !shutdown.load(Ordering::SeqCst) {
            if enabled() && !cfg!(test) {
                let now = now_secs();
                let at = super::paths::read_json(&paths.keep.join(FILE))["at"].as_f64();
                if due(at, now) {
                    if let Some(refresh) = claim_refresh(&paths, now) {
                        let _ = tokio::task::spawn_blocking(refresh).await;
                    }
                }
            }
            for _ in 0..30 {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    })
}

/// Starts one detached reading when the pane needs a fresh meter.
fn ask_later(paths: &Paths, now: f64) {
    if !cfg!(test) {
        if let Some(refresh) = claim_refresh(paths, now) {
            std::thread::spawn(refresh);
        }
    }
}

fn claim_refresh(paths: &Paths, now: f64) -> Option<impl FnOnce() + use<>> {
    claim_refresh_with(paths, binary(&paths.home)?, now)
}

pub(super) fn claim_refresh_with(
    paths: &Paths,
    bin: PathBuf,
    now: f64,
) -> Option<impl FnOnce() + use<>> {
    if agy_login::waits(paths, now) {
        return None;
    }
    private::ensure_dir(&paths.keep, &paths.keep).ok()?;
    let stamp = paths.keep.join(STAMP);
    if !claim(&stamp, now) {
        return None;
    }
    let paths = paths.clone();
    Some(move || {
        // Another reader may have had its answer before we claimed the stamp.
        let at = super::paths::read_json(&paths.keep.join(FILE))["at"].as_f64();
        let now = now_secs();
        if due(at, now) && !agy_login::waits(&paths, now) {
            match read_agy(&bin, &paths.keep) {
                Ok(reading) => {
                    persist(&paths.keep, &reading);
                    agy_login::forget(&paths.keep);
                }
                Err(trouble) => agy_login::remember(&paths, trouble, now_secs()),
            }
        }
        let _ = std::fs::remove_file(stamp);
    })
}

fn persist(keep: &Path, reading: &Value) {
    let figures = quota_figures(reading);
    if figures.is_empty() {
        return;
    }
    let line = reading.to_string();
    if let Err(e) = private::write_atomic(&keep.join(FILE), &line, keep) {
        tracing::warn!("writing agy quota snapshot: {e}");
    }
    let history = keep.join(HISTORY);
    let at = reading["at"].as_f64().unwrap_or_default();
    if let Some(last) = last_reading(&history) {
        let prior = quota_figures(&last);
        let same = prior.len() == figures.len()
            && figures.iter().all(|(key, &(left, resets))| {
                prior.get(key).is_some_and(|&(old_left, old_resets)| {
                    old_left == left
                        && match (resets, old_resets) {
                            (Some(a), Some(b)) => (a - b).abs() < forecast::SAME_WINDOW,
                            _ => resets == old_resets,
                        }
                })
            });
        if !forecast::should_record(at, last["at"].as_f64().unwrap_or_default(), same) {
            return;
        }
    }
    if let Err(e) = private::append(&history, &format!("{line}\n"), keep) {
        tracing::warn!("writing agy quota history: {e}");
    }
}

fn quota_figures(reading: &Value) -> BTreeMap<(&str, &str), (f64, Option<f64>)> {
    super::array(&reading["groups"])
        .iter()
        .filter_map(|group| Some((group["name"].as_str()?, super::array(&group["buckets"]))))
        .flat_map(|(group, buckets)| {
            buckets.iter().filter_map(move |b| {
                Some((
                    (group, b["window"].as_str()?),
                    (b["left"].as_f64()?, b["resets"].as_f64()),
                ))
            })
        })
        .collect()
}

fn last_reading(path: &Path) -> Option<Value> {
    let mut file = std::fs::File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(16 * 1024);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    bytes.rsplit(|&byte| byte == b'\n').find_map(|line| {
        serde_json::from_slice::<Value>(line)
            .ok()
            .filter(|row| row["at"].as_f64().is_some() && row["groups"].is_array())
    })
}

/// Takes the stamp file, or a stale one; false while another reader holds a fresh one.
pub(super) fn claim(stamp: &Path, now: f64) -> bool {
    let open = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stamp)
    };
    if open().is_ok() {
        return true;
    }
    let age = std::fs::metadata(stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(f64::MAX, |d| now - d.as_secs_f64());
    age > STAMP_STALE && std::fs::remove_file(stamp).is_ok() && open().is_ok()
}

fn read_agy(bin: &Path, keep: &Path) -> Result<Value, agy_login::Trouble> {
    let at = now_secs();
    let (usage, credits) = agy_login::quota(bin, keep, &keep.join(LOG), TIMEOUT)?;
    let reading = reading(&usage, credits.as_ref(), at);
    if quota_figures(&reading).is_empty() {
        return Err(agy_login::Trouble::Failed);
    }
    Ok(reading)
}

pub(super) fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0., |d| d.as_secs_f64())
}

/// The kept reading: each group's buckets as `{window, left, resets}` (`left` a fraction,
/// `resets` an epoch second or null when agy gives none), and the AI credit balance.
pub fn reading(usage: &Value, credits: Option<&Value>, at: f64) -> Value {
    let groups: Vec<Value> = super::array(&usage["groups"])
        .iter()
        .map(|g| {
            let buckets: Vec<Value> = super::array(&g["buckets"])
                .iter()
                .filter_map(|b| {
                    let left = b["remaining_fraction"].as_f64()?;
                    let resets = b["reset_time"]
                        .as_str()
                        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                        .map(|t| t.timestamp() as f64)
                        .filter(|t| *t > 0.);
                    Some(json!({
                        "window": super::string(&b["window"]),
                        "left": left.clamp(0., 1.),
                        "resets": resets,
                    }))
                })
                .collect();
            // "Models within this group: A, B, C": the group's models share its limits.
            let models: Vec<&str> = super::string(&g["description"])
                .split_once(':')
                .map_or("", |(_, list)| list)
                .split(',')
                .map(str::trim)
                .filter(|m| !m.is_empty() && !m.starts_with("Orchestrator"))
                .collect();
            json!({"name": super::string(&g["name"]), "buckets": buckets, "models": models})
        })
        .collect();
    json!({
        "at": at,
        "groups": groups,
        "credits": credits.and_then(|c| c["remaining_credits"].as_f64()),
    })
}

/// The columns the limits chart draws for a reading: each group's 5 Hour and Weekly windows, an
/// unused group too (at 0, so the chart shows every quota the plan has). A bucket whose reset
/// has passed has refilled since the reading: it reads as full. The group's one line under the
/// chart rides on its tightest window and names the models that share the group's limits.
pub fn limits(agy: &Value, now: f64) -> Vec<Limit> {
    let observed_at = agy["at"].as_f64().filter(|t| *t > 0.);
    let credit = agy["credits"]
        .as_f64()
        .filter(|n| *n > 0.)
        .map(|n| format!(" · {n:.0} AI credits"))
        .unwrap_or_default();
    let mut out = vec![];
    for g in super::array(&agy["groups"]) {
        let group = match super::string(&g["name"]) {
            "Gemini Models" => "Gemini",
            "Claude and GPT models" => "Claude/GPT",
            other => other,
        };
        let buckets = super::array(&g["buckets"]);
        let mut cols: Vec<(Limit, Option<f64>)> = vec![];
        for (window, label, code) in [("5h", "5 Hour", "5H"), ("weekly", "Weekly", "7D")] {
            let Some(b) = buckets.iter().find(|b| b["window"] == window) else {
                continue;
            };
            let resets = b["resets"].as_f64();
            let left = match resets {
                Some(r) if r <= now => 1.,
                _ => b["left"].as_f64().unwrap_or(1.),
            };
            let used = ((1. - left) * 100.).clamp(0., 100.);
            let limit = Limit {
                code: format!("AGY-{}-{code}", group.to_uppercase()),
                name: format!("agy {group} {code}"),
                used,
                sev: super::contract::sev_for(used),
                group: format!("agy {group}"),
                label: label.into(),
                at: observed_at,
                ..Limit::default()
            };
            cols.push((limit, resets.filter(|r| *r > now)));
        }
        let models = super::array(&g["models"])
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let models = if models.is_empty() {
            models
        } else {
            format!(" · {models}")
        };
        let Some(tight) =
            (0..cols.len()).max_by(|a, b| cols[*a].0.used.total_cmp(&cols[*b].0.used))
        else {
            continue;
        };
        let (limit, resets) = &mut cols[tight];
        limit.line = if limit.used <= 0. && resets.is_none() {
            format!("agy {group} · unused{credit}{models}")
        } else {
            let reset = resets
                .map(|r| format!(" · resets in {}", super::forecast::until(r - now)))
                .unwrap_or_default();
            format!(
                "agy {group} · {}% left in {}{reset}{credit}{models}",
                (100. - limit.used).round() as i64,
                limit.label
            )
        };
        out.extend(cols.into_iter().map(|(l, _)| l));
    }
    out
}

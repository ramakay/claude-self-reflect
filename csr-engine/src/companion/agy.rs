//! The Antigravity CLI's (`agy`) plan quota, for the pane's limit bars beside Claude's and Codex's.
//!
//! `agy -p /usage --output-format json` prints the account's quota groups (Gemini models, Claude
//! and GPT models), each with a weekly and a five-hour bucket that says what fraction is left and
//! when it resets; `agy -p /credits` prints the AI credit balance. Each call takes about 3 s and
//! goes to the network. The frame reads `<keep>/agy-usage.json`. The daemon refreshes it and
//! records quota history. A pane can also refresh it in the background. The daemon and panes
//! share a stamp so only one reader asks at a time.
//!
//! The reading only runs when `<home>/.gemini/antigravity-cli` exists and an `agy` binary is found
//! (`CSR_AGY_BIN`, then `PATH`, then `~/.local/bin/agy`): a home with no Antigravity login never
//! starts it. `CSR_NO_AGY=1` turns it off. A reading older than `SHOWN_FOR` is not drawn: unknown
//! is not zero.
use super::contract::Limit;
use super::paths::Paths;
use super::{forecast, private};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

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
    if at.is_some_and(|at| now >= at - 60. && (retain_old || now - at < SHOWN_FOR))
        && kept["groups"].is_array()
    {
        if !limits.is_object() {
            limits = json!({});
        }
        if at.is_some_and(|at| now - at < SHOWN_FOR) {
            limits["agy"] = kept;
        } else {
            limits["agy_bridge"] = kept;
        }
    }
    limits
}

/// The agy binary to run, if this home has an Antigravity login and the binary is found.
pub(super) fn binary(home: &Path) -> Option<PathBuf> {
    if !home.join(".gemini/antigravity-cli").is_dir() {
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
    let bin = binary(&paths.home)?;
    private::ensure_dir(&paths.keep, &paths.keep).ok()?;
    let stamp = paths.keep.join(STAMP);
    if !claim(&stamp, now) {
        return None;
    }
    let keep = paths.keep.clone();
    Some(move || {
        // Another reader may have refreshed the snapshot before we claimed the stamp.
        let at = super::paths::read_json(&keep.join(FILE))["at"].as_f64();
        let now = now_secs();
        if due(at, now) {
            if let Some(reading) = read_agy(&bin, &keep) {
                persist(&keep, &reading);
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

/// One `agy -p <command> --output-format json` run's `command.data`, or nothing on any failure.
fn run(bin: &Path, keep: &Path, command: &str) -> Option<Value> {
    let mut child = Command::new(bin)
        .args(["-p", command, "--output-format", "json", "--log-file"])
        .arg(keep.join(LOG))
        .current_dir(keep)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut out, &mut text).ok()?;
        Some(text)
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let text = reader.join().ok()??;
    let reply: Value = serde_json::from_str(&text).ok()?;
    (reply["status"] == "SUCCESS").then(|| reply["command"]["data"].clone())
}

fn read_agy(bin: &Path, keep: &Path) -> Option<Value> {
    let usage = run(bin, keep, "/usage")?;
    let at = now_secs();
    let credits = run(bin, keep, "/credits");
    Some(reading(&usage, credits.as_ref(), at))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-25 23:20Z: before both Gemini resets in `usage()`.
    const NOW: f64 = 1_795_650_000.;

    fn usage() -> Value {
        json!({"groups": [
            {"name": "Gemini Models",
             "description": "Models within this group: Gemini 4 Neon, Orchestrator (Neon), Gemini 3.8 Flash",
             "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.8484677,
                 "reset_time": "2026-11-30T20:05:37Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 1,
                 "reset_time": "2026-11-26T07:31:49Z"}]},
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1,
                 "reset_time": "1970-01-01T00:00:00Z"},
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1,
                 "reset_time": "1970-01-01T00:00:00Z"}]}]})
    }

    #[test]
    fn the_reading_keeps_each_bucket_and_drops_the_1970_reset() {
        let r = reading(&usage(), Some(&json!({"remaining_credits": 0})), NOW);
        assert_eq!(r["at"], NOW);
        assert_eq!(r["groups"][0]["buckets"][0]["window"], "weekly");
        assert!(r["groups"][0]["buckets"][0]["resets"].as_f64().unwrap() > NOW);
        assert_eq!(r["groups"][1]["buckets"][0]["resets"], Value::Null);
        assert_eq!(r["credits"], 0.);
        assert_eq!(
            r["groups"][0]["models"],
            json!(["Gemini 4 Neon", "Gemini 3.8 Flash"])
        );
    }

    #[test]
    fn every_group_gets_a_column_per_window_and_one_line_on_its_tightest() {
        let r = reading(&usage(), None, NOW);
        let cols = limits(&r, NOW);
        let codes: Vec<_> = cols.iter().map(|l| l.code.as_str()).collect();
        assert_eq!(
            codes,
            [
                "AGY-GEMINI-5H",
                "AGY-GEMINI-7D",
                "AGY-CLAUDE/GPT-5H",
                "AGY-CLAUDE/GPT-7D"
            ]
        );
        assert_eq!(cols[1].group, "agy Gemini");
        assert_eq!(cols[1].label, "Weekly");
        assert_eq!(cols[1].at, Some(NOW));
        assert_eq!(cols[1].used.round(), 15.);
        assert_eq!(cols[1].sev, "ok");
        assert_eq!(
            cols[0].line, "",
            "the group's line rides on its tightest window"
        );
        assert!(cols[1]
            .line
            .starts_with("agy Gemini · 85% left in Weekly · resets in "));
        assert!(cols[1].line.ends_with(" · Gemini 4 Neon, Gemini 3.8 Flash"));
        assert!(
            !cols[1].line.contains("credits"),
            "a zero balance is not shown"
        );
        assert_eq!(cols[3].used, 0.);
        assert_eq!(cols[3].line, "agy Claude/GPT · unused");
    }

    #[test]
    fn a_lower_five_hour_window_carries_the_line_and_credits_show_when_above_zero() {
        let mut u = usage();
        u["groups"][0]["buckets"][1]["remaining_fraction"] = json!(0.05);
        let r = reading(&u, Some(&json!({"remaining_credits": 120})), NOW);
        let cols = limits(&r, NOW);
        assert_eq!(cols[0].sev, "red");
        assert!(
            cols[0].line.contains("5% left in 5 Hour"),
            "{}",
            cols[0].line
        );
        assert!(cols[0].line.contains(" · 120 AI credits"));
        assert_eq!(cols[1].line, "");
    }

    #[test]
    fn a_bucket_past_its_reset_reads_as_refilled() {
        let r = reading(&usage(), None, NOW);
        let cols = limits(&r, NOW + 30. * 86400.);
        assert!(cols.iter().all(|l| l.used == 0.));
        assert!(cols[1].line.starts_with("agy Gemini · unused"));
    }

    #[test]
    fn with_adds_a_fresh_reading_and_leaves_an_old_one_out() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_path_buf());
        std::fs::create_dir_all(&paths.keep).unwrap();
        assert_eq!(
            with(json!({}), &paths, NOW, false),
            json!({}),
            "no file, no key"
        );
        let r = reading(&usage(), None, NOW - 60.);
        std::fs::write(paths.keep.join(FILE), r.to_string()).unwrap();
        let got = with(
            json!({"five_hour": {"used_percentage": 3}}),
            &paths,
            NOW,
            false,
        );
        assert_eq!(got["five_hour"]["used_percentage"], 3);
        assert_eq!(got["agy"]["groups"][0]["name"], "Gemini Models");
        assert_eq!(with(json!({}), &paths, NOW + SHOWN_FOR, false), json!({}));
    }

    #[test]
    fn a_home_with_no_antigravity_login_finds_no_binary() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(binary(dir.path()), None);
    }

    #[test]
    fn ops1_agy_history_preserves_all_buckets_and_repeats_steady_readings_after_ten_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("agy-usage-history.jsonl");
        let make_reading = |offset| reading(&usage(), None, NOW + offset);
        persist(dir.path(), &make_reading(0.));
        persist(dir.path(), &make_reading(120.));
        let rows = std::fs::read_to_string(&history).unwrap();
        assert_eq!(rows.lines().count(), 1);
        persist(dir.path(), &make_reading(660.));
        let rows: Vec<Value> = std::fs::read_to_string(&history)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows, [make_reading(0.), make_reading(660.)]);

        let mut changed = usage();
        changed["groups"][1]["buckets"][1]["remaining_fraction"] = json!(0.9);
        let changed = reading(&changed, None, NOW + 720.);
        persist(dir.path(), &changed);
        let rows = std::fs::read_to_string(&history).unwrap();
        assert_eq!(rows.lines().count(), 3);
        assert_eq!(
            serde_json::from_str::<Value>(rows.lines().last().unwrap()).unwrap(),
            changed
        );
    }

    #[test]
    fn a_fresh_stamp_holds_and_a_stale_one_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let stamp = dir.path().join(STAMP);
        assert!(claim(&stamp, now_secs()));
        assert!(!claim(&stamp, now_secs()));
        assert!(claim(&stamp, now_secs() + STAMP_STALE + 5.));
    }
}

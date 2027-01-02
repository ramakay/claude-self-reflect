//! Multi-vendor usage card head: one short status line per read vendor plus a work-routing
//! direction line derived from those same readings and `bridge::offer` headroom thresholds.
use super::forecast::{self, Row};
use super::vendor_meter::Meter;
use crate::bridge::offer::{SOURCE_HIGH_PCT, TARGET_HEADROOM_MAX_USED_PCT};
use serde_json::{json, Value};

#[derive(Clone, Copy)]
struct Candidate<'a> {
    is_weekly: bool,
    used: f64,
    left: f64,
    resets: Option<f64>,
    row: Option<&'a Row>,
}

struct VendorEntry<'a> {
    label: String,
    is_agy: bool,
    agy_short: Option<String>,
    candidates: Vec<Candidate<'a>>,
}

struct VendorSummary {
    label: String,
    is_agy: bool,
    agy_short: Option<String>,
    text: String,
    sev: &'static str,
    dir_left: f64,
    dir_window: &'static str,
    week_reset: Option<f64>,
    has_headroom: bool,
    /// Low now, by what is used. A plan that is only on course to run out is not near its limit.
    near: bool,
}

fn sev_rank(sev: &str) -> u8 {
    match sev {
        "red" => 3,
        "amber" => 2,
        "ok" => 1,
        _ => 0,
    }
}

fn binding_rank(c: &Candidate<'_>) -> (u8, f64, u8) {
    let weekly = u8::from(c.is_weekly);
    if c.used >= 100. {
        return (3, c.used, weekly);
    }
    if let Some(at) = c
        .row
        .filter(|r| !r.early)
        .and_then(|r| r.estimate)
        .and_then(|e| e.runs_out)
    {
        return (2, -at, weekly);
    }
    if let Some(e) = c.row.filter(|r| !r.early).and_then(|r| r.estimate) {
        return (1, e.at_reset.max(c.used), weekly);
    }
    (0, c.used, weekly)
}

fn pick_binding<'a>(candidates: &[Candidate<'a>]) -> Candidate<'a> {
    candidates
        .iter()
        .copied()
        .max_by(|a, b| {
            let ra = binding_rank(a);
            let rb = binding_rank(b);
            ra.0.cmp(&rb.0)
                .then_with(|| ra.1.total_cmp(&rb.1))
                .then_with(|| ra.2.cmp(&rb.2))
        })
        .expect("vendor entry has at least one candidate")
}

fn format_vendor_line(label: &str, binding: Candidate<'_>, now: f64) -> (String, &'static str) {
    let prefix = if binding.is_weekly {
        format!("{label}:")
    } else {
        format!("{label} 5 Hour:")
    };
    if binding.used >= 100. {
        let text = match binding.resets.filter(|r| *r > now) {
            Some(r) => format!("{prefix} limit hit, resets in {}", forecast::until(r - now)),
            None => format!("{prefix} limit hit"),
        };
        return (text, "red");
    }
    if let Some(at) = binding
        .row
        .filter(|r| !r.early)
        .and_then(|r| r.estimate)
        .and_then(|e| e.runs_out)
    {
        return (
            format!("{prefix} runs out ~{} (est.)", forecast::clock(at, now)),
            "red",
        );
    }
    if let Some(e) = binding.row.filter(|r| !r.early).and_then(|r| r.estimate) {
        let reach = e.at_reset.max(binding.used);
        let sev = if reach >= SOURCE_HIGH_PCT {
            "red"
        } else if reach >= TARGET_HEADROOM_MAX_USED_PCT {
            "amber"
        } else {
            "ok"
        };
        return (
            format!(
                "{prefix} ~{:.0}% used at reset (est.)",
                e.at_reset.clamp(0., 100.).round()
            ),
            sev,
        );
    }
    let sev = if binding.used >= SOURCE_HIGH_PCT {
        "red"
    } else if binding.used >= TARGET_HEADROOM_MAX_USED_PCT {
        "amber"
    } else {
        "quiet"
    };
    let text = if binding.used >= TARGET_HEADROOM_MAX_USED_PCT {
        format!("{prefix} {:.0}% used", binding.used.round())
    } else {
        format!("{prefix} {:.0}% used so far", binding.used.round())
    };
    (text, sev)
}

fn pick_direction_bucket<'a>(candidates: &[Candidate<'a>]) -> Candidate<'a> {
    candidates
        .iter()
        .copied()
        .find(|c| c.is_weekly)
        .unwrap_or(candidates[0])
}

fn summarize(entry: VendorEntry<'_>, now: f64) -> VendorSummary {
    let binding = pick_binding(&entry.candidates);
    let (text, sev) = format_vendor_line(&entry.label, binding, now);
    let dir_cand = pick_direction_bucket(&entry.candidates);
    let dir_left = dir_cand.left;
    let dir_window = if dir_cand.is_weekly {
        "weekly"
    } else {
        "5 Hour"
    };
    let max_used = entry
        .candidates
        .iter()
        .map(|c| c.used)
        .fold(0.0_f64, f64::max);
    let runs_out = entry.candidates.iter().any(|c| {
        c.used >= 100.
            || c.row
                .filter(|r| !r.early)
                .and_then(|r| r.estimate)
                .is_some_and(|e| e.runs_out.is_some())
    });
    let has_headroom = window_has_room(max_used, runs_out);

    VendorSummary {
        label: entry.label,
        is_agy: entry.is_agy,
        agy_short: entry.agy_short,
        text,
        sev,
        dir_left,
        dir_window,
        week_reset: dir_cand
            .is_weekly
            .then_some(dir_cand.resets)
            .flatten()
            .filter(|r| *r > now),
        has_headroom,
        near: max_used >= TARGET_HEADROOM_MAX_USED_PCT,
    }
}

fn collect_entries<'a>(claude: &'a [Row], vendors: &'a [Meter]) -> Vec<VendorEntry<'a>> {
    let mut entries = Vec::new();
    if !claude.is_empty()
        || vendors
            .iter()
            .any(|m| m.vendor == "Claude" && m.used.is_some())
    {
        let mut candidates: Vec<_> = claude
            .iter()
            .map(|r| Candidate {
                is_weekly: r.code == "7D",
                used: r.used,
                left: (100. - r.used).clamp(0., 100.),
                resets: Some(r.resets),
                row: Some(r),
            })
            .collect();
        // A freshly read limit without a reset has no forecast Row yet.
        candidates.extend(
            vendors
                .iter()
                .filter(|m| m.vendor == "Claude")
                .filter_map(|m| {
                    let used = m.used?;
                    Some(Candidate {
                        is_weekly: m.code == "7D",
                        used,
                        left: (100. - used).clamp(0., 100.),
                        resets: m.resets,
                        row: m.row.as_ref(),
                    })
                }),
        );
        entries.push(VendorEntry {
            label: "Claude".into(),
            is_agy: false,
            agy_short: None,
            candidates,
        });
    }

    let codex_candidates: Vec<Candidate<'a>> = vendors
        .iter()
        .filter_map(|m| {
            if m.vendor != "Codex" {
                return None;
            }
            let used = m.used?;
            Some(Candidate {
                is_weekly: true,
                used,
                left: (100. - used).clamp(0., 100.),
                resets: m.resets,
                row: m.row.as_ref(),
            })
        })
        .collect();
    if !codex_candidates.is_empty() {
        entries.push(VendorEntry {
            label: "Codex".into(),
            is_agy: false,
            agy_short: None,
            candidates: codex_candidates,
        });
    }

    let mut agy_groups: Vec<&str> = Vec::new();
    for m in vendors {
        if m.vendor != "Codex"
            && m.vendor != "Claude"
            && m.used.is_some()
            && !agy_groups.contains(&m.vendor.as_str())
        {
            agy_groups.push(m.vendor.as_str());
        }
    }
    for group in agy_groups {
        let candidates: Vec<Candidate<'a>> = vendors
            .iter()
            .filter_map(|m| {
                if m.vendor != group {
                    return None;
                }
                let used = m.used?;
                Some(Candidate {
                    is_weekly: m.code.ends_with("-7D"),
                    used,
                    left: (100. - used).clamp(0., 100.),
                    resets: m.resets,
                    row: m.row.as_ref(),
                })
            })
            .collect();
        if !candidates.is_empty() {
            entries.push(VendorEntry {
                label: format!("agy {group}"),
                is_agy: true,
                agy_short: Some(group.to_owned()),
                candidates,
            });
        }
    }
    entries
}

pub(crate) fn window_has_room(used: f64, runs_out: bool) -> bool {
    !runs_out && used <= TARGET_HEADROOM_MAX_USED_PCT
}

/// The same ordering for plan advice, Bridge work and projected routes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RoomWeight {
    pub open: bool,
    pub week_reset: Option<f64>,
    pub week_left: Option<f64>,
}

pub(crate) fn compare_room(a: RoomWeight, b: RoomWeight) -> std::cmp::Ordering {
    b.open
        .cmp(&a.open)
        .then_with(|| {
            a.week_reset
                .unwrap_or(f64::INFINITY)
                .total_cmp(&b.week_reset.unwrap_or(f64::INFINITY))
        })
        .then_with(|| {
            b.week_left
                .unwrap_or(-1.)
                .total_cmp(&a.week_left.unwrap_or(-1.))
        })
}

/// Spend quota that would be lost at the next weekly reset first.
fn room_order(a: &VendorSummary, b: &VendorSummary) -> std::cmp::Ordering {
    let weight = |s: &VendorSummary| RoomWeight {
        open: s.has_headroom,
        week_reset: s.week_reset,
        week_left: Some(s.dir_left),
    };
    compare_room(weight(a), weight(b))
}

/// One agent as the direction weighs it.
pub(super) struct Room {
    /// "Claude", "Codex", "agy Gemini", "agy Claude/GPT".
    pub(super) label: String,
    /// It has room for the bulk of the work.
    pub(super) open: bool,
}

/// Every agent with a reading, first the ones with room, in the order in which `direction_for`
/// takes them: the earliest weekly reset, then the most left.
pub(super) fn rooms(claude: &[Row], vendors: &[Meter], now: f64) -> Vec<Room> {
    let mut all: Vec<VendorSummary> = collect_entries(claude, vendors)
        .into_iter()
        .map(|e| summarize(e, now))
        .collect();
    all.sort_by(room_order);
    all.into_iter()
        .map(|s| Room {
            label: s.label,
            open: s.has_headroom,
        })
        .collect()
}

fn direction_for(summaries: &[VendorSummary]) -> (String, &'static str) {
    let agy_all: Vec<&VendorSummary> = summaries.iter().filter(|s| s.is_agy).collect();
    let others: Vec<&VendorSummary> = summaries.iter().filter(|s| !s.is_agy).collect();
    let best = summaries
        .iter()
        .filter(|s| s.has_headroom)
        .min_by(|a, b| room_order(a, b));

    if let Some(best_agy) = best.filter(|s| s.is_agy) {
        let short = best_agy.agy_short.as_deref().unwrap_or("agy");
        let left = best_agy.dir_left.round() as i64;
        let win = best_agy.dir_window;
        let has_claude = others.iter().any(|s| s.label == "Claude");
        let has_codex = others.iter().any(|s| s.label == "Codex");
        let text = match (has_claude, has_codex) {
            (true, true) => {
                format!(
                    "Send big jobs to agy ({short} {left}% {win} left). Keep Claude and Codex for lead and review."
                )
            }
            (true, false) => {
                format!(
                    "Send big jobs to agy ({short} {left}% {win} left). Keep Claude for lead and review."
                )
            }
            (false, true) => {
                format!("Send big jobs to agy ({short} {left}% {win} left). Keep Codex for review.")
            }
            (false, false) => format!("Send big jobs to agy ({short} {left}% {win} left)."),
        };
        return (text, "ok");
    }

    if let Some(best) =
        best.filter(|_| !agy_all.is_empty() && agy_all.iter().all(|s| !s.has_headroom))
    {
        let agy = if agy_all.iter().all(|s| s.near) {
            "agy is near its limit"
        } else {
            "agy runs out at this pace"
        };
        return (
            format!(
                "{agy}. Send work to {} ({:.0}% {} left).",
                best.label,
                best.dir_left.round(),
                best.dir_window
            ),
            "amber",
        );
    }

    if let Some(best) = best {
        return (
            format!(
                "Send big jobs to {} ({:.0}% {} left).",
                best.label,
                best.dir_left.round(),
                best.dir_window
            ),
            "ok",
        );
    }

    // A forecast alone stops no work: only a limit that is low now does.
    let most = summaries.iter().filter(|s| !s.near);
    if let Some(most) = most.max_by(|a, b| a.dir_left.total_cmp(&b.dir_left)) {
        let of = if most.dir_window == "weekly" {
            "its week"
        } else {
            "its 5 hours"
        };
        return (
            format!(
                "Big jobs: no plan has room at this pace. {} has most left, {:.0}% of {of}.",
                most.label,
                most.dir_left.round()
            ),
            "amber",
        );
    }
    (
        "Every plan is near its limit. Hold other work until a reset.".to_owned(),
        "red",
    )
}

/// Build the multi-vendor usage head when at least two vendors have current readings.
pub(super) fn build(claude: &[Row], vendors: &[Meter], now: f64) -> Option<Value> {
    let entries = collect_entries(claude, vendors);
    if entries.len() < 2 {
        return None;
    }
    let summaries: Vec<VendorSummary> = entries.into_iter().map(|e| summarize(e, now)).collect();
    let (direction, direction_sev) = direction_for(&summaries);
    let overall_sev = summaries
        .iter()
        .map(|s| s.sev)
        .max_by_key(|s| sev_rank(s))
        .unwrap_or("quiet");
    let lines: Vec<Value> = summaries
        .iter()
        .map(|s| {
            json!({
                "vendor": s.label,
                "text": s.text,
                "sev": s.sev,
            })
        })
        .collect();
    Some(json!({
        "lines": lines,
        "direction": direction,
        "direction_sev": direction_sev,
        "sev": overall_sev,
    }))
}

/// Add the capacity view to the head: `claude_models` is the short pane line (`Left: plan 16 ·
/// agyC 82 · agyG 88 · Cx 31 · API $200`), and when the plan is under its floor `direction` names
/// the next Claude source with room (agy, an API lane) before any other vendor.
pub(super) fn with_claude_models(
    head: Option<Value>,
    cap: &crate::bridge::capacity::Capacity,
) -> Option<Value> {
    let mut head = head?;
    let obj = head.as_object_mut()?;
    if let Some(line) = cap.pane_line() {
        obj.insert("claude_models".into(), json!(line));
    }
    if let Some(advice) = cap.advice() {
        obj.insert("direction".into(), json!(advice));
        obj.insert("direction_sev".into(), json!("amber"));
    }
    Some(head)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_800_000_000.;
    const DAY: f64 = 86400.;

    #[test]
    fn the_head_names_claude_models_in_all_three_places_and_a_low_plan_names_the_next_source() {
        use crate::bridge::capacity::{Capacity, Pct, Usd};
        let cap = |plan: f64| Capacity {
            plan: Pct {
                left: Some(plan),
                floor: 10.,
            },
            agy: Pct {
                left: Some(82.),
                floor: 10.,
            },
            agy_gemini: Pct {
                left: None,
                floor: 10.,
            },
            agy_gemini_5h: None,
            codex: Pct {
                left: None,
                floor: 10.,
            },
            api: Usd {
                left: Some(200.),
                floor: 5.,
                console: false,
            },
        };
        let head = json!({"lines": [], "direction": "Send big jobs to agy (Gemini 90% 7D left).", "direction_sev": "ok"});
        let ok = with_claude_models(Some(head.clone()), &cap(16.)).unwrap();
        assert_eq!(
            ok["claude_models"],
            "Left: plan 16 · agyC 82 · agyG ? · Cx ? · API $200"
        );
        assert!(ok["direction"]
            .as_str()
            .unwrap()
            .starts_with("Send big jobs"));
        let low = with_claude_models(Some(head), &cap(5.)).unwrap();
        let said = low["direction"].as_str().unwrap();
        assert!(said.contains("agy Opus (82% left)") && said.contains("API lane ($200 left)"));
        assert_eq!(low["direction_sev"], "amber");
        assert_eq!(with_claude_models(None, &cap(5.)), None);
    }

    fn claude_row(code: &str, name: &str, len: f64, used: f64, at_reset: f64) -> Row {
        let elapsed = (used / at_reset).clamp(0.15, 0.95);
        let resets = NOW + (1. - elapsed) * len;
        Row::of(&[], code, code, name, len, used, resets, NOW).expect("valid claude test row")
    }

    fn meter(vendor: &str, code: &str, used: Option<f64>, at_reset: Option<f64>) -> Meter {
        let len = if code.ends_with("-5H") {
            18000.
        } else {
            7. * DAY
        };
        let resets = match (used, at_reset) {
            (Some(u), Some(reach)) => {
                let elapsed = (u / reach).clamp(0.15, 0.95);
                NOW + (1. - elapsed) * len
            }
            _ => NOW + len * 0.5,
        };
        let row = used.zip(at_reset).and_then(|(u, _)| {
            Row::of(
                &[],
                code,
                code,
                &format!("{vendor} {code}"),
                len,
                u,
                resets,
                NOW,
            )
        });
        Meter {
            vendor: vendor.into(),
            kind: code.into(),
            code: code.into(),
            name: code.into(),
            len,
            used,
            at: Some(NOW - 30.),
            resets: used.map(|_| resets),
            row,
        }
    }

    #[test]
    fn single_vendor_returns_none() {
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 20., 40.)];
        assert!(build(&claude, &[], NOW).is_none());
    }

    #[test]
    fn room_lasts_to_reset_and_spends_the_soonest_week_first() {
        let now = 1_798_307_760.;
        let claude = [Row::of(
            &[],
            "seven_day",
            "7D",
            "Weekly",
            7. * DAY,
            72.,
            1_798_380_000.,
            now,
        )
        .unwrap()];
        let vendors: Vec<_> = [
            ("Gemini", "AGY-GEMINI-7D", 55.8, 1_798_323_469.),
            ("Claude/GPT", "AGY-CLAUDE/GPT-7D", 87.9, 1_798_353_550.),
            ("Codex", "CX", 22., 1_798_844_075.),
        ]
        .into_iter()
        .map(|(vendor, code, used, resets)| {
            let mut m = meter(vendor, code, Some(used), None);
            m.resets = Some(resets);
            m.row = Row::of(&[], code, code, vendor, 7. * DAY, used, resets, now);
            m
        })
        .collect();
        let open: Vec<_> = rooms(&claude, &vendors, now)
            .into_iter()
            .filter(|r| r.open)
            .map(|r| r.label)
            .collect();
        assert_eq!(open, ["agy Gemini", "Claude"]);
        assert!(build(&claude, &vendors, now).unwrap()["direction"]
            .as_str()
            .unwrap()
            .contains("agy (Gemini"));
        for (used, reach, expected) in [
            (75., 90., true),
            (75.1, 90., false),
            (25., 120., false),
            (25., 99., true),
        ] {
            let rows = [claude_row("7D", "Weekly", 7. * DAY, used, reach)];
            assert_eq!(rooms(&rows, &[], NOW)[0].open, expected, "{used}/{reach}");
        }
        let mut a = meter("Gemini", "AGY-GEMINI-7D", Some(20.), None);
        a.resets = None;
        let b = meter("Codex", "CX", Some(40.), None);
        assert_eq!(rooms(&[], &[a.clone(), b.clone()], NOW)[0].label, "Codex");
        a.resets = b.resets;
        assert_eq!(rooms(&[], &[a, b], NOW)[0].label, "agy Gemini");
    }

    #[test]
    fn unknown_vendor_is_omitted_never_zero() {
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 20., 40.)];
        let vendors = vec![
            meter("Codex", "CX", Some(30.), Some(50.)),
            meter("Gemini", "AGY-GEMINI-7D", None, None),
        ];
        let head = build(&claude, &vendors, NOW).expect("two read vendors");
        let lines = head["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["vendor"], "Claude");
        assert_eq!(lines[1]["vendor"], "Codex");
        let dir = head["direction"].as_str().unwrap();
        assert!(!dir.contains("agy"));
        assert!(dir.contains("Claude") || dir.contains("Codex"));
    }

    #[test]
    fn five_hour_binding_window_labels_five_hour_without_codes() {
        let claude = vec![
            claude_row("5H", "5 Hour", 18000., 80., 120.),
            claude_row("7D", "Weekly", 7. * DAY, 15., 30.),
        ];
        let vendors = vec![meter("Codex", "CX", Some(20.), Some(40.))];
        let head = build(&claude, &vendors, NOW).expect("head");
        let line = head["lines"][0]["text"].as_str().unwrap();
        assert!(line.starts_with("Claude 5 Hour:"));
        assert!(!line.contains("5H"));
        assert!(!line.contains("7D"));
    }

    #[test]
    fn agy_near_limit_steers_away_and_all_tight_warns() {
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 25., 50.)];
        let vendors = vec![
            meter("Codex", "CX", Some(20.), Some(35.)),
            meter("Gemini", "AGY-GEMINI-7D", Some(85.), Some(95.)),
        ];
        let head = build(&claude, &vendors, NOW).expect("head");
        let dir = head["direction"].as_str().unwrap();
        assert!(dir.contains("near its limit"));
        assert!(dir.contains("Codex"));
        assert_eq!(head["direction_sev"], "amber");

        let tight_claude = vec![claude_row("7D", "Weekly", 7. * DAY, 88., 110.)];
        let tight_vendors = vec![
            meter("Codex", "CX", Some(90.), Some(120.)),
            meter("Gemini", "AGY-GEMINI-7D", Some(85.), Some(95.)),
        ];
        let tight = build(&tight_claude, &tight_vendors, NOW).expect("tight head");
        assert!(tight["direction"]
            .as_str()
            .unwrap()
            .starts_with("Every plan is near its limit."));
        assert_eq!(tight["direction_sev"], "red");
    }

    #[test]
    fn a_forecast_alone_calls_nobody_near_a_limit_and_stops_no_work() {
        // The owner's readings: 48% and 59% left, both on course to run short.
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 52., 112.)];
        let vendors = vec![meter("Codex", "CX", Some(41.), Some(94.))];
        let head = build(&claude, &vendors, NOW).expect("head");
        assert_eq!(
            head["direction"],
            "Send big jobs to Codex (59% weekly left)."
        );
        assert_eq!(head["direction_sev"], "ok");
        // The same of agy: it is not near its limit at 30% used.
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 25., 50.)];
        let vendors = vec![meter("Gemini", "AGY-GEMINI-7D", Some(30.), Some(120.))];
        let head = build(&claude, &vendors, NOW).expect("head");
        assert_eq!(
            head["direction"],
            "agy runs out at this pace. Send work to Claude (75% weekly left)."
        );
    }

    #[test]
    fn headline_number_and_window_come_from_the_same_bucket() {
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 30., 50.)];
        let both_buckets = vec![
            meter("Gemini", "AGY-GEMINI-5H", Some(40.), Some(60.)),
            meter("Gemini", "AGY-GEMINI-7D", Some(12.), Some(15.)),
        ];
        let head = build(&claude, &both_buckets, NOW).expect("head");
        let dir = head["direction"].as_str().unwrap();
        assert!(dir.contains("88% weekly left"));
        assert!(!dir.contains("60%"));
        assert!(!dir.contains("5 Hour"));

        let five_only = vec![meter("Gemini", "AGY-GEMINI-5H", Some(20.), Some(40.))];
        let claude = vec![claude_row("7D", "Weekly", 7. * DAY, 30., 120.)];
        let head_5h = build(&claude, &five_only, NOW).expect("5h head");
        let dir_5h = head_5h["direction"].as_str().unwrap();
        assert!(dir_5h.contains("80% 5 Hour left"));
        assert!(!dir_5h.contains("weekly"));
    }
}

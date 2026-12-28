//! The limits as facts: every window with its last known reading, and the forecast in one line.
//!
//! The estimate is the old page's (`forecast::estimate`, `vendor_meter`); nothing is computed anew.
//! What is said first is what the old headline says first (`forecast::warning`, then `calm`).
//! A reading that is old keeps its number and gets its age: an idle vendor takes nothing away from
//! the others, and no window is a question mark.
use super::super::{array, money_fact, num, short, string, usage_page, Composition};
use crate::companion::{contract, forecast};
use serde_json::Value;
use std::path::Path;

/// A reading older than this says how old it is.
const FRESH: f64 = 3600.;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    /// "Claude", "Codex", "Gemini", or "agy Claude/GPT".
    pub vendor: String,
    /// "5 hours", "Week", or a model's own share of the week.
    pub label: String,
    /// None: it was never read, or it started anew since.
    pub left: Option<u8>,
    pub left_at_reset: Option<u8>,
    /// "Wed 6:40 am": it is used up then, before its reset.
    pub out: Option<String>,
    /// How long until it starts again, and the clock of that.
    pub resets: Option<String>,
    pub starts: Option<String>,
    /// "read 1h 10m ago", for an old reading.
    pub age: Option<String>,
    /// The same as numbers. Times are epoch seconds.
    pub read: Reading,
}
/// A reading of one window as numbers, and where it comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Percent used.
    pub used: Option<f64>,
    pub read_at: Option<f64>,
    pub resets_at: Option<f64>,
    /// When it is used up at this pace, if that is before its reset.
    pub runs_out_at: Option<f64>,
    /// Percent used at the reset at this pace: an estimate. None: the window is too young, or
    /// has no pace.
    pub at_reset: Option<f64>,
    pub source: Source,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// Nobody read it.
    #[default]
    None,
    /// The vendor's own meter: this session's status, a Codex rollout, agy's usage, the account.
    Meter,
    /// The usage history has a newer one, from another session of this computer.
    History,
    /// The meter is silent: the last one the history has of this very window.
    LastKnown,
}
/// The forecast in one line: whose limit, and what will become of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outlook {
    pub name: String,
    pub said: String,
    /// `red`, `amber`, `ok` or `quiet`.
    pub tone: String,
}
/// One vendor's week for the plot: shares of the week gone and of the limit used, 0 to 1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Week {
    pub vendor: String,
    pub now: f32,
    pub points: Vec<(f32, f32)>,
    /// Where the pace puts it at the reset. Past 1 it runs out before.
    pub at_reset: Option<f32>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub outlook: Option<Outlook>,
    pub advice: String,
    /// `red`, `amber`, `ok` or `quiet`.
    pub tone: String,
    pub windows: Vec<Window>,
    pub weeks: Vec<Week>,
    /// The API lanes' rows, when a key is set up.
    pub api: Vec<String>,
    /// What Self-Reflect did for this session.
    pub ours: Vec<String>,
    /// What Self-Reflect cost this week.
    pub cost: String,
    /// New tokens of each of the last turns, and which of them start after a compaction.
    pub fresh: Vec<f64>,
    pub compacted: Vec<usize>,
    pub newest: String,
    pub most: String,
}

/// One window with its times as numbers, for the words here and for a plot.
#[derive(Clone, Debug, Default)]
pub(in crate::companion::render::instrument) struct Read {
    pub vendor: String,
    pub label: String,
    /// Percent used.
    pub used: Option<f64>,
    /// When it was read, in epoch seconds, as the two below.
    pub at: Option<f64>,
    pub resets: Option<f64>,
    /// Percent used at the reset at this pace.
    pub at_reset: Option<f64>,
    /// When it is used up at this pace, before its reset.
    pub out: Option<f64>,
    pub early: bool,
    pub source: Source,
}
impl Read {
    fn week(&self) -> bool {
        self.label == "Week"
    }
    /// "Claude", "Claude 5 hours", "agy Claude/GPT".
    fn name(&self) -> String {
        let vendor = display_vendor(&self.vendor);
        if self.week() {
            vendor.to_owned()
        } else {
            format!("{} {}", vendor, self.label)
        }
    }
    fn age(&self, now: f64) -> Option<String> {
        let gone = now - self.at?;
        (gone >= FRESH).then(|| format!("read {} ago", forecast::until(gone)))
    }
    /// How full it is at its reset at this pace, or how full it is now.
    fn reach(&self) -> f64 {
        let used = self.used.unwrap_or(0.);
        self.at_reset.map_or(used, |at| at.max(used))
    }
}
fn display_vendor(vendor: &str) -> &str {
    match vendor {
        "agy Claude/GPT" | "Claude/GPT" => super::usage_lanes::Plan::Antigravity.name(),
        other => other,
    }
}
fn left_of(used: f64) -> u8 {
    (100. - used).clamp(0., 100.).round() as u8
}

pub(super) fn usage(c: &Composition, reads: &[Read]) -> Usage {
    let (advice, tone) = match contract::usage_head(c) {
        Some(head) => (
            head.direction
                .replace("agy (Claude/GPT ", "Antigravity (")
                .replace("agy Claude/GPT", "Antigravity")
                .replace("agy Opus", "Antigravity Opus"),
            head.direction_sev,
        ),
        // The other headline is the forecast's own sentence: the outlook says that.
        None => Default::default(),
    };
    let fresh: Vec<f64> = c.requests.iter().map(|(_, fresh)| *fresh).collect();
    let most = fresh.iter().copied().fold(0., f64::max);
    Usage {
        outlook: outlook(reads, c.now),
        advice,
        tone,
        windows: reads.iter().map(|r| window(r, c.now)).collect(),
        weeks: array(&c.figure["series"])
            .iter()
            .filter_map(|s| week(s, c.now))
            .collect(),
        api: usage_page::api_text(c),
        ours: contract::csr_parts(c).into_iter().map(|p| p.1).collect(),
        cost: money_fact(c),
        newest: short(fresh.last().copied().unwrap_or(0.)),
        most: short(most),
        compacted: c.request_compactions.clone(),
        fresh,
    }
}

fn window(r: &Read, now: f64) -> Window {
    let used = r.used;
    Window {
        vendor: display_vendor(&r.vendor).to_owned(),
        label: r.label.clone(),
        left: used.map(left_of),
        left_at_reset: used.and(r.at_reset).map(|_| left_of(r.reach())),
        out: used.and(r.out).map(|at| forecast::clock(at, now)),
        resets: r.resets.map(|at| forecast::until(at - now)),
        starts: r.resets.map(|at| forecast::clock(at, now)),
        age: r.age(now),
        read: Reading {
            used,
            read_at: r.at,
            resets_at: r.resets,
            runs_out_at: used.and(r.out),
            at_reset: used.and(r.at_reset).map(|_| r.reach()),
            source: r.source,
        },
    }
}

/// Every window of the old page's columns, each with the newest reading there is of it.
pub(in crate::companion::render::instrument) fn reads(c: &Composition, keep: &Path) -> Vec<Read> {
    let g = &c.figure;
    let series = array(&g["series"]);
    // The history's newest point of a vendor's week: every session of this computer writes there.
    let newest = |vendor: &str| -> Option<(f64, f64)> {
        let week = series.iter().find(|s| s["vendor"] == vendor)?;
        let last = array(&week["points"]).last()?;
        Some((last[0].as_f64()?, last[1].as_f64()?))
    };
    let session_at = c.bridge.card.weekly[0].map(|w| c.now - w.age_seconds);
    let mut last_known = None;
    contract::limits(c)
        .iter()
        .map(|l| {
            let claude = l.group == "Claude";
            let row = array(&g["outlook"]["windows"])
                .iter()
                .chain(array(&g["vendors"]))
                .find(|r| r["code"] == l.code.as_str())
                .unwrap_or(&Value::Null);
            let vendor = l.group.strip_prefix("agy ").unwrap_or(&l.group);
            let mut used = (!l.unknown).then_some(l.used);
            let mut at = l.at.or(if claude { session_at } else { None });
            let mut source = if l.unknown {
                Source::None
            } else {
                Source::Meter
            };
            let mut resets = if claude {
                array(&g["quotas"])
                    .iter()
                    .find(|q| q["code"] == l.code.as_str())
                    .and_then(|q| q["resets"].as_f64())
            } else {
                row["resets"]
                    .as_f64()
                    .or_else(|| agy_reset(&g["agy"], &l.code))
            }
            .filter(|t| *t > c.now);
            if l.label == "Weekly" && used.is_some() {
                if let Some((seen, last)) = newest(vendor) {
                    // The session's own reading is in the history too: a minute apart is the same.
                    if at.is_none_or(|at| seen > at + 60.) {
                        (at, used) = (Some(seen), Some(last));
                        source = Source::History;
                    }
                }
            }
            // No current reading: the last one of this very window, from the history's end.
            let kind = string(&row["kind"]);
            if used.is_none() && !kind.is_empty() {
                let last = last_known
                    .get_or_insert_with(|| forecast::last_by_kind(&keep.join(forecast::FILE)))
                    .get(kind)
                    .filter(|s| s.resets > c.now);
                if let Some(s) = last {
                    (at, used, resets) = (Some(s.at), Some(s.used), Some(s.resets));
                    source = Source::LastKnown;
                }
            }
            Read {
                vendor: match l.group.as_str() {
                    "agy Gemini" => "Gemini".into(),
                    other => other.to_owned(),
                },
                label: match l.label.as_str() {
                    "5 Hour" => "5 hours".into(),
                    "Weekly" => "Week".into(),
                    model => format!("{model}, this week"),
                },
                used,
                at,
                resets,
                at_reset: row["at_reset"].as_f64().or(l.tick).or(row["tick"].as_f64()),
                out: row["runs_out"].as_f64().filter(|t| *t > c.now),
                early: row["early"] == true,
                source,
            }
        })
        .collect()
}

/// When one of the Antigravity CLI's buckets starts again: its own file has it.
fn agy_reset(agy: &Value, code: &str) -> Option<f64> {
    let (name, window) = code.strip_prefix("AGY-")?.rsplit_once('-')?;
    let window = if window == "5H" { "5h" } else { "weekly" };
    let group = array(&agy["groups"]).iter().find(|g| {
        let said = string(&g["name"]).to_uppercase();
        said == name
            || (name == "GEMINI" && said.starts_with("GEMINI"))
            || (name == "CLAUDE/GPT" && said.starts_with("CLAUDE"))
    })?;
    array(&group["buckets"])
        .iter()
        .find(|b| b["window"] == window)
        .and_then(|b| b["resets"].as_f64())
}

/// What the old headline would say first, as whose limit and what becomes of it.
fn outlook(all: &[Read], now: f64) -> Option<Outlook> {
    let said = |r: &Read, tone: &str, words: String| {
        let age = r.age(now).map(|a| format!(" ({a})")).unwrap_or_default();
        Outlook {
            name: r.name(),
            said: format!("{words}{age}"),
            tone: tone.into(),
        }
    };
    let clock = |at: f64| forecast::clock(at, now);
    let then = |r: &Read| {
        r.resets
            .map(|at| format!(", resets {}", clock(at)))
            .unwrap_or_default()
    };
    // A model's share is a part of the week, which speaks for it.
    let read: Vec<&Read> = all
        .iter()
        .filter(|r| r.used.is_some() && (r.week() || r.label == "5 hours"))
        .collect();
    let left = |r: &Read| left_of(r.used.unwrap_or(0.));
    // The one that runs out first.
    let soonest = read.iter().filter_map(|r| Some((*r, r.out?)));
    if let Some((r, at)) = soonest.min_by(|a, b| a.1.total_cmp(&b.1)) {
        let words = format!("runs out about {}{}", clock(at), then(r));
        return Some(said(r, "red", words));
    }
    if let Some(r) = read.iter().find(|r| r.used.unwrap_or(0.) >= 100.) {
        return Some(said(r, "red", format!("used up{}", then(r))));
    }
    // Then the one that comes closest to its limit.
    let paced = || read.iter().filter(|r| r.at_reset.is_some() && !r.early);
    let worst = paced().max_by(|a, b| a.reach().total_cmp(&b.reach()));
    if let Some(r) = worst.filter(|r| r.reach() >= 75.) {
        let (reach, tone) = (r.reach(), if r.reach() >= 90. { "red" } else { "amber" });
        let end = r
            .resets
            .map_or("the reset".into(), |at| format!("the reset {}", clock(at)));
        let words = format!("{}% left, about {}% left at {end}", left(r), left_of(reach));
        return Some(said(r, tone, words));
    }
    // Nothing warns: the person's own week, as the old page's calm sentence.
    let calm = paced().find(|r| r.week()).or(worst);
    if let Some(r) = calm {
        let end = r.resets.map(|at| format!(" {}", clock(at)));
        let words = format!(
            "{}% left, lasts until the reset{}",
            left(r),
            end.unwrap_or_default()
        );
        return Some(said(r, "ok", words));
    }
    let r = read.iter().find(|r| r.week()).or(read.first())?;
    let words = if r.early {
        format!("{}% left, too early for a forecast", left(r))
    } else {
        format!("{}% left{}", left(r), then(r))
    };
    Some(said(r, "quiet", words))
}

fn week(s: &Value, now: f64) -> Option<Week> {
    let (start, resets) = (s["start"].as_f64()?, s["resets"].as_f64()?);
    if resets <= start || now >= resets {
        return None;
    }
    let share = |at: f64| ((at - start) / (resets - start)).clamp(0., 1.) as f32;
    let full = |used: f64| (used / 100.).clamp(0., 1.) as f32;
    let points: Vec<(f32, f32)> = array(&s["points"])
        .iter()
        .filter_map(|p| Some((share(p[0].as_f64()?), full(p[1].as_f64()?))))
        .collect();
    let used = num(&s["used"]);
    Some(Week {
        vendor: display_vendor(string(&s["vendor"])).to_owned(),
        now: share(now),
        points: if points.is_empty() {
            vec![(share(now), full(used))]
        } else {
            points
        },
        at_reset: s["at_reset"].as_f64().map(|n| (n.max(used) / 100.) as f32),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_792_320_000.;
    const HOUR: f64 = 3600.;

    fn read(vendor: &str, used: f64) -> Read {
        Read {
            vendor: vendor.into(),
            label: "Week".into(),
            used: Some(used),
            at: Some(NOW - 60.),
            resets: Some(NOW + 60. * HOUR),
            at_reset: Some(used + 10.),
            ..Default::default()
        }
    }
    fn line(all: &[Read]) -> (String, String) {
        let v = outlook(all, NOW).unwrap();
        (format!("{} {}", v.name, v.said), v.tone)
    }

    #[test]
    fn the_first_to_run_out_is_named_with_both_times() {
        let mut agy = read("agy Claude/GPT", 88.);
        agy.out = Some(NOW + 20. * HOUR);
        let mut codex = read("Codex", 75.);
        codex.out = Some(NOW + 40. * HOUR);
        let (said, tone) = line(&[read("Claude", 40.), codex, agy]);
        let (out, back) = (
            forecast::clock(NOW + 20. * HOUR, NOW),
            forecast::clock(NOW + 60. * HOUR, NOW),
        );
        assert_eq!(
            said,
            format!("Antigravity runs out about {out}, resets {back}")
        );
        assert_eq!(tone, "red");
    }

    #[test]
    fn a_calm_week_lasts_until_its_reset_and_an_old_reading_says_its_age() {
        let back = forecast::clock(NOW + 60. * HOUR, NOW);
        let (said, tone) = line(&[read("Claude", 40.), read("Codex", 50.)]);
        assert_eq!(
            said,
            format!("Claude 60% left, lasts until the reset {back}")
        );
        assert_eq!(tone, "ok");
        // An idle vendor is still forecast, and says when it was read.
        let mut codex = read("Codex", 80.);
        codex.at = Some(NOW - 1.5 * HOUR);
        let (said, tone) = line(&[read("Claude", 40.), codex]);
        assert!(
            said.starts_with("Codex 20% left, about 10% left at"),
            "{said}"
        );
        assert!(said.ends_with("(read 1h 30m ago)"), "{said}");
        assert_eq!(tone, "red");
    }

    #[test]
    fn the_newest_reading_of_the_week_wins_over_the_sessions_own() {
        // This session's last reply is three hours old and said 39. Another one's said 40 since.
        let figure = serde_json::json!({
            "quotas": [{"code": "7D", "used": 39., "resets": NOW + 40. * HOUR}],
            "outlook": {"windows": [{"code": "7D", "name": "Weekly", "used": 39., "sev": "ok",
                "tick": 55., "runs_out": null, "early": false, "line": ""}]},
            "vendors": [{"code": "CX", "vendor": "Codex", "kind": "codex:weekly", "known": true,
                "used": 75., "at": NOW - 2. * HOUR, "resets": NOW + 70. * HOUR, "tick": 99.,
                "at_reset": 99., "runs_out": null, "early": false, "sev": "red", "line": ""}],
            "series": [{"vendor": "Claude", "start": NOW - 128. * HOUR, "resets": NOW + 40. * HOUR,
                "used": 39., "at_reset": 55., "points": [[NOW - 9. * HOUR, 30.], [NOW - 180., 40.]]}],
        });
        let mut c = Composition::build(&Value::Null, &serde_json::json!({"id": "s"}), NOW);
        c.figure = figure;
        c.bridge.card.weekly[0] = Some(crate::companion::bridge_view::BridgeGauge {
            percent: 39.,
            age_seconds: 3. * HOUR,
            resets_at: Some(NOW + 40. * HOUR),
        });
        let all = usage(&c, &reads(&c, Path::new("/nowhere")));
        let find = |vendor: &str| all.windows.iter().find(|w| w.vendor == vendor).unwrap();
        assert_eq!(
            (find("Claude").left, &find("Claude").age),
            (Some(60), &None)
        );
        // Codex is idle: its number stands, with its age.
        assert_eq!(find("Codex").left, Some(25));
        assert_eq!(find("Codex").age.as_deref(), Some("read 2h 00m ago"));
        let read = find("Claude").read;
        assert_eq!((read.used, read.source), (Some(40.), Source::History));
        assert_eq!(read.read_at, Some(NOW - 180.));
        assert_eq!(read.at_reset, Some(55.));
        assert_eq!(find("Codex").read.source, Source::Meter);
        assert_eq!(all.weeks.len(), 1);
        assert!((all.weeks[0].now - 128. / 168.).abs() < 0.001);
    }

    /// No code wrote when Claude's windows were read, so the new panel blanked them all.
    #[test]
    fn claudes_windows_say_when_they_were_read() {
        use serde_json::json;
        let window = |used: f64| json!({"used_percentage": used, "resets_at": NOW + 2. * HOUR});
        let read = |data: Value| {
            let c = Composition::build(&data, &json!({"id": "s"}), NOW);
            let all = contract::limits(&c);
            all.iter()
                .map(|l| (l.code.clone(), l.at))
                .collect::<Vec<_>>()
        };
        let rates = json!({"five_hour": window(5.), "seven_day": window(40.)});
        let own = read(
            json!({"claude_fields": {"rate_limits": rates}, "claude_at": NOW - 600.,
            "limits_at": NOW - 60.}),
        );
        assert!(own.len() >= 2, "{own:?}");
        assert!(own.iter().all(|(_, at)| *at == Some(NOW - 600.)), "{own:?}");
        // A session without windows of its own shows the account's, and their time.
        let account = read(
            json!({"claude_fields": {"rate_limits": {}}, "claude_at": NOW - 600.,
            "limits": rates, "limits_at": NOW - 60.}),
        );
        assert!(account.iter().all(|(_, at)| *at == Some(NOW - 60.)));
        assert!(account.len() >= 2, "{account:?}");
    }

    #[test]
    fn a_vendor_with_no_current_reading_keeps_its_last_number() {
        let dir = tempfile::tempdir().unwrap();
        let row = |at: f64, resets: f64| {
            serde_json::json!({"at": at, "kind": "agy:Gemini Models:weekly", "used": 27.,
                "resets": resets})
            .to_string()
        };
        let mut c = Composition::build(&Value::Null, &serde_json::json!({"id": "s"}), NOW);
        c.figure = serde_json::json!({"vendors": [{"code": "AGY-GEMINI-7D", "vendor": "Gemini",
            "kind": "agy:Gemini Models:weekly", "known": false, "used": null,
            "at": NOW - 5. * HOUR}]});
        let file = dir.path().join(forecast::FILE);
        std::fs::write(&file, row(NOW - 5. * HOUR, NOW + HOUR) + "\n").unwrap();
        let seen = usage(&c, &reads(&c, dir.path())).windows;
        assert_eq!((&*seen[0].vendor, seen[0].left), ("Gemini", Some(73)));
        assert_eq!(seen[0].age.as_deref(), Some("read 5h 00m ago"));
        assert_eq!(seen[0].read.source, Source::LastKnown);
        // Its week started anew since: that number is over. A log only grows, and two rewrites of
        // one length within one step of Linux's file clock look like one file.
        let over = |at: f64| row(at, NOW - HOUR) + "\n";
        std::fs::write(&file, over(NOW - 6. * HOUR) + &over(NOW - 5. * HOUR)).unwrap();
        assert_eq!(usage(&c, &reads(&c, dir.path())).windows[0].left, None);
    }
}

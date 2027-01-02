//! The one capacity view across pools: Claude plan (weekly % left), agy Claude/GPT (weekly %
//! left), agy Gemini (weekly and 5h % left), Codex (weekly % left), and the API credit ($ left).
//! `Left: Claude plan 92% · agy Claude/GPT 82% · agy Gemini 88% wk · Codex 31% · API $23.80` says
//! all five (with `?` for an unread meter), and `advice` names the next Claude source with room
//! before any other vendor when the plan is low.
//!
//! The room brief, `bridge status`, the lead hand-off and blocker text, and the Usage head's
//! "where work should go" all read this module, so they cannot disagree.
use super::{
    gates,
    schema::{Config, Gate, Named},
};
use serde::Serialize;
use std::path::Path;

const DEFAULT_PCT_FLOOR: f64 = 10.;
const DEFAULT_CREDIT_FLOOR: f64 = 5.;
/// How old a plan or agy reading may be and still count.
pub(crate) const MAX_AGE_SECS: u64 = 3_600;

/// A meter in percent left and the floor under which it is out.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Pct {
    pub left: Option<f64>,
    pub floor: f64,
}

/// The API credit in dollars left and the floor of the `credit` gate. `console` is true when the
/// figure is the Console wallet, false when it is the ledger.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Usd {
    pub left: Option<f64>,
    pub floor: f64,
    pub console: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Capacity {
    pub plan: Pct,
    pub agy: Pct,
    #[serde(skip)]
    pub agy_gemini: Pct,
    #[serde(skip)]
    pub agy_gemini_5h: Option<f64>,
    #[serde(skip)]
    pub codex: Pct,
    pub api: Usd,
}

impl Pct {
    /// `Some(true)` with room, `Some(false)` at or under the floor, `None` when unread.
    pub fn has_room(&self) -> Option<bool> {
        self.left.map(|l| l > self.floor)
    }
    fn word(&self) -> String {
        self.left
            .map_or_else(|| "?".into(), |l| format!("{:.0}%", l.max(0.)))
    }
    fn bare_word(&self) -> String {
        self.left
            .map_or_else(|| "?".into(), |l| format!("{:.0}", l.max(0.)))
    }
}

impl Usd {
    pub fn has_room(&self) -> Option<bool> {
        self.left.map(|l| l >= self.floor)
    }
    fn word(&self) -> String {
        self.left.map_or_else(|| "?".into(), dollars)
    }
}

/// `$200`, `$18.42`, `-$3.20`.
pub fn dollars(v: f64) -> String {
    let text = format!("{:.2}", v.abs());
    let text = text.strip_suffix(".00").unwrap_or(&text);
    format!("{}${text}", if v < 0. { "-" } else { "" })
}

/// The gates of a bridge config, by name.
pub type Gates = Named<Gate>;

/// The plan's floor in a command gate: `min_left_pct`, else `--cap N` of `claude-usage.sh` (the
/// owner's cap on the plan's use, so 80 means a floor of 20% left). The same rule as
/// `lead::report::command_floor`.
pub(super) fn claude_command_floor(argv: &[String], min_left_pct: Option<f64>) -> Option<f64> {
    min_left_pct.or_else(|| {
        let name = Path::new(argv.first()?).file_name()?.to_str()?;
        if name != "claude-usage.sh" {
            return None;
        }
        let cap: f64 = argv.windows(2).find(|a| a[0] == "--cap")?[1].parse().ok()?;
        (0.0..=100.0).contains(&cap).then_some(100. - cap)
    })
}

/// The strictest floor any gate sets for `group`'s weekly meter; the default when none does.
/// For the plan ("Claude") a command gate counts too, as the lead report counts it.
fn pct_floor(gates: Option<&Gates>, group: &str) -> f64 {
    gates
        .and_then(|gates| {
            gates
                .values()
                .filter_map(|g| match g {
                    Gate::Reading {
                        group: grp,
                        window,
                        min_left_pct,
                        ..
                    } if grp == group && window == "weekly" => Some(*min_left_pct),
                    Gate::Command {
                        argv, min_left_pct, ..
                    } if group == "Claude" => claude_command_floor(argv, *min_left_pct),
                    _ => None,
                })
                .reduce(f64::max)
        })
        .unwrap_or(DEFAULT_PCT_FLOOR)
}

/// The gates of the owner's `bridge.toml` in the companion folder, read leniently (only the
/// `gates` table, so a lane the full loader would refuse does not hide the floors). None when the
/// file is missing or its gates do not parse.
pub fn owner_gates(keep: &Path) -> Option<Gates> {
    #[derive(serde::Deserialize)]
    struct Owner {
        #[serde(default)]
        gates: Gates,
    }
    let text = std::fs::read_to_string(keep.join("bridge.toml")).ok()?;
    toml::from_str::<Owner>(&text).ok().map(|o| o.gates)
}

fn credit_floor(gates: Option<&Gates>) -> f64 {
    gates
        .and_then(|gates| {
            gates.values().find_map(|g| match g {
                Gate::Credit { min_left_usd } => Some(*min_left_usd),
                _ => None,
            })
        })
        .unwrap_or(DEFAULT_CREDIT_FLOOR)
}

/// Where the API dollars come from: the api-lanes folder (ledger) and the home folder (the
/// Console wallet cache). Either may be absent.
#[derive(Clone, Copy, Default)]
pub struct ApiSources<'a> {
    pub lanes_dir: Option<&'a Path>,
    pub home: Option<&'a Path>,
}

pub(super) fn codex_weekly_left(keep: &Path, max_age_secs: u64, now: f64) -> Option<f64> {
    crate::companion::forecast::last_of(
        &keep.join(crate::companion::forecast::FILE),
        crate::companion::vendor_meter::CODEX_KIND,
    )
    .and_then(|s| gates::checked_reading(now, max_age_secs, s.at, 100. - s.used, Some(s.resets)))
    .filter(|r| r.resets.is_none_or(|reset| reset > now))
    .map(|r| r.left)
}

/// The five meters at `now`. The API figure is the Console wallet when it is connected and
/// recent, else the ledger's credit less the caps of running workers.
pub fn read_in(gates: Option<&Gates>, keep: &Path, api: ApiSources, now: f64) -> Capacity {
    let snapshot = crate::companion::paths::read_json(&keep.join("agy-usage.json"));
    let left = |group: &str, window: &str| {
        let reading = if group == "Claude" {
            gates::local_reading(keep, group, window, MAX_AGE_SECS, now)
        } else {
            gates::agy_reading(&snapshot, group, window, MAX_AGE_SECS, now)
        };
        reading
            .filter(|r| r.resets.is_none_or(|reset| reset > now))
            .map(|r| r.left)
    };
    let pct = |group: &str| Pct {
        left: left(group, "weekly"),
        floor: pct_floor(gates, group),
    };
    let console = api
        .home
        .and_then(|h| crate::companion::console_balance::read(h, now).dollars());
    let ledger = api
        .lanes_dir
        .and_then(|d| super::api_lane::credit_floor_in(d, now));
    Capacity {
        plan: pct("Claude"),
        agy: pct(gates::AGY_CLAUDE_GPT),
        agy_gemini: pct(gates::AGY_GEMINI),
        agy_gemini_5h: left(gates::AGY_GEMINI, "5h"),
        codex: Pct {
            left: codex_weekly_left(keep, MAX_AGE_SECS, now),
            floor: pct_floor(gates, "Codex"),
        },
        api: Usd {
            left: console.or(ledger),
            floor: credit_floor(gates),
            console: console.is_some(),
        },
    }
}

/// The quota group name an API worker's reading carries, beside "Claude" and the agy groups.
pub const API_GROUP: &str = "API credit";

/// The credit gate as percentages of the credit on record: (left, floor). What an API worker
/// reads where a plan worker reads the plan meter. None when no credit is on record.
pub fn api_percent_in(gates: Option<&Gates>, dir: &Path, now: f64) -> Option<(f64, f64)> {
    let total = crate::companion::paths::read_json(&dir.join("credit.json"))["amount"].as_f64()?;
    let left = super::api_lane::credit_floor_in(dir, now)?;
    (total > 0.).then(|| {
        (
            (100. * left / total).clamp(0., 100.),
            (100. * credit_floor(gates) / total).clamp(0., 100.),
        )
    })
}

/// [`read_in`] with this machine's api-lanes folder and home. Under `cargo test` the API source
/// is left out, so a developer's own credit never reaches an assertion.
pub fn read(cfg: Option<&Config>, keep: &Path, now: f64) -> Capacity {
    let (lanes, home) = if cfg!(test) {
        (None, None)
    } else {
        (super::api_ledger::dir(), dirs::home_dir())
    };
    // With no loaded config the owner's file sets the floors, so the owner's cap is the cap here.
    let owned = cfg.is_none().then(|| owner_gates(keep)).flatten();
    read_in(
        cfg.map(|c| &c.gates).or(owned.as_ref()),
        keep,
        ApiSources {
            lanes_dir: lanes.as_deref(),
            home: home.as_deref(),
        },
        now,
    )
}

/// Read-only ages for the meter snapshot used by status surfaces. This intentionally reads only
/// local cache files; it never invokes a provider, refreshes a quota, or opens a network client.
pub(crate) fn cached_source_ages(keep: &Path, now: f64) -> serde_json::Value {
    let age = |group: &str, window: &str| {
        gates::local_reading(keep, group, window, MAX_AGE_SECS, now).map(|r| r.age)
    };
    let codex_age = crate::companion::forecast::last_of(
        &keep.join(crate::companion::forecast::FILE),
        crate::companion::vendor_meter::CODEX_KIND,
    )
    .map(|sample| (now - sample.at).max(0.0))
    .filter(|age| *age <= MAX_AGE_SECS as f64);
    serde_json::json!({
        "claude_weekly_seconds": age("Claude", "weekly"),
        "codex_weekly_seconds": codex_age,
        "agy_claude_gpt_weekly_seconds": age(gates::AGY_CLAUDE_GPT, "weekly"),
        "agy_gemini_weekly_seconds": age(gates::AGY_GEMINI, "weekly"),
        "agy_gemini_five_hour_seconds": age(gates::AGY_GEMINI, "five_hour"),
        "api_credit_seconds": null,
    })
}

impl Capacity {
    fn gemini_windows(&self, compact: bool) -> String {
        let mut windows = Vec::new();
        for (value, label) in [(self.agy_gemini.left, "wk"), (self.agy_gemini_5h, "5h")] {
            if let Some(left) = value {
                windows.push(if compact {
                    format!("{label}{left:.0}")
                } else {
                    format!("{left:.0}% {label}")
                });
            }
        }
        if windows.is_empty() {
            "?".into()
        } else {
            windows.join(if compact { "/" } else { " · " })
        }
    }

    /// `Left: Claude plan 16% · agy Claude/GPT 82% · agy Gemini 88% wk · Codex 31% · API $200`;
    /// none when nothing is read. Unknown meters print `?`.
    pub fn line(&self) -> Option<String> {
        if self.plan.left.is_none()
            && self.agy.left.is_none()
            && self.agy_gemini.left.is_none()
            && self.agy_gemini_5h.is_none()
            && self.codex.left.is_none()
            && self.api.left.is_none()
        {
            return None;
        }
        Some(format!(
            "Left: Claude plan {} · agy Claude/GPT {} · agy Gemini {} · Codex {} · API {}",
            self.plan.word(),
            self.agy.word(),
            self.gemini_windows(false),
            self.codex.word(),
            self.api.word()
        ))
    }

    /// Short form for the 35x30 companion pane:
    /// `Left: plan 16 · agyC 82 · agyG wk88 · Cx 31 · API $200`; none when nothing is read.
    pub fn pane_line(&self) -> Option<String> {
        if self.plan.left.is_none()
            && self.agy.left.is_none()
            && self.agy_gemini.left.is_none()
            && self.agy_gemini_5h.is_none()
            && self.codex.left.is_none()
            && self.api.left.is_none()
        {
            return None;
        }
        Some(format!(
            "Left: plan {} · agyC {} · agyG {} · Cx {} · API {}",
            self.plan.bare_word(),
            self.agy.bare_word(),
            self.gemini_windows(true),
            self.codex.bare_word(),
            self.api.word()
        ))
    }

    /// When the plan is at or under its floor: the next Claude source with room, named before
    /// any other vendor. None while the plan has room or is unread.
    pub fn advice(&self) -> Option<String> {
        if self.plan.has_room() != Some(false) {
            return None;
        }
        let plan = format!(
            "Claude plan is low ({} left, floor {:.0}%).",
            self.plan.word(),
            self.plan.floor
        );
        let agy = self.agy.has_room() == Some(true);
        let api = self.api.has_room() == Some(true);
        let agy_words = format!("agy Opus ({} left)", self.agy.word());
        let api_words = format!("an API lane ({} left)", self.api.word());
        Some(match (agy, api) {
            (true, true) => format!(
                "{plan} Next Claude source with room: {agy_words} for a lead or interactive \
                 work, {api_words} for headless workers."
            ),
            (true, false) => format!(
                "{plan} Next Claude source with room: {agy_words} for a lead or interactive work."
            ),
            (false, true) => {
                format!("{plan} Next Claude source with room: {api_words} for headless workers.")
            }
            (false, false) => format!(
                "{plan} agy Claude/GPT and the API credit have no room either: move work to \
                 Codex or Gemini."
            ),
        })
    }

    /// The line and the advice, as one block of words for a blocker or a hand-off reason.
    pub fn words(&self) -> Option<String> {
        match (self.line(), self.advice()) {
            (Some(line), Some(advice)) => Some(format!("{line}. {advice}")),
            (Some(line), None) => Some(line),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "capacity_tests.rs"]
mod tests;

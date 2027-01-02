//! The API credit left on the account, as the api-lanes ledger counts it. The sums are the ones
//! `lanes.py` makes (`credit_left`, `summary`): the credit in `credit.json`, less every ledger
//! row since its date; the pace is the last seven days of rows over seven. `status.json` is not
//! read: the runner rewrites it only on events, so it goes stale.
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Under this many days of credit the usage headline says so.
pub const WARN_DAYS: f64 = 3.;

/// What the pane knows of the Anthropic admin key, for the credit row.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum KeyNote {
    /// Not looked at (admin cost reporting is off): the row says "by ledger".
    #[default]
    Unchecked,
    Connected,
    Missing,
    /// Rejected; the key's type tag.
    Rejected(String),
    Individual,
    Offline,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Credit {
    /// `credit.json` less the ledger since its date. A ledger estimate, not an account balance.
    pub left: f64,
    /// The credit `credit.json` records, the base `left` is counted down from.
    #[serde(default)]
    pub amount: Option<f64>,
    /// Workers running now, and the most they may still spend (the sum of their caps).
    pub active: usize,
    pub running_caps: f64,
    /// The ledger rows of the last seven days.
    pub week: f64,
    #[serde(default)]
    pub key: KeyNote,
    /// Two keychain entries that differ.
    #[serde(default)]
    pub dup: bool,
    /// Seconds since the real-spend figures were fetched, when the last fetch failed.
    #[serde(default)]
    pub stale: Option<f64>,
    /// Ledger spend counted for UTC days the cost API has not returned yet: (label, dollars), "today" or "on MM-DD".
    #[serde(default)]
    pub ledger_added: Vec<(String, f64)>,
    /// The ledger rows since local midnight.
    #[serde(default)]
    pub today: f64,
    /// No API source is set up: the row says how to set one up, and nothing else is real.
    #[serde(default)]
    pub unconfigured: bool,
    /// The Console wallet, when the daemon read one (`console_balance`).
    #[serde(default)]
    pub console: ConsoleNote,
    /// The account's own limits as the last 1-token read gave them (`bridge::api_limits`), one
    /// row each, the first the heading ("Account limits, read 2 h ago on ..."). The API detail
    /// shows them. Empty when no read exists.
    #[serde(default)]
    pub limits: Vec<String>,
}

/// What the Console reading gives the API block: the wallet in dollars (it replaces the ledger's
/// `left`), the rest of its words (`incl. promo $5.00 · Acme · 12 min old`), and the one thing
/// the user must do, when a state needs it. All empty with no Console reading.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConsoleNote {
    pub dollars: Option<f64>,
    pub detail: Option<String>,
    pub needs: Option<String>,
}

impl ConsoleNote {
    pub fn of(r: &super::console_balance::Reading) -> ConsoleNote {
        use super::console_balance::{State, SETUP};
        let detail = r
            .words()
            .map(|w| {
                w.split(" \u{b7} ")
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join(" \u{b7} ")
            })
            .filter(|d| !d.is_empty());
        let needs = match r.state {
            State::Expired => Some(format!("Console session expired. Run: {SETUP}")),
            State::NoBilling => Some(format!(
                "This Console member cannot see billing. Use a member with the Billing role. Then run: {SETUP}"
            )),
            State::OrgMissing => Some(format!("Console organization not found. Run: {SETUP}")),
            // An ask that failed and no figure young enough to show: the old figure is not shown.
            State::Offline if r.figure().is_none() => {
                Some(format!("Console balance did not answer. Run: {SETUP}"))
            }
            _ => None,
        };
        ConsoleNote {
            dollars: r.dollars(),
            detail,
            needs,
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Monthly {
    pub spend: Option<f64>,
    pub tier_cap: Option<f64>,
    pub configured_cap: bool,
    pub configured_tier: Option<String>,
    pub configured_auto_reload: Option<bool>,
    pub reset: NaiveDate,
    pub has_report: bool,
    pub ledger_estimate: bool,
    pub stale: Option<f64>,
}

impl Monthly {
    /// Whether anything real backs the month: a figure, a report, or the owner's account file.
    pub fn has_data(&self) -> bool {
        self.spend.is_some()
            || self.has_report
            || self.tier_cap.is_some()
            || self.configured_tier.is_some()
            || self.configured_auto_reload.is_some()
    }
    pub fn row(&self) -> String {
        let mut row = match self.spend {
            Some(spend) => format!("API month ${spend:.2} spent"),
            None => "API month spend unavailable".into(),
        };
        if let Some(cap) = self.tier_cap {
            let source = if self.configured_cap {
                "configured"
            } else {
                "Anthropic"
            };
            row.push_str(&format!(" · ${cap:.2} tier cap ({source})"));
        } else {
            row.push_str(" · tier cap unavailable");
        }
        if let Some(tier) = &self.configured_tier {
            row.push_str(&format!(" · {tier} tier (configured)"));
        }
        row.push_str(&format!(
            " · resets {} 00:00 UTC",
            self.reset.format("%b %-d")
        ));
        if self.ledger_estimate {
            row.push_str(if self.has_report {
                " · includes ledger estimate"
            } else {
                " · ledger estimate"
            });
        }
        if let Some(age) = self.stale {
            row.push_str(&format!(" · report as of {}", ago(age)));
        }
        row
    }

    pub fn billing_row(&self) -> &'static str {
        match self.configured_auto_reload {
            Some(true) => "API auto-reload on (configured)",
            Some(false) => "API auto-reload off (configured)",
            None => "API auto-reload unknown · Claude Console Billing",
        }
    }
}

/// Optional owner-provided Console observations in `api-account.json`. The admin cost report
/// remains the source for spend, and the spend-limit API takes precedence for a published cap.
#[derive(Default, serde::Deserialize)]
struct AccountSnapshot {
    tier: Option<String>,
    monthly_tier_cap_usd: Option<f64>,
    auto_reload: Option<bool>,
}

fn read_account(home: &Path) -> AccountSnapshot {
    let path = home.join(".claude-self-reflect/api-account.json");
    std::fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn with_account(mut month: Monthly, account: AccountSnapshot) -> Monthly {
    month.configured_tier = account.tier.filter(|tier| {
        !tier.trim().is_empty()
            && tier.len() <= 32
            && tier
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b" -_".contains(&ch))
    });
    if month.tier_cap.is_none() {
        month.tier_cap = account
            .monthly_tier_cap_usd
            .filter(|cap| cap.is_finite() && *cap >= 0.);
        month.configured_cap = month.tier_cap.is_some();
    }
    month.configured_auto_reload = account.auto_reload;
    month
}

#[derive(Default)]
pub struct Usage {
    pub credit: Option<Credit>,
    pub monthly: Option<Monthly>,
}

impl Usage {
    /// Hand the card its data: the credit, the month, and the "no source" note when it applies.
    pub fn write_into(&self, data: &mut Value) {
        data["api_credit"] = serde_json::json!(self.credit);
        data["monthly_api"] = serde_json::json!(self.monthly);
    }
}

/// The API rows of the Usage card. With no API source set up: the one pointer line, or nothing;
/// never "unavailable" rows for a user who has no API account here.
pub fn rows(credit: Option<&Credit>, monthly: Option<&Monthly>) -> Vec<String> {
    rows_for(credit, monthly, crate::bridge::item::Provider::Claude)
}

/// Vendor-aware API rows of the Usage card.
pub fn rows_for(
    credit: Option<&Credit>,
    monthly: Option<&Monthly>,
    provider: crate::bridge::item::Provider,
) -> Vec<String> {
    let mut rows = Vec::new();
    match credit {
        Some(credit) if credit.unconfigured => return vec![credit.row_for(provider)],
        Some(credit) => {
            rows.push(credit.row_for(provider));
            rows.extend(credit.lane_row());
        }
        None if monthly.is_some_and(Monthly::has_data) => {
            rows.push("API credit balance unavailable".into());
        }
        None => return rows,
    }
    if let Some(month) = monthly {
        rows.push(month.row());
        rows.push(month.billing_row().into());
    }
    rows
}

/// Whether the card should point to the setup step: nothing backs the month, and the admin
/// cost cache was written and found no admin key. Before the first fetch lands it cannot tell.
fn nothing_set_up(monthly: Option<&Monthly>, admin: Option<&super::admin_cost::State>) -> bool {
    !monthly.is_some_and(Monthly::has_data)
        && admin.is_some_and(|s| *s == super::admin_cost::State::Missing)
}

/// The note for a screen with no credit, no admin key and no API key source anywhere.
fn unconfigured(home: &Path) -> Option<Credit> {
    let keep = home.join(".claude-self-reflect/csr-companion");
    let source = super::api_setup::has_source(&crate::bridge::api_source::security_bin(), &keep);
    (!source).then(|| Credit {
        unconfigured: true,
        ..Default::default()
    })
}

/// The folder the runner keeps its files in: `$API_LANES_HOME`, else `~/.agents/api-lanes`.
pub fn dir(home: &Path, env: Option<std::ffi::OsString>) -> PathBuf {
    match env.filter(|e| !e.is_empty()) {
        Some(e) => e.into(),
        None => home.join(".agents/api-lanes"),
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `credit.json`'s `since` as a time: a date or naive date-time is read in `tz`, as Python does.
fn since<Tz: TimeZone>(text: &str, tz: &Tz) -> Option<f64> {
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Some(t.timestamp() as f64);
    }
    let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f"))
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
        })?;
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|t| t.timestamp() as f64)
}

fn alive(pid: i64) -> bool {
    if pid <= 0 || pid > i32::MAX as i64 {
        return false;
    }
    // SAFETY: signal 0 only asks whether the process exists.
    let r = unsafe { libc::kill(pid as i32, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// The credit at `now`, or `None` when there is no credit on record (no `credit.json`, or no
/// amount in it): then the pane says nothing about it.
pub fn read_in<Tz: TimeZone>(dir: &Path, now: f64, tz: &Tz) -> Option<Credit> {
    let credit = read_json(&dir.join("credit.json"))?;
    let ledger = std::fs::read_to_string(dir.join("ledger.jsonl")).ok();
    credit_from_ledger(dir, now, tz, &credit, ledger.as_deref().unwrap_or_default())
}

fn credit_from_ledger<Tz: TimeZone>(
    dir: &Path,
    now: f64,
    tz: &Tz,
    credit: &Value,
    ledger: &str,
) -> Option<Credit> {
    let amount = credit["amount"].as_f64().filter(|a| *a > 0.)?;
    let from = credit["since"]
        .as_str()
        .filter(|s| !s.is_empty())
        .and_then(|s| since(s, tz))
        .unwrap_or(0.);
    let midnight = tz
        .timestamp_opt(now as i64, 0)
        .single()
        .and_then(|t| t.date_naive().and_hms_opt(0, 0, 0))
        .and_then(|d| tz.from_local_datetime(&d).earliest())
        .map_or(now, |t| t.timestamp() as f64);
    let (mut spent, mut week, mut today) = (0., 0., 0.);
    for line in ledger.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let at = row["ts"].as_f64().unwrap_or(0.);
        let cost = row["cost"].as_f64().unwrap_or(0.);
        if at >= from && at <= now {
            spent += cost;
        }
        if at >= midnight && at <= now {
            today += cost;
        }
        if at >= now - 7. * 86400. && at <= now {
            week += cost;
        }
    }
    let (mut active, mut running_caps) = (0, 0.);
    for entry in std::fs::read_dir(dir.join("live"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(run) = read_json(&path) else {
            continue;
        };
        // The runner died: its live file is stale.
        if !alive(run["pid"].as_i64().unwrap_or(0)) {
            continue;
        }
        for worker in run["workers"]
            .as_object()
            .into_iter()
            .flat_map(|w| w.values())
        {
            if worker["state"] == "running" {
                active += 1;
                running_caps += worker["cap"].as_f64().unwrap_or(0.);
            }
        }
    }
    Some(Credit {
        left: amount - spent,
        amount: Some(amount),
        active,
        running_caps,
        week,
        today,
        ..Default::default()
    })
}

pub fn read(dir: &Path, now: f64) -> Option<Credit> {
    read_in(dir, now, &Local)
}

/// Read the credit ledger and the current month's API spend. A stale cache starts a fetch on a
/// background thread, so the pane can render the latest local values immediately.
pub fn read_live(dir: &Path, home: &Path, now: f64) -> Usage {
    let mut usage = read_live_spend(dir, home, now);
    // The Console wallet, when the daemon read one, is the credit left; its states that need the
    // user ride along for the Needs you strip. The pane only reads the cache.
    if let Some(credit) = usage.credit.as_mut().filter(|c| !c.unconfigured) {
        credit.console = ConsoleNote::of(&super::console_balance::read(home, now));
        if let Some(dollars) = credit.console.dollars {
            credit.left = dollars;
        }
        let keep = home.join(".claude-self-reflect/csr-companion");
        credit.limits = crate::bridge::api_limits::read(&keep)
            .map(|l| l.rows(now))
            .unwrap_or_default();
    }
    usage
}

fn read_live_spend(dir: &Path, home: &Path, now: f64) -> Usage {
    use super::admin_cost as ac;
    let file = read_json(&dir.join("credit.json")).unwrap_or_default();
    let ledger = std::fs::read_to_string(dir.join("ledger.jsonl")).ok();
    let mut credit = credit_from_ledger(
        dir,
        now,
        &Local,
        &file,
        ledger.as_deref().unwrap_or_default(),
    );
    let by_day = ledger.as_deref().map(ac::ledger_by_day);
    let account = read_account(home);
    if !ac::enabled() {
        return Usage {
            credit,
            monthly: ac::monthly(None, now, by_day.as_ref()).map(|m| with_account(m, account)),
        };
    }
    let since = file["since"].as_str().and_then(ac::since_date);
    let month = ac::month_start(now).to_string();
    let from = since
        .map(|from| ac::wanted_from(from, now))
        .unwrap_or_else(|| month.clone())
        .min(month);
    let cache = ac::load(&ac::cache_path(home));
    if !cache.as_ref().is_some_and(|c| ac::fresh(c, &from, now)) {
        ac::spawn_refresh(home.to_owned(), from, now);
    }
    if let (Some(credit), Some(amount), Some(since)) =
        (credit.as_mut(), file["amount"].as_f64(), since)
    {
        ac::apply(
            credit,
            cache.as_ref(),
            amount,
            since,
            now,
            by_day.as_ref().unwrap_or(&Default::default()),
        );
    }
    let monthly =
        ac::monthly(cache.as_ref(), now, by_day.as_ref()).map(|m| with_account(m, account));
    let credit = credit.or_else(|| {
        nothing_set_up(monthly.as_ref(), cache.as_ref().map(|c| &c.state))
            .then(|| unconfigured(home))
            .flatten()
    });
    Usage { credit, monthly }
}

impl Credit {
    /// Dollars a day, at the last seven days' pace.
    pub fn per_day(&self) -> f64 {
        self.week / 7.
    }
    /// The credit the days are counted from: what is left, less every running worker's cap.
    pub fn floor(&self) -> f64 {
        self.left - self.running_caps
    }
    /// Days of credit at the week's pace; `None` when nothing was spent in seven days.
    pub fn days(&self) -> Option<f64> {
        let basis = if self.active > 0 {
            self.floor()
        } else {
            self.left
        };
        (self.per_day() > 0.).then(|| (basis / self.per_day()).max(0.))
    }
    /// The row under the limit bars: what is left, where the figure comes from, and (when the
    /// Anthropic admin key is not giving real spend) what to tell Claude.
    pub fn row(&self) -> String {
        self.row_for(crate::bridge::item::Provider::Claude)
    }

    /// Vendor-aware credit row under the limit bars.
    pub fn row_for(&self, provider: crate::bridge::item::Provider) -> String {
        let who = super::vendor_copy::vendor_name(provider);
        if self.unconfigured {
            return format!(
                "API lanes: no key set up \u{b7} run {}",
                crate::bridge::api_source::SETUP
            );
        }
        let left = self.left.max(0.);
        let mut out = match &self.key {
            KeyNote::Unchecked => format!("API credit ${left:.2} left by ledger"),
            KeyNote::Connected => {
                let mut t =
                    format!("API credit ${left:.2} left \u{b7} real Anthropic spend (admin key)");
                for (label, cost) in &self.ledger_added {
                    t.push_str(&format!(" + ${cost:.2} {label}"));
                }
                if !self.ledger_added.is_empty() {
                    t.push_str(" by ledger");
                }
                t
            }
            _ => format!("API credit ${left:.2} left (ledger estimate)"),
        };
        match &self.key {
            KeyNote::Unchecked | KeyNote::Connected => match self.days() {
                Some(days) => out.push_str(&format!(
                    " \u{b7} {} at this week's pace (${}/day)",
                    span(days),
                    money_a_day(self.per_day())
                )),
                None => out.push_str(" \u{b7} no spend in 7 days"),
            },
            KeyNote::Missing => out.push_str(&format!(
                " \u{b7} for real spend, tell {who}: connect my Anthropic admin key"
            )),
            KeyNote::Rejected(tag) => out.push_str(&format!(
                " \u{b7} Admin key rejected ({tag} key) \u{b7} needs an admin or org-scoped key \u{b7} tell {who}: fix my admin key"
            )),
            KeyNote::Individual => {
                out.push_str(" \u{b7} Admin API not available on this account \u{b7} using the ledger")
            }
            KeyNote::Offline => out.push_str(" \u{b7} Anthropic cost API unreachable"),
        }
        if self.active > 0 {
            out.push_str(&format!(
                " \u{b7} up to ${:.2} still running",
                self.running_caps
            ));
        }
        if let Some(age) = self.stale {
            out.push_str(&format!(" \u{b7} spend as of {}", ago(age)));
        }
        if self.dup {
            out.push_str(" \u{b7} 2 keychain entries; using the admin one");
        }
        out
    }
    /// The API lane's own line: what it spent today and in seven days (the ledger's rows), and
    /// the workers running now with the most they may still spend. `None` when no source is set.
    pub fn lane_row(&self) -> Option<String> {
        if self.unconfigured {
            return None;
        }
        let running = match self.active {
            0 => "no workers running".to_owned(),
            n => format!(
                "{n} worker{} running (up to ${:.2})",
                if n == 1 { "" } else { "s" },
                self.running_caps
            ),
        };
        Some(format!(
            "API lane \u{b7} ${:.2} spent today \u{b7} ${:.2} in 7 days \u{b7} {running}",
            self.today, self.week
        ))
    }
    /// The usage headline when the credit runs out soon: its words and its colour. Amber from
    /// under three days, red from under one.
    pub fn headline(&self) -> Option<(String, &'static str)> {
        let days = self.days().filter(|d| *d < WARN_DAYS)?;
        let text = if days <= 0. {
            "API credit is used up".to_owned()
        } else {
            format!("API credit runs out in {}", span(days))
        };
        Some((text, if days < 1. { "red" } else { "amber" }))
    }
}

/// "just now", "12 min ago", "2 h ago", "3 days ago".
fn ago(secs: f64) -> String {
    match secs {
        s if s < 60. => "just now".into(),
        s if s < 3600. => format!("{} min ago", (s / 60.).round() as i64),
        s if s < 86400. => format!("{} h ago", (s / 3600.).round() as i64),
        s => format!("{} days ago", (s / 86400.).round() as i64),
    }
}

/// "about 2 days", "about 1 day", "less than a day".
fn span(days: f64) -> String {
    if days < 1. {
        return "less than a day".into();
    }
    let n = days.round() as i64;
    format!("about {n} day{}", if n == 1 { "" } else { "s" })
}
fn money_a_day(x: f64) -> String {
    if x >= 10. {
        format!("{x:.1}")
    } else {
        format!("{x:.2}")
    }
}

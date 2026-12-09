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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::fs;

    const NOW: f64 = 1792320000.;

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/companion/api-lanes")
    }
    /// A copy of the fixture to add live files to.
    fn copy() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in ["credit.json", "ledger.jsonl"] {
            fs::copy(fixture().join(f), d.path().join(f)).unwrap();
        }
        d
    }

    #[test]
    fn the_lane_row_gives_today_the_week_and_the_running_workers_with_their_caps() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        fs::write(
            p.join("credit.json"),
            r#"{"amount": 50, "since": "2020-01-01"}"#,
        )
        .unwrap();
        let rows = [(NOW - 100., 2.), (NOW - 2. * 86400., 3.)];
        let ledger: String = rows
            .iter()
            .map(|(ts, cost)| format!("{{\"ts\":{ts},\"cost\":{cost}}}\n"))
            .collect();
        fs::write(p.join("ledger.jsonl"), ledger).unwrap();
        let idle = read_in(p, NOW, &Utc).unwrap();
        assert_eq!((idle.today, idle.week), (2., 5.));
        assert_eq!(
            idle.lane_row().unwrap(),
            "API lane \u{b7} $2.00 spent today \u{b7} $5.00 in 7 days \u{b7} no workers running"
        );
        fs::create_dir_all(p.join("live")).unwrap();
        let live = format!(
            "{{\"run\":\"x\",\"pid\":{},\"workers\":{{\"a\":{{\"state\":\"running\",\"cap\":4}},\"b\":{{\"state\":\"running\",\"cap\":1.5}}}}}}",
            std::process::id()
        );
        fs::write(p.join("live/x.json"), live).unwrap();
        let busy = read_in(p, NOW, &Utc).unwrap();
        assert!(busy
            .lane_row()
            .unwrap()
            .ends_with("2 workers running (up to $5.50)"));
        assert!(busy.row().contains("left by ledger"));
    }

    fn month(spend: Option<f64>) -> Monthly {
        Monthly {
            spend,
            tier_cap: None,
            configured_cap: false,
            configured_tier: None,
            configured_auto_reload: None,
            reset: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            has_report: false,
            ledger_estimate: spend.is_some(),
            stale: None,
        }
    }

    #[test]
    fn a_user_with_no_api_source_gets_the_pointer_or_nothing_never_unavailable_rows() {
        // An empty home: no credit.json, no ledger, no account file.
        let home = tempfile::tempdir().unwrap();
        let usage = read_live(&home.path().join("api-lanes"), home.path(), NOW);
        assert!(rows(usage.credit.as_ref(), usage.monthly.as_ref()).is_empty());
        let empty = month(None);
        assert!(rows(None, Some(&empty)).is_empty());
        let pointer = Credit {
            unconfigured: true,
            ..Default::default()
        };
        assert_eq!(rows(Some(&pointer), Some(&empty)), vec![pointer.row()]);
        // Month spend with no credit.json (an admin key, or ledger rows) keeps its rows.
        let spent = rows(None, Some(&month(Some(4.))));
        assert_eq!(spent.len(), 3);
        assert_eq!(spent[0], "API credit balance unavailable");
        assert!(spent[1].starts_with("API month $4.00 spent"));
    }

    #[test]
    fn the_pointer_waits_until_the_admin_cache_finds_no_admin_key() {
        use crate::companion::admin_cost::State;
        let empty = month(None);
        assert!(nothing_set_up(Some(&empty), Some(&State::Missing)));
        assert!(nothing_set_up(None, Some(&State::Missing)));
        assert!(!nothing_set_up(Some(&empty), None));
        assert!(!nothing_set_up(Some(&empty), Some(&State::Offline)));
        assert!(!nothing_set_up(Some(&empty), Some(&State::Connected)));
        assert!(!nothing_set_up(
            Some(&month(Some(1.))),
            Some(&State::Missing)
        ));
    }

    #[test]
    fn a_screen_with_no_api_source_points_to_the_setup_step_and_has_no_lane_row() {
        let none = Credit {
            unconfigured: true,
            ..Default::default()
        };
        assert!(none.row().contains("csr-engine companion api setup"));
        assert_eq!(none.lane_row(), None);
        assert_eq!(none.headline(), None);
    }

    #[test]
    fn account_snapshot_is_an_optional_labelled_fallback() {
        let home = tempfile::tempdir().unwrap();
        let ledger = home.path().join("api-lanes");
        let use_without = read_live(&ledger, home.path(), NOW).monthly.unwrap();
        assert!(use_without.tier_cap.is_none());
        assert_eq!(
            use_without.billing_row(),
            "API auto-reload unknown · Claude Console Billing"
        );
        let config = home.path().join(".claude-self-reflect");
        fs::create_dir(&config).unwrap();
        fs::write(
            config.join("api-account.json"),
            r#"{"tier":"Build","monthly_tier_cap_usd":975.25,"auto_reload":false}"#,
        )
        .unwrap();
        let configured = read_live(&ledger, home.path(), NOW).monthly.unwrap();
        assert_eq!(configured.tier_cap, Some(975.25));
        assert!(configured.configured_cap);
        assert!(configured.row().contains("Build tier (configured)"));
        assert_eq!(configured.billing_row(), "API auto-reload off (configured)");

        let mut provider_month = use_without;
        provider_month.tier_cap = Some(500.);
        let merged = with_account(provider_month, read_account(home.path()));
        assert_eq!(merged.tier_cap, Some(500.));
        assert!(!merged.configured_cap);
    }

    #[test]
    fn the_sums_are_the_ones_lanes_py_makes_on_the_same_files() {
        // Pinned from `lanes.summary()` with `now` fixed at 1792320000 and TZ=UTC on this
        // fixture: credit_left 188.25, week 21.75, active 0.
        let c = read_in(&fixture(), NOW, &Utc).unwrap();
        assert_eq!(c.left, 188.25);
        assert_eq!(c.week, 21.75);
        assert_eq!((c.active, c.running_caps), (0, 0.));
    }

    #[test]
    fn and_so_are_they_when_lanes_py_itself_is_here() {
        let lanes = PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".claude/skills/api-lanes/scripts/lanes.py");
        let Ok(out) = std::process::Command::new("python3")
            .arg("-I")
            .arg("-c")
            .arg("import sys,json;sys.path.insert(0,sys.argv[1]);import lanes;lanes.now=lambda:1792320000;s=lanes.summary();print(json.dumps([s['credit_left'],s['week'],s['active']]))")
            .arg(lanes.parent().unwrap_or(Path::new("/")))
            .env("TZ", "UTC")
            .env("API_LANES_HOME", fixture())
            .output()
        else {
            return;
        };
        if !lanes.exists() || !out.status.success() {
            return;
        }
        let want: Vec<f64> = serde_json::from_slice(&out.stdout).unwrap();
        let c = read_in(&fixture(), NOW, &Utc).unwrap();
        assert_eq!(want, [c.left, c.week, c.active as f64]);
    }

    #[test]
    fn the_row_names_what_is_left_the_pace_and_the_days() {
        let c = Credit {
            left: 29.23,
            active: 0,
            running_caps: 0.,
            week: 94.63,
            ..Default::default()
        };
        assert_eq!(
            c.row(),
            "API credit $29.23 left by ledger · about 2 days at this week's pace ($13.5/day)"
        );
        let c = read_in(&fixture(), NOW, &Utc).unwrap();
        assert_eq!(
            c.row(),
            "API credit $188.25 left by ledger · about 61 days at this week's pace ($3.11/day)"
        );
    }

    #[test]
    fn running_workers_add_their_caps_and_the_days_count_from_the_floor() {
        let c = Credit {
            left: 29.23,
            active: 2,
            running_caps: 12.,
            week: 94.63,
            ..Default::default()
        };
        assert_eq!(c.floor(), 17.23);
        assert_eq!(
            c.row(),
            "API credit $29.23 left by ledger · about 1 day at this week's pace ($13.5/day) · up to $12.00 still running"
        );
    }

    #[test]
    fn live_files_of_a_living_runner_count_and_a_dead_runners_do_not() {
        let d = copy();
        fs::create_dir(d.path().join("live")).unwrap();
        let me = std::process::id();
        fs::write(
            d.path().join("live/mine.json"),
            serde_json::json!({"pid":me,"run":"r","workers":{
                "a":{"state":"running","cap":5.0},"b":{"state":"done","cap":9.0},"c":{"state":"running","cap":2.5}}})
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.path().join("live/dead.json"),
            serde_json::json!({"pid":999999,"run":"r2","workers":{"z":{"state":"running","cap":50.0}}}).to_string(),
        )
        .unwrap();
        fs::write(d.path().join("live/junk.json"), "{").unwrap();
        let c = read_in(d.path(), NOW, &Utc).unwrap();
        assert_eq!((c.active, c.running_caps), (2, 7.5));
        assert_eq!(c.floor(), 188.25 - 7.5);
    }

    #[test]
    fn under_three_days_the_headline_says_so_in_amber_and_under_one_in_red() {
        let two = Credit {
            left: 29.23,
            active: 0,
            running_caps: 0.,
            week: 94.63,
            ..Default::default()
        };
        assert_eq!(
            two.headline(),
            Some(("API credit runs out in about 2 days".into(), "amber"))
        );
        let less = Credit {
            left: 5.,
            active: 0,
            running_caps: 0.,
            week: 94.63,
            ..Default::default()
        };
        assert_eq!(
            less.headline(),
            Some(("API credit runs out in less than a day".into(), "red"))
        );
        let plenty = Credit {
            left: 188.25,
            active: 0,
            running_caps: 0.,
            week: 21.75,
            ..Default::default()
        };
        assert_eq!(plenty.headline(), None);
        let spent = Credit {
            left: -1.,
            active: 0,
            running_caps: 0.,
            week: 10.,
            ..Default::default()
        };
        assert_eq!(
            spent.headline(),
            Some(("API credit is used up".into(), "red"))
        );
    }

    #[test]
    fn no_spend_in_seven_days_shows_no_days_figure_and_no_warning() {
        let c = Credit {
            left: 29.23,
            active: 0,
            running_caps: 0.,
            week: 0.,
            ..Default::default()
        };
        assert_eq!(c.days(), None);
        assert_eq!(
            c.row(),
            "API credit $29.23 left by ledger · no spend in 7 days"
        );
        assert_eq!(c.headline(), None);
        // The fixture's ledger is old news a week on.
        let later = read_in(&fixture(), NOW + 8. * 86400., &Utc).unwrap();
        assert_eq!(later.week, 0.);
        assert!(later.row().ends_with("· no spend in 7 days"));
    }

    #[test]
    fn a_missing_or_broken_credit_file_hides_the_row() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(read_in(d.path(), NOW, &Utc), None);
        fs::write(d.path().join("credit.json"), "{").unwrap();
        assert_eq!(read_in(d.path(), NOW, &Utc), None);
        fs::write(d.path().join("credit.json"), "{\"amount\": 0}").unwrap();
        assert_eq!(read_in(d.path(), NOW, &Utc), None);
        assert_eq!(read_in(&d.path().join("nope"), NOW, &Utc), None);
    }

    #[test]
    fn the_base_is_credit_json_so_a_top_up_changes_only_the_amount() {
        let d = copy();
        fs::write(
            d.path().join("credit.json"),
            "{\"amount\": 300.0, \"since\": \"2026-10-16\"}",
        )
        .unwrap();
        assert_eq!(read_in(d.path(), NOW, &Utc).unwrap().left, 288.25);
        // A new base date drops the rows before it.
        fs::write(
            d.path().join("credit.json"),
            "{\"amount\": 300.0, \"since\": \"2026-10-18\"}",
        )
        .unwrap();
        assert_eq!(read_in(d.path(), NOW, &Utc).unwrap().left, 300. - 1.25);
    }

    #[test]
    fn the_console_reading_gives_the_wallet_and_the_states_that_need_the_user() {
        use super::super::console_balance::{Balance, Reading, State, SETUP};
        let r = |state, age: Option<f64>, balance: bool| Reading {
            state,
            org: "Acme".into(),
            balance: balance.then(|| Balance {
                minor: 1842,
                exponent: 2,
                currency: "USD".into(),
                promo_minor: 500,
            }),
            age,
        };
        let ok = ConsoleNote::of(&r(State::Connected, Some(60.), true));
        assert_eq!(ok.dollars, Some(18.42));
        assert_eq!(ok.detail.as_deref(), Some("incl. promo $5.00 \u{b7} Acme"));
        assert_eq!(ok.needs, None);
        let expired = ConsoleNote::of(&r(State::Expired, None, false));
        assert_eq!(expired.dollars, None);
        assert_eq!(
            expired.needs,
            Some(format!("Console session expired. Run: {SETUP}"))
        );
        // A failed ask with a young figure shows it with its age and asks nothing of the user;
        // with an old figure it shows nothing and says so.
        let young = ConsoleNote::of(&r(State::Offline, Some(720.), true));
        assert!(young.needs.is_none() && young.dollars == Some(18.42));
        assert!(young.detail.unwrap().ends_with("12 min old"));
        let old = ConsoleNote::of(&r(State::Offline, Some(4000.), true));
        assert!(old.dollars.is_none() && old.needs.unwrap().ends_with(SETUP));
        assert_eq!(ConsoleNote::of(&Reading::default()), ConsoleNote::default());
    }

    #[test]
    fn the_live_read_puts_the_wallet_and_the_account_limits_on_the_credit() {
        use super::super::console_balance::{self as cb, Balance, Cache, Pin, State};
        use crate::bridge::api_limits::{self, Limit, Limits};
        let home = tempfile::tempdir().unwrap();
        let lanes = home.path().join("api-lanes");
        fs::create_dir_all(&lanes).unwrap();
        fs::write(
            lanes.join("credit.json"),
            r#"{"amount": 200, "since": "2020-01-01"}"#,
        )
        .unwrap();
        // No Console reading and no limits read yet: the ledger's credit, no wallet, no rows.
        let plain = read_live(&lanes, home.path(), NOW).credit.unwrap();
        assert_eq!(plain.console, ConsoleNote::default());
        assert!(plain.limits.is_empty());
        assert_eq!(plain.left, 200.);
        let pin = Pin {
            uuid: "org-1".into(),
            name: "Acme".into(),
        };
        cb::save_pin(home.path(), &pin).unwrap();
        cb::write_cache(
            home.path(),
            &Cache {
                attempted_at: NOW - 60.,
                fetched_at: NOW - 60.,
                state: State::Connected,
                org_uuid: "org-1".into(),
                org_name: "Acme".into(),
                balance: Some(Balance {
                    minor: 1842,
                    exponent: 2,
                    currency: "USD".into(),
                    promo_minor: 0,
                }),
            },
        )
        .unwrap();
        let keep = home.path().join(".claude-self-reflect/csr-companion");
        let one = Limit {
            limit: Some(4_000),
            remaining: None,
            reset: None,
        };
        api_limits::record(
            &keep,
            &Limits {
                at: NOW - 7_200.,
                model: "claude-haiku-5-5".into(),
                requests: one,
                ..Default::default()
            },
        )
        .unwrap();
        let credit = read_live(&lanes, home.path(), NOW).credit.unwrap();
        assert_eq!(credit.left, 18.42);
        assert_eq!(credit.console.dollars, Some(18.42));
        assert_eq!(credit.limits.len(), 2);
        assert!(credit.limits[0].starts_with("Account limits, read 2 h ago"));
        assert_eq!(credit.limits[1], "Requests 4,000");
    }

    #[test]
    fn the_folder_is_the_env_var_else_the_home_default() {
        let home = Path::new("/h");
        assert_eq!(dir(home, None), PathBuf::from("/h/.agents/api-lanes"));
        assert_eq!(
            dir(home, Some("".into())),
            PathBuf::from("/h/.agents/api-lanes")
        );
        assert_eq!(dir(home, Some("/x".into())), PathBuf::from("/x"));
    }
}

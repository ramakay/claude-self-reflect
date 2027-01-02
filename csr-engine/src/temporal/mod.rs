use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, Utc};

use crate::import::ConversationChunk;

/// Parse a timestamp string that may or may not have a timezone designator.
/// Handles RFC 3339 (with `Z` or offset) and bare ISO 8601 (assumes UTC).
pub fn parse_timestamp(s: &str) -> Option<DateTime<Utc>> {
    // Try RFC 3339 first (has timezone like Z or +00:00)
    if let Ok(ts) = s.parse::<DateTime<Utc>>() {
        return Some(ts);
    }
    // Fall back to NaiveDateTime (no timezone, assume UTC)
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(naive.and_utc());
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
        return Some(naive.and_utc());
    }
    // SQLite datetime('now') shape: space separator, no zone (still UTC).
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(naive.and_utc());
    }
    None
}

/// Parse a natural language or ISO time expression into a (start, end) UTC range.
pub fn parse_time_expression(expr: &str) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    parse_time_expression_at(expr, Utc::now())
}

/// [`parse_time_expression`] as of `now`, so a window can be pinned to a date.
pub fn parse_time_expression_at(
    expr: &str,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    let today_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("midnight is always valid")
        .and_utc();
    let expr = expr.trim().to_lowercase();

    match expr.as_str() {
        "today" => Ok((today_start, now)),
        "yesterday" => {
            let start = today_start - Duration::days(1);
            Ok((start, today_start))
        }
        "this week" => {
            let days_since_monday = now.weekday().num_days_from_monday() as i64;
            let start = today_start - Duration::days(days_since_monday);
            Ok((start, now))
        }
        "last week" => {
            let days_since_monday = now.weekday().num_days_from_monday() as i64;
            let this_monday = today_start - Duration::days(days_since_monday);
            let last_monday = this_monday - Duration::days(7);
            Ok((last_monday, this_monday))
        }
        "this month" => {
            let start = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
                .expect("first of month is always valid")
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc();
            Ok((start, now))
        }
        "last month" => {
            let this_month_start = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc();
            let last_month = if now.month() == 1 {
                NaiveDate::from_ymd_opt(now.year() - 1, 12, 1)
            } else {
                NaiveDate::from_ymd_opt(now.year(), now.month() - 1, 1)
            };
            let start = last_month
                .expect("first of previous month is always valid")
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc();
            Ok((start, this_month_start))
        }
        _ => parse_dynamic_expression(&expr, now, today_start),
    }
}

fn parse_dynamic_expression(
    expr: &str,
    now: DateTime<Utc>,
    today_start: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    // "past N hours/days/weeks/months" / "last N hours/days/weeks/months"
    for prefix in &["past ", "last "] {
        if let Some(rest) = expr.strip_prefix(prefix) {
            if let Some(n_str) = rest
                .strip_suffix(" hours")
                .or_else(|| rest.strip_suffix(" hour"))
            {
                if let Ok(n) = n_str.trim().parse::<i64>() {
                    let n = n.clamp(0, 24 * 366 * 100);
                    return Ok((now - Duration::hours(n), now));
                }
            }
            if let Some(n_str) = rest.strip_suffix(" days") {
                if let Ok(n) = n_str.trim().parse::<i64>() {
                    return Ok((now - Duration::days(n.clamp(0, 366 * 100)), now));
                }
            }
            if let Some(n_str) = rest.strip_suffix(" weeks") {
                if let Ok(n) = n_str.trim().parse::<i64>() {
                    return Ok((now - Duration::weeks(n.clamp(0, 53 * 100)), now));
                }
            }
            if let Some(n_str) = rest
                .strip_suffix(" months")
                .or_else(|| rest.strip_suffix(" month"))
            {
                if let Ok(n) = n_str.trim().parse::<u32>() {
                    let n = n.min(1200); // Cap at 100 years to prevent DoS
                    let total_months = now.year() * 12 + now.month() as i32 - 1 - n as i32;
                    let year = total_months.div_euclid(12);
                    let month = (total_months.rem_euclid(12) + 1) as u32;
                    let start = NaiveDate::from_ymd_opt(year, month, 1)
                        .unwrap_or_else(|| now.date_naive())
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc();
                    return Ok((start, now));
                }
            }
        }
    }

    // "N hours ago": the hour-wide window ending N hours back.
    if let Some(rest) = expr
        .strip_suffix(" hours ago")
        .or_else(|| expr.strip_suffix(" hour ago"))
    {
        if let Ok(n) = rest.trim().parse::<i64>() {
            let n = n.clamp(0, 24 * 366 * 100);
            let start = now - Duration::hours(n);
            return Ok((start, start + Duration::hours(1)));
        }
    }

    // "N days ago"
    if let Some(rest) = expr.strip_suffix(" days ago") {
        if let Ok(n) = rest.trim().parse::<i64>() {
            let target = today_start - Duration::days(n.clamp(0, 366 * 100));
            let end = target + Duration::days(1);
            return Ok((target, end));
        }
    }

    // ISO 8601 datetime (RFC 3339)
    if let Ok(ts) = DateTime::parse_from_rfc3339(expr) {
        return Ok((ts.with_timezone(&Utc), now));
    }

    // ISO date (YYYY-MM-DD)
    if let Ok(date) = NaiveDate::parse_from_str(expr, "%Y-%m-%d") {
        let start = date
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_utc();
        let end = date
            .succ_opt()
            .ok_or_else(|| anyhow!("Date is outside the supported range"))?
            .and_hms_opt(0, 0, 0)
            .expect("midnight is always valid")
            .and_utc();
        return Ok((start, end));
    }

    Err(anyhow!("Could not parse time expression: '{}'", expr))
}

/// Format a timestamp as relative time (e.g., "2 hours ago", "yesterday").
pub fn format_relative_time(ts: &DateTime<Utc>) -> String {
    let now = Utc::now();
    format_relative_time_at(ts, &now)
}

/// Format a timestamp relative to an injected clock. Future timestamps are
/// rendered as `in 2h`; past timestamps retain the established `2h ago` form.
pub(crate) fn format_relative_time_at(ts: &DateTime<Utc>, now: &DateTime<Utc>) -> String {
    if *ts > *now {
        let diff = *ts - *now;
        let hours = diff.num_hours();
        let days = diff.num_days();

        return if hours < 1 {
            let mins = diff.num_minutes();
            if mins < 1 {
                "just now".to_string()
            } else {
                format!("in {}m", mins)
            }
        } else if hours < 24 {
            format!("in {}h", hours)
        } else if days == 1 {
            "tomorrow".to_string()
        } else if days < 7 {
            format!("in {}d", days)
        } else if days < 30 {
            format!("in {}w", days / 7)
        } else {
            format!("in {}mo", days / 30)
        };
    }

    let diff = *now - *ts;
    let hours = diff.num_hours();
    let days = diff.num_days();

    if hours < 1 {
        let mins = diff.num_minutes();
        if mins < 1 {
            "just now".to_string()
        } else {
            format!("{}m ago", mins)
        }
    } else if hours < 24 {
        format!("{}h ago", hours)
    } else if days == 1 {
        "yesterday".to_string()
    } else if days < 7 {
        format!("{}d ago", days)
    } else if days < 30 {
        format!("{}w ago", days / 7)
    } else {
        format!("{}mo ago", days / 30)
    }
}

/// Group chunks by time period. Returns ordered map of period key → chunks.
pub fn group_chunks_by_period<'a>(
    chunks: &'a [ConversationChunk],
    granularity: &str,
) -> BTreeMap<String, Vec<&'a ConversationChunk>> {
    let mut groups: BTreeMap<String, Vec<&ConversationChunk>> = BTreeMap::new();

    for chunk in chunks {
        let key = if let Some(ts) = parse_timestamp(&chunk.timestamp) {
            match granularity {
                "hour" => ts.format("%Y-%m-%d %H:00").to_string(),
                "day" => ts.format("%Y-%m-%d").to_string(),
                "week" => {
                    let iso_week = ts.iso_week();
                    format!("{}-W{:02}", iso_week.year(), iso_week.week())
                }
                "month" => ts.format("%Y-%m").to_string(),
                _ => ts.format("%Y-%m-%d").to_string(),
            }
        } else {
            "unknown".to_string()
        };

        groups.entry(key).or_default().push(chunk);
    }

    groups
}

mod window;
pub use window::{describe_window, next_wider_expression};

#[cfg(test)]
mod window_tests;

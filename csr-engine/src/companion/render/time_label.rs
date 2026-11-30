//! A timeline row's time label (moved out of `instrument.rs`, which is over the 2,000-line cap).

/// A timeline row's time against `now`, in `tz`: "just now" under a minute, "N min ago" under an
/// hour, "HH:MM" on the same local day, else "Mon D HH:MM".
pub fn time_label_in<Tz: chrono::TimeZone>(at: f64, now: f64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let ago = now - at;
    if ago < 60. {
        return "just now".into();
    }
    if ago < 3600. {
        return format!("{} min ago", (ago / 60.).floor() as i64);
    }
    let Some(then) = tz.timestamp_opt(at.floor() as i64, 0).single() else {
        return String::new();
    };
    let today = tz.timestamp_opt(now.floor() as i64, 0).single();
    if today.is_some_and(|t| t.date_naive() == then.date_naive()) {
        then.format("%H:%M").to_string()
    } else {
        then.format("%b %-d %H:%M").to_string()
    }
}
pub fn time_label(at: f64, now: f64) -> String {
    time_label_in(at, now, &chrono::Local)
}

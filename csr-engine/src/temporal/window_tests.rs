use super::*;
use chrono::TimeZone;

fn on_17_november() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 18, 30, 0).unwrap()
}

#[test]
fn last_month_is_the_previous_calendar_month_and_the_header_says_so() {
    let now = on_17_november();
    let (start, end) = parse_time_expression_at("last month", now).unwrap();
    assert_eq!(start, Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap());
    assert_eq!(end, Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap());
    // A session of 2 November is outside it.
    let session = Utc.with_ymd_and_hms(2026, 11, 2, 9, 0, 0).unwrap();
    assert!(session >= end);
    let text = describe_window(Some("Last Month"), &start, &end);
    assert!(
        text.starts_with("2026-10-01T00:00:00Z to 2026-11-01T00:00:00Z UTC"),
        "{text}"
    );
    assert!(text.contains("previous calendar month"), "{text}");
    assert!(text.contains("nothing after the end is searched"), "{text}");
    assert!(
        !text.contains('\''),
        "no quote mark in an attribute: {text}"
    );
}

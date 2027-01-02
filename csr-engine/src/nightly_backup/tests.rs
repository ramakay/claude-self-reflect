use super::*;

fn at(hhmm: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-11-29T{hhmm}:00-08:00")).unwrap()
}

#[test]
fn wakes_after_the_due_time_and_catches_up_across_midnight_once() {
    let time = NaiveTime::from_hms_opt(3, 30, 0).unwrap();
    let yesterday = at("03:29").date_naive().pred_opt().unwrap();
    let today = at("03:29").date_naive();
    assert_eq!(due(at("03:29").naive_local(), time, today, None), None);
    assert_eq!(
        due(at("06:18").naive_local(), time, today, None),
        Some(today)
    );
    assert_eq!(
        due(at("06:18").naive_local(), time, today, Some(today)),
        None
    );
    assert_eq!(
        due(at("02:15").naive_local(), time, yesterday, None),
        Some(yesterday)
    );
    assert_eq!(
        due(at("02:15").naive_local(), time, yesterday, Some(yesterday)),
        None
    );
}

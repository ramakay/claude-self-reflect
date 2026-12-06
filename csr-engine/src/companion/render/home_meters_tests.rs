use super::*;

fn meter(left: f64, amount: Option<f64>, today: f64) -> ApiMeter {
    ApiMeter {
        left,
        amount,
        today,
        active: 0,
    }
}

#[test]
fn the_api_row_says_the_credit_left_and_today_and_its_bar_is_the_share_spent() {
    let (words, spent) = api_label(&meter(42., Some(200.), 98.), |_| true);
    assert_eq!(words, "API \u{b7} $42 left \u{b7} $98 today");
    assert_eq!(spent, Some(0.79));
    // A narrow row keeps the credit left.
    let (words, _) = api_label(&meter(42., Some(200.), 98.), |s| s.len() <= 20);
    assert_eq!(words, "API \u{b7} $42 left");
    // Under $10 the cents show; an overspent credit reads $0 and a full bar.
    let (words, _) = api_label(&meter(4.2, Some(200.), 0.), |_| true);
    assert_eq!(words, "API \u{b7} $4.20 left \u{b7} $0.00 today");
    let (words, spent) = api_label(&meter(-3., Some(200.), 1.), |_| true);
    assert!(words.starts_with("API \u{b7} $0.00 left"));
    assert_eq!(spent, Some(1.));
    // No credit amount on record: no share, never a made-up one.
    assert_eq!(api_label(&meter(42., None, 1.), |_| true).1, None);
}

#[test]
fn the_api_row_is_a_fourth_text_row_and_a_fourth_height_step_only_with_an_api_source() {
    let weekly = [None; 3];
    let none = text_lines(weekly, None, 0.);
    assert_eq!(none.len(), 3);
    let api = Some(meter(42., Some(200.), 98.));
    let with = text_lines(weekly, api, 0.);
    assert_eq!(with.len(), 4);
    assert_eq!(with[..3], none[..]);
    assert_eq!(with[3], "API \u{b7} $42 left \u{b7} $98 today");
    assert_eq!(min_height(api) - min_height(None), MIN_PITCH);
    assert_eq!(roomy_height(api) - roomy_height(None), ROOMY_PITCH);
}

#[test]
fn the_api_meter_comes_from_the_credit_the_usage_card_reads_and_not_without_a_source() {
    use serde_json::json;
    let data = json!({"api_credit": {
        "left": 18.42, "amount": 200., "active": 1, "running_caps": 3.,
        "week": 9., "today": 2.5}});
    let a = ApiMeter::of(&data).expect("a credit is on record");
    assert_eq!(
        (a.left, a.amount, a.today, a.active),
        (18.42, Some(200.), 2.5, 1)
    );
    // No API source set up, or no reading at all: no row.
    let off = json!({"api_credit": {"left": 0., "active": 0, "running_caps": 0.,
        "week": 0., "unconfigured": true}});
    assert_eq!(ApiMeter::of(&off), None);
    assert_eq!(ApiMeter::of(&json!({})), None);
}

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
    let none = text_lines(weekly, (None, None), None, 0.);
    assert_eq!(none.len(), 3);
    let api = Some(meter(42., Some(200.), 98.));
    let with = text_lines(weekly, (None, None), api, 0.);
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

#[test]
fn gemini_meter_surfaces_both_windows_and_uses_tightest_fill_and_reset() {
    let now = 1_800_000_000.;
    let gauge = |left_pct: f64, age_seconds: f64, resets_in: Option<f64>| BridgeGauge {
        percent: 100. - left_pct,
        age_seconds,
        resets_at: resets_in.map(|s| now + s),
    };

    // Dual-window: weekly 31% left (resets in 3d), 5h 99% left (resets in 4h).
    // Tighter window is weekly -> 31% bar fill and 3d reset countdown.
    let week = Some(gauge(30.79, 60., Some(3. * 86400.)));
    let five = Some(gauge(99.37, 60., Some(4. * 3600.)));
    let (text, fill, stale, missing) = gemini_label_for(week, five, now, |_| true);
    assert_eq!(
        text,
        "Gemini · 31% week left · 99% 5h left · week resets in 3d 0h"
    );
    assert!((fill - 30.79).abs() < 1e-6);
    assert!(!stale);
    assert!(!missing);

    // Narrow width fallbacks keep both windows before trimming further.
    let short_expected = "Gemini · 31% week left · 99% 5h left · week resets in 3d";
    let (short_reset, _, _, _) =
        gemini_label_for(week, five, now, |s| s.len() <= short_expected.len());
    assert_eq!(short_reset, short_expected);
    let compact_expected = "Gemini · 31% week left · 99% 5h left · week reset 3d";
    let (compact_reset, _, _, _) =
        gemini_label_for(week, five, now, |s| s.len() <= compact_expected.len());
    assert_eq!(compact_reset, compact_expected);
    let bare_expected = "Gemini · 31% week left · 99% 5h left";
    let (bare_short, _, _, _) =
        gemini_label_for(week, five, now, |s| s.len() <= bare_expected.len());
    assert_eq!(bare_short, bare_expected);
    let ultra_expected = "Gemini · 31% wk · 99% 5h";
    let (ultra_narrow, _, _, _) =
        gemini_label_for(week, five, now, |s| s.len() <= ultra_expected.len());
    assert_eq!(ultra_narrow, ultra_expected);

    // Tighter 5h window: weekly 85% left, 5h 12% left -> 12% bar fill and 5h reset countdown.
    let loose_w = Some(gauge(85., 60., Some(5. * 86400.)));
    let tight_5 = Some(gauge(12., 60., Some(2. * 3600.)));
    let (tight_text, tight_fill, _, _) = gemini_label_for(loose_w, tight_5, now, |_| true);
    assert_eq!(
        tight_text,
        "Gemini · 85% week left · 12% 5h left · 5h resets in 2h"
    );
    assert_eq!(tight_fill, 12.);

    // Stale dual reading marks old minutes.
    let stale_w = Some(gauge(31., 3900., Some(3. * 86400.)));
    let (stale_text, _, is_stale, _) = gemini_label_for(stale_w, five, now, |_| true);
    assert_eq!(stale_text, "Gemini · 31% week left · 99% 5h left · 65m old");
    assert!(is_stale);

    // Single-bucket weekly preserves legacy phrasing; 5h-only works; none says no reading.
    let lines = text_lines([None, None, week], (None, None), None, now);
    assert_eq!(lines[2], "Gemini · 31% of the week left · resets in 3d 0h");
    let lines_5h_only = text_lines([None, None, None], (five, None), None, now);
    assert_eq!(lines_5h_only[2], "Gemini · 99% of 5h left · resets in 4h");
    let lines_none = text_lines([None, None, None], (None, None), None, now);
    assert_eq!(lines_none[2], "Gemini · no reading");
}

#[test]
fn a_signed_out_gemini_row_says_so_and_how_to_sign_in() {
    let why = ["signed out", "run agy to sign in"].map(String::from);
    let lines = text_lines([None; 3], (None, Some(&why)), None, 0.);
    assert_eq!(lines[2], "Gemini: signed out · run agy to sign in");
    let narrow = gemini_row(None, (None, Some(&why)), 0., |s| s.len() < 25);
    assert_eq!(narrow, ("Gemini: signed out".to_owned(), 0., false, true));
}

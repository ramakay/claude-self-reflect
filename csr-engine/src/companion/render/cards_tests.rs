use super::*;
use serde_json::json;

#[test]
fn a_quota_over_its_limit_is_labelled_with_the_measured_percent_and_drawn_full() {
    let q = json!({"code": "5H", "used": 125., "sev": "red", "pace": 0.30001});
    let bar = quota_bar(&q, 0.).unwrap();
    assert_eq!(bar.percent, 125);
    assert_eq!(bar.share, 1.);
    let g = json!({"ctx": {"tokens": 1_250_000., "size": 1_000_000.}});
    assert_eq!(ctx_moon(&g).unwrap().percent, 125);
    // an idle refresh moves the pace and the cache's seconds, not the card
    let q2 = json!({"code": "5H", "used": 125., "sev": "red", "pace": 0.30003});
    assert_eq!(quota_bar(&q2, 0.), Some(bar));
    let cache = |left: f64| cache_card_of(&json!({"left": left, "ttl": 3600.}));
    assert_eq!(cache(3421.), cache(3423.));
    // a 1h cache the clock puts at 3610 s left, then 3607: the gauge's ttl follows the left
    let warm = |now: f64| {
        let g = masthead::cache_info(
            &json!({"warm": true, "ttl": "1h", "expires_at": 13610.}),
            now,
        );
        cache_card_of(&g)
    };
    assert!(warm(10000.).is_some());
    assert_eq!(warm(10000.), warm(10003.));
}

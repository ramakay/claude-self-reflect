use super::*;
use chrono::Utc;
use serde_json::{json, Value};

fn at(t: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(t).unwrap().timestamp() as f64
}
fn check(id: &str, label: &str, metric: &str, op: &str, threshold: Value, kind: &str) -> Value {
    json!({"id":id,"label":label,"metric":metric,"op":op,"threshold":threshold,"kind":kind})
}

fn samples(rows: &[(&str, Value)]) -> Vec<Sample> {
    let text: String = rows
        .iter()
        .map(|(t, v)| {
            let mut v = v.clone();
            v["t"] = json!(t);
            v.to_string() + "\n"
        })
        .collect();
    parse_samples(&text, "t").unwrap()
}

// ---- words

fn soak_trial() -> Trial {
    let checks = vec![
        check(
            "e",
            "Daemon errors",
            "daemon_errors",
            "==",
            json!(0),
            "latest",
        ),
        {
            let mut c = check(
                "m",
                "Memory trend",
                "rss_mb",
                "<=",
                json!(150),
                "slope_per_hour",
            );
            c["warmup_hours"] = json!(1.0);
            c["min_span_hours"] = json!(0.0);
            c["unit"] = json!("MB/h");
            c
        },
        {
            let mut c = check(
                "p",
                "Prompt hook p95, worst",
                "ph.prompt.1",
                "<=",
                json!(800),
                "max",
            );
            c["unit"] = json!("ms");
            c
        },
        check(
            "r",
            "Replay finished",
            "replay",
            "==",
            json!(true),
            "at_least_by_end",
        ),
        check(
            "d",
            "Dream cycles",
            "dreams",
            ">=",
            json!(1),
            "at_least_by_end",
        ),
    ];
    Trial::from_json(
        &json!({"name":"Combo soak","started_at":"2026-10-27T23:04:50Z","planned_end":"2026-10-28T07:04:50Z",
            "candidate":{"label":"combo","sha":"ac9c24c3"},"source":"monitor.log","checks":checks})
        .to_string(),
    )
    .unwrap()
}
fn soak_rows() -> Vec<Sample> {
    let r = |t: &str, rss: f64, p: f64| {
        (
            t.to_string(),
            json!({"daemon_errors":0,"rss_mb":rss,"ph":{"prompt":[16.0, p, 490.0]},"replay":false,"dreams":0}),
        )
    };
    let rows = [
        r("2026-10-28T00:14:50Z", 6711., 481.1),
        r("2026-10-28T00:24:50Z", 4773., 481.1),
        r("2026-10-28T00:34:50Z", 4730., 481.1),
    ];
    let rows: Vec<(&str, Value)> = rows.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
    samples(&rows)
}

#[test]
fn after_the_end_the_card_gives_the_final_verdict() {
    let mut rows = soak_rows();
    for (i, s) in rows.iter_mut().enumerate() {
        s.row["replay"] = json!(true);
        s.row["dreams"] = json!(i);
    }
    let clean = card(
        &evaluate(&soak_trial(), &rows, at("2026-10-28T08:04:50Z")),
        &Utc,
    );
    assert_eq!(clean.line1, "5 of 5 checks passing · Soak finished clean");
    assert_eq!(clean.line2, "Combo soak · ended 7:04 AM · 1h 0m ago");
    assert_eq!(clean.progress, 1.);
    let mut rows = soak_rows();
    rows[2].row["daemon_errors"] = json!(1);
    let failed = card(
        &evaluate(&soak_trial(), &rows, at("2026-10-28T08:04:50Z")),
        &Utc,
    );
    assert_eq!(
        failed.line1,
        "2 of 5 checks passing · Soak finished: 3 failed"
    );
    assert_eq!(failed.sev, "red");
}

use super::*;

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-09T23:40:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn row(id: usize, fields: &str) -> String {
    format!("2026-11-09T23:00:00Z CSR hook prompt-submit [project]: prompt_id=real-{id} {fields}")
}

#[test]
fn worst_outcome_includes_undecided_between_abstention_and_fallback() {
    let fields = [
        "transport=socket injected=20",
        "transport=socket injected=0 decided=abstain reason=below_floor",
        "transport=ok injected=0",
        "transport=fallback injected=20",
        "transport=unavailable watchdog=1",
    ];
    for (i, better) in fields.iter().enumerate() {
        for (j, worse) in fields.iter().enumerate().skip(i) {
            for log in [
                format!("{}\n{}", row(0, better), row(0, worse)),
                format!("{}\n{}", row(0, worse), row(0, better)),
            ] {
                let report = report_at(&log, now());
                let p = &report.last_72h["project"];
                assert_eq!(p.n, 1);
                assert_eq!(p.answered, u64::from(j < 2));
                assert_eq!(p.delivered, u64::from(j == 0));
                assert_eq!(p.empty, u64::from(j == 1));
                assert_eq!(p.undecided, u64::from(j == 2));
                assert_eq!(p.fallback, u64::from(j == 3));
                assert_eq!(p.timed_out, u64::from(j == 4));
            }
        }
    }
}

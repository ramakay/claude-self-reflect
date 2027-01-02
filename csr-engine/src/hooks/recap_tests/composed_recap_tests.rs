use super::*;

#[test]
fn only_receipts_made_under_the_anchor_are_shown() {
    let done = |claim: &str, receipt: &str| CompletionReceipt {
        claim: claim.into(),
        receipt: receipt.into(),
    };
    // The head line is the intent and what was made under it; what the
    // session made under other asks is `Settled:`, never beside the intent.
    let head = |text: &str| text.lines().next().unwrap().to_string();
    let mut ep = episode();
    ep.todos.clear();
    ep.next_steps = None;
    ep.blockers = None;
    ep.completions = vec![
        done("fix(a): under an earlier ask", "aaaaaaa"),
        done("fix(b): under the anchor", "bbbbbbb"),
        done("fix(c): under a later ask", "ccccccc"),
    ];
    // Only the anchor's own commit stands beside its intent.
    ep.anchor_receipts = Some(vec![1]);
    let got = compose_recap(&ep, &RecapFeeds::empty(), "now").unwrap();
    assert_eq!(
        head(&got),
        "recap [now]: Fix the recap composer. Latest: fix(b): under the anchor (bbbbbbb). [[CSR:RECAP]]"
    );
    assert_eq!(
        got.lines().nth(1),
        Some("Settled: fix(c): under a later ask (ccccccc).")
    );
    // The anchor made none: the head says what was asked and nothing more.
    ep.anchor_receipts = Some(vec![]);
    let got = compose_recap(&ep, &RecapFeeds::empty(), "now").unwrap();
    assert_eq!(
        head(&got),
        "recap [now]: Fix the recap composer. [[CSR:RECAP]]"
    );
    assert_eq!(
        got.lines().nth(1),
        Some("Settled: fix(b): under the anchor (bbbbbbb); fix(c): under a later ask (ccccccc).")
    );
    // An episode stored before the tie was recorded: its receipts are the
    // anchor's own, or they are not shown beside the intent at all.
    ep.anchor_receipts = None;
    ep.completions_untied = true;
    let got = compose_recap(&ep, &RecapFeeds::empty(), "now").unwrap();
    assert_eq!(
        head(&got),
        "recap [now]: Fix the recap composer. [[CSR:RECAP]]"
    );
    ep.completions_untied = false;
    let got = compose_recap(&ep, &RecapFeeds::empty(), "now").unwrap();
    assert!(got.contains("(bbbbbbb); fix(c): under a later ask (ccccccc)"));
    assert!(!got.contains("Settled:"), "{got}");
    // A task the session marked completed reads as the anchor's result.
    ep.completions = vec![done("Write regression tests", "task #3 completed")];
    ep.anchor_receipts = Some(vec![0]);
    assert_eq!(
        compose_recap(&ep, &RecapFeeds::empty(), "now").unwrap(),
        "recap [now]: Fix the recap composer: Write regression tests (task #3 completed). [[CSR:RECAP]]"
    );
    assert_eq!(receipt_kind("todo completed"), ReceiptKind::Task);
    assert_eq!(receipt_kind("task #4 completed"), ReceiptKind::Task);
    assert_eq!(receipt_kind("deadbee"), ReceiptKind::Commit);
}

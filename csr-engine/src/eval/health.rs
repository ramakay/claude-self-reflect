//! Adapts the memory-health measurement into `EvalResult`s for `eval --full`.

use std::time::Instant;

use crate::eval::EvalResult;
use crate::health::page_repeats::PageRepeats;
use crate::health::{HealthRun, MissCause, ProbeGrade, ProbeReport};

const CATEGORY: &str = "memory-health";

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// `Duplicate Rate (Report Only)`, two figures on one line: identical chunk
/// rows in storage (byte-equal content over the whole `chunks` table), and
/// repeated text on result pages (rows of the probe's pages whose normalized
/// text an earlier row of the same page holds). Always non-gating, even when a
/// measurement is unavailable.
pub fn duplicate_rate(run: &Result<HealthRun, String>, pages: &PageRepeats) -> EvalResult {
    let start = Instant::now();
    let name = "Duplicate Rate (Report Only)";
    let stored = match run {
        Err(error) => format!("identical chunk rows in storage unavailable: {error}"),
        Ok(run) => match &run.snapshot.state.duplicates {
            None => "identical chunk rows in storage unavailable: no measurement was recorded"
                .to_string(),
            Some(report) => match report.rate {
                None => {
                    "no chunks in storage; rate not applicable (0 rows, 0 duplicates)".to_string()
                }
                Some(rate) => format!(
                    "identical chunk rows in storage: {} of {} ({:.2}%), {} distinct",
                    report.duplicate_rows,
                    report.total,
                    rate * 100.0,
                    report.distinct
                ),
            },
        },
    };
    let on_pages = match pages.rate() {
        None => "repeated text on result pages: no probe page was read".to_string(),
        Some(rate) => format!(
            "repeated text on result pages after the same-text collapse: {} of {} rows ({:.2}%) over {} probe queries, {} copies left out by the collapse",
            pages.repeats,
            pages.rows,
            rate * 100.0,
            pages.pages,
            pages.collapsed
        ),
    };
    EvalResult::pass(
        name,
        CATEGORY,
        ms(start),
        format!("REPORT ONLY: {stored}; {on_pages}; nothing changed"),
    )
}

fn cause_counts(report: &ProbeReport) -> String {
    let count = |cause: MissCause| report.misses.iter().filter(|m| m.cause == cause).count();
    format!(
        "embedding_missing={} index_missing={} not_in_top5={}",
        count(MissCause::EmbeddingMissing),
        count(MissCause::IndexMissing),
        count(MissCause::NotInTop5)
    )
}

/// `Known-Item Recall`. Red and an execution error fail the gate; abstain
/// prints `[ABSTAIN]` and amber prints `[AMBER]`, neither failing the run.
pub fn known_item_recall(run: &Result<HealthRun, String>) -> EvalResult {
    let start = Instant::now();
    let name = "Known-Item Recall";
    let run = match run {
        Ok(run) => run,
        Err(error) => {
            return EvalResult::fail(name, CATEGORY, ms(start), format!("ERROR: {error}"));
        }
    };
    let report = &run.probe;
    let sample = report.sample_id.as_deref().unwrap_or("none");
    let note = run
        .note
        .as_deref()
        .map(|note| format!("; note: {note}"))
        .unwrap_or_default();
    let invalidated = if report.invalidated > 0 {
        format!(", {} invalidated", report.invalidated)
    } else {
        String::new()
    };
    match report.grade {
        ProbeGrade::Abstain => EvalResult::abstain(
            name,
            CATEGORY,
            ms(start),
            format!(
                "ABSTAIN: {} eligible cases (needs {}); no recall claim made{invalidated}{note}",
                report.n,
                crate::health::probe::SAMPLE_MIN
            ),
        ),
        ProbeGrade::Green => EvalResult::pass(
            name,
            CATEGORY,
            ms(start),
            format!(
                "GREEN: {}/{} found in the top {} (sample {sample}{invalidated}){note}",
                report.hits,
                report.n,
                crate::health::probe::TOP_K
            ),
        ),
        ProbeGrade::Amber => EvalResult::amber(
            name,
            CATEGORY,
            ms(start),
            format!(
                "AMBER (non-gating): {}/{} found in the top {} (sample {sample}{invalidated}); {}{note}",
                report.hits,
                report.n,
                crate::health::probe::TOP_K,
                cause_counts(report)
            ),
        ),
        ProbeGrade::Red => EvalResult::fail(
            name,
            CATEGORY,
            ms(start),
            format!(
                "RED: {}/{} found in the top {} (sample {sample}{invalidated}); {}{note}",
                report.hits,
                report.n,
                crate::health::probe::TOP_K,
                cause_counts(report)
            ),
        ),
        ProbeGrade::Error => EvalResult::fail(
            name,
            CATEGORY,
            ms(start),
            format!(
                "ERROR: {} (denominator {}, sample {sample}){note}",
                report.error.as_deref().unwrap_or("probe failed"),
                report.n
            ),
        ),
    }
}

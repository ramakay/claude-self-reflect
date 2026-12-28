//! When CSR compacts a Codex thread: the rules of Claude's compactor (`compactor::rules`), on
//! lines worked out from this thread's own window.
//!
//! Claude's band (181k to 269k) is one person's habit in a window it fits in. A Codex window is
//! 258,400 tokens on most models, so the band's top is past its end. The low line keeps Claude's
//! number wherever it fits (it is 70% of 258,400); the others keep Claude's distances from the
//! agent's own auto-compact.

use super::rollout::Facts;
use crate::companion::{
    app::{
        compactor::rules::{
            decide_at, mode_of, seam_of, Ask, Edges, Human, Mode, Pay, Payback, Running, Seam,
            Setting, Source, TurnEnd, Verdict, CEILING, NATIVE_MARGIN, REARM_TOKENS,
        },
        state::{BAND_HIGH, BAND_LOW},
    },
    masthead,
};

/// The share of the window where CSR starts to plan, and of a limit the person set.
const LOW_OF_WINDOW: f64 = 0.7;
const LOW_OF_LIMIT: f64 = 0.75;
/// Where Codex's own auto-compact is taken to be when it does not say: used only to act before
/// it, never shown as its limit.
const NATIVE_OF_WINDOW: f64 = 0.9;
/// CSR's margins, at most this share of the line they are taken from.
const MARGIN_SHARE: f64 = 0.1;
/// What a compacted thread holds before one was measured, at most this share of the window.
const FLOOR_SHARE: f64 = 0.25;

pub fn edges(window: f64, limit: Option<f64>) -> Edges {
    let native = limit.unwrap_or(window * NATIVE_OF_WINDOW).min(window);
    let low = limit.map_or(f64::MAX, |limit| limit * LOW_OF_LIMIT);
    let low = BAND_LOW.min(window * LOW_OF_WINDOW).min(low).round();
    let margin = NATIVE_MARGIN.min(native * MARGIN_SHARE);
    Edges {
        low,
        force: BAND_HIGH.min(native - margin).max(low).round(),
        ceiling: CEILING,
        rearm: REARM_TOKENS.min(native * MARGIN_SHARE).round(),
    }
}

/// Requests until a compaction pays back: Claude's sum, on what this thread's last compaction
/// left, else on a default no larger than a quarter of its window.
fn pay(facts: &Facts, ctx: f64, line: f64) -> Pay {
    let (default, _) = masthead::floor_of(&serde_json::Value::Null);
    let (summary, _) = masthead::summary_of(&serde_json::Value::Null);
    let measured = facts.last_compaction().and_then(|c| c.after);
    let floor = measured.unwrap_or(default.min(line * FLOOR_SHARE));
    let summary = summary.min(floor / 3.);
    match masthead::payback_requests(floor, ctx, summary) {
        Some(requests) => Pay::Is(Payback {
            requests,
            per_turn: facts.per_turn(),
        }),
        None => Pay::Never,
    }
}

pub struct Planned {
    pub verdict: Verdict,
    pub seam: Seam,
    pub mode: Mode,
    pub edges: Edges,
}

pub struct Now<'a> {
    pub setting: Setting,
    pub limit: Option<f64>,
    pub cancelled_at: Option<f64>,
    /// Child threads and background commands at work.
    pub children: usize,
    pub background: usize,
    pub now: f64,
    pub facts: &'a Facts,
}

/// What to do at this turn end; none when the rollout has no token count or window yet.
pub fn plan(at: &Now) -> Option<Planned> {
    let facts = at.facts;
    let (ctx, window) = facts.ctx.zip(facts.window)?;
    let edges = edges(window, at.limit);
    let running: Vec<Running> = (0..at.children)
        .map(|_| Running::new("subagent", "", ""))
        .chain((0..at.background).map(|_| Running::new("shell", "", "")))
        .collect();
    let seam = seam_of(&TurnEnd {
        answer: &facts.answer,
        asking: false,
        running: Some(&running),
        commit: facts.turn_commit.as_deref(),
        gate: facts.turn_gate,
        edits: facts.turn_edits,
    });
    let last = facts.said_at.map(|said| Human {
        kind: Source::Composer,
        at: said * 1000.,
    });
    let mode = mode_of(last, at.now * 1000., at.now * 1000.);
    let verdict = decide_at(
        &Ask {
            setting: at.setting,
            mode,
            ctx,
            payback: pay(facts, ctx, at.limit.unwrap_or(window).min(window)),
            seam: &seam,
            cancelled_at: at.cancelled_at,
            native_window: None,
        },
        &edges,
    );
    Some(Planned {
        verdict,
        seam,
        mode,
        edges,
    })
}

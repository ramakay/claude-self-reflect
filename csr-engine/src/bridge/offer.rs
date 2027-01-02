//! Meter-driven handoff offers and edge-triggered `context_state` advisories
//! for the CSR live bridge.
//!
//! Freshness gate (FINAL.md):
//! - A handoff offer fires ONLY when Fable's weekly reading is ≥ 90% used AND
//!   at least one target lane (`Codex` weekly or `agy Gemini` weekly) is <= 75%
//!   used, AND BOTH readings have observation timestamps `at` within 600 s of
//!   `now`. Stale (> 600 s) or undated (`at: None`) readings produce 0 offers.
//! - Accepting an offer (pane `h` key or click) publishes a `task` item into
//!   `bridge.db` addressed to an active peer of that provider if one is enrolled
//!   in the room (or room-scoped otherwise) — NEVER pressing Enter or starting
//!   an unprompted turn.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use serde_json::json;

use super::item::{ItemKind, Origin, Provider, Trust};
use super::store::{BridgeStore, PublishOutcome, PublishRequest};
use crate::companion::contract::Limit;
use crate::companion::forecast_head::{compare_room, window_has_room, RoomWeight};

/// Maximum reading age (seconds) eligible to drive a meter handoff offer.
pub const MAX_READING_AGE_SECS: f64 = 600.0;

/// Source (Fable weekly) threshold at or above which handoff is offered.
pub const SOURCE_HIGH_PCT: f64 = 90.0;

/// Maximum usage for a target lane to be considered open for handoff.
pub const TARGET_HEADROOM_MAX_USED_PCT: f64 = 75.0;

/// Context window thresholds for edge-triggered `context_state` advisories.
pub const CTX_AMBER_PCT: f64 = 75.0;
pub const CTX_RED_PCT: f64 = 90.0;

/// One actionable meter handoff offer surfaced in the pane's T1 `notice` slot.
#[derive(Debug, Clone, PartialEq)]
pub struct HandoffOffer {
    pub source_label: String,
    pub source_used_pct: f64,
    pub target_provider: Provider,
    pub target_label: String,
    pub target_used_pct: f64,
    pub task: Option<String>,
    pub action: String,
    pub summary: String,
}

/// True when `observed_at` is present, positive, and within `MAX_READING_AGE_SECS` of `now`
/// (allowing up to 60 s of clock skew).
pub fn is_fresh(observed_at: Option<f64>, now: f64) -> bool {
    observed_at.is_some_and(|at| at > 0.0 && now >= at - 60.0 && (now - at) <= MAX_READING_AGE_SECS)
}

fn is_fable_weekly(l: &Limit) -> bool {
    l.group == "Claude"
        && (l.code.eq_ignore_ascii_case("FABLE7D") || l.label.eq_ignore_ascii_case("Fable"))
}

fn target_lane(l: &Limit) -> Option<(Provider, &'static str)> {
    if l.group == "Codex" && l.code == "CX" {
        return Some((Provider::Codex, "Codex"));
    }
    if l.group == "agy Gemini"
        && (l.code.eq_ignore_ascii_case("AGY-GEMINI-7D") || l.label.eq_ignore_ascii_case("Weekly"))
    {
        return Some((Provider::Agy, "Gemini"));
    }
    None
}

fn clean_task_label(task: Option<&str>) -> Option<String> {
    let raw = task?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_matches(|c: char| matches!(c, '.' | ':' | ';' | '!' | '-' | '—' | '"'))
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    const MAX_CHARS: usize = 48;
    if trimmed.chars().count() <= MAX_CHARS {
        return Some(trimmed.to_string());
    }
    let cut: String = trimmed.chars().take(MAX_CHARS - 1).collect();
    let base = cut
        .rfind(' ')
        .filter(|&i| i >= 16)
        .map(|i| cut[..i].trim_end())
        .unwrap_or(cut.trim_end());
    Some(format!("{base}…"))
}

/// Evaluate current pane `Limit` readings at `now` and return at most one
/// meter handoff offer (using the generic task wording when no task is known).
pub fn evaluate_handoff_offer(limits: &[Limit], now: f64) -> Option<HandoffOffer> {
    evaluate_handoff_offer_for_task(limits, None, now)
}

/// Evaluate current pane `Limit` readings at `now` with an optional current
/// session task label. Returns `None` if Fable is below 90%, no target lane
/// has at least 25 points left, or either reading is missing/older than 600 s.
pub fn evaluate_handoff_offer_for_task(
    limits: &[Limit],
    current_task: Option<&str>,
    now: f64,
) -> Option<HandoffOffer> {
    evaluate_with_weights(limits, current_task, now, |l| RoomWeight {
        open: window_has_room(l.used, l.tick.is_some_and(|n| n >= 100.)),
        week_reset: None,
        week_left: Some(100. - l.used),
    })
}

pub(crate) fn evaluate_with_weights(
    limits: &[Limit],
    current_task: Option<&str>,
    now: f64,
    weight: impl Fn(&Limit) -> RoomWeight,
) -> Option<HandoffOffer> {
    let source = limits
        .iter()
        .find(|l| is_fable_weekly(l) && l.used >= SOURCE_HIGH_PCT && is_fresh(l.at, now))?;

    let (target_limit, target_provider, target_label) = limits
        .iter()
        .filter_map(|l| {
            let (prov, label) = target_lane(l)?;
            // An unknown meter's `used` is no reading: it is never headroom.
            (!l.unknown && l.used <= TARGET_HEADROOM_MAX_USED_PCT && is_fresh(l.at, now))
                .then_some((l, prov, label))
        })
        .min_by(|a, b| compare_room(weight(a.0), weight(b.0)))?;

    let src_pct = source.used.round().clamp(0.0, 100.0) as i64;
    let left_pct = (100.0 - target_limit.used).round().clamp(0.0, 100.0) as i64;
    let lane_short = match target_provider {
        Provider::Pi => "Pi",
        Provider::Agy => "agy",
        Provider::Codex => "Codex",
        Provider::Claude => "Claude",
    };
    let task = clean_task_label(current_task);
    let action = match &task {
        Some(t) => format!("Send {t} to {lane_short}"),
        None => format!("Send this session's task to {lane_short}"),
    };
    let summary =
        format!("Fable weekly at {src_pct}% · {target_label} has {left_pct}% left · {action} (h)");

    Some(HandoffOffer {
        source_label: "Fable weekly".into(),
        source_used_pct: source.used,
        target_provider,
        target_label: target_label.into(),
        target_used_pct: target_limit.used,
        task,
        action,
        summary,
    })
}

/// Severity band for a session's context-window usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContextBand {
    Ok,
    Amber,
    Red,
}

impl ContextBand {
    pub fn from_pct(pct: f64) -> Self {
        if pct >= CTX_RED_PCT {
            Self::Red
        } else if pct >= CTX_AMBER_PCT {
            Self::Amber
        } else {
            Self::Ok
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Amber => "amber",
            Self::Red => "red",
        }
    }
}

/// Edge-triggered tracker emitting a `context_state` advisory sentence ONLY when
/// a session crosses upward into amber (≥ 75%) or red (≥ 90%).
#[derive(Debug, Default)]
pub struct ContextEdgeTracker {
    bands: HashMap<String, ContextBand>,
}

impl ContextEdgeTracker {
    /// Observe `(session, provider, pct)`. Returns `Some((band, full_sentence))`
    /// only on upward crossings into `Amber` or `Red`.
    pub fn observe(
        &mut self,
        session: &str,
        provider: Provider,
        pct: f64,
    ) -> Option<(ContextBand, String)> {
        let next = ContextBand::from_pct(pct);
        let prev = self.bands.insert(session.to_string(), next);
        let crossed_up = match prev {
            None => next > ContextBand::Ok,
            Some(old) => next > old,
        };
        if !crossed_up {
            return None;
        }
        let who = match provider {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Pi => "Pi",
            Provider::Agy => "agy",
        };
        let rounded = pct.round().clamp(0.0, 100.0) as i64;
        Some((next, format!("{who} is at {rounded}% of its window")))
    }
}

/// Publish an accepted meter handoff offer as a `task` item in `bridge.db`.
/// Addresses an active peer of `offer.target_provider` in `room` when present.
/// Never presses Enter or triggers an unprompted turn.
pub fn publish_handoff_offer(
    store: &BridgeStore,
    keep: Option<&Path>,
    room: &str,
    origin: &Origin,
    offer: &HandoffOffer,
    now: f64,
) -> Result<PublishOutcome> {
    let snap = store.room_snapshot(room, Some(&origin.session), 0, now)?;
    let target_peer = snap
        .peers
        .iter()
        .find(|p| p.provider == offer.target_provider && p.session != origin.session)
        .map(|p| p.session.clone());
    let src_left_pct = (100.0 - offer.source_used_pct).round().clamp(0.0, 100.0) as i64;
    let src_pct = offer.source_used_pct.round().clamp(0.0, 100.0) as i64;
    let left_pct = (100.0 - offer.target_used_pct).round().clamp(0.0, 100.0) as i64;
    let summary = format!(
        "{} ({src_left_pct}% left on Fable, {left_pct}% left on {})",
        offer.action, offer.target_label
    );
    let bucket = (now / 600.0).floor() as i64;
    store.publish(
        PublishRequest {
            room: room.to_string(),
            origin: origin.clone(),
            kind: ItemKind::Task,
            summary,
            data: json!({
                "handoff": true,
                "task": offer.task,
                "action": offer.action,
                "source": offer.source_label,
                "source_used_pct": src_pct,
                "target_provider": offer.target_provider.as_str(),
                "target_label": offer.target_label,
                "target_left_pct": left_pct,
            }),
            to: target_peer,
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: format!(
                "handoff:{}:{}:{bucket}",
                origin.session,
                offer.target_provider.as_str()
            ),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        },
        keep,
    )
}

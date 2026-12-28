//! S12 part 3: pure lead election ranker (WP2). See DESIGN.md sections 8 and 16.
#![allow(dead_code)] // Wired by S12 WP4.

use super::eligible::{Class, Judgment};
use super::policy::{Policy, PreferMode, Weights};
use crate::bridge::item::{Origin, Provider};
use crate::bridge::store::Mode;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Hard filter results evaluated before scoring (DESIGN 8.3 and 16.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Filters {
    pub live: Result<(), String>,
    pub can_turn: Result<(), String>,
    pub can_command: Result<(), String>,
    pub model: Result<(), String>,
    pub quota: Result<(), String>,
}

impl Filters {
    pub(crate) fn ok() -> Self {
        Self {
            live: Ok(()),
            can_turn: Ok(()),
            can_command: Ok(()),
            model: Ok(()),
            quota: Ok(()),
        }
    }
}

/// Plain-data scoring inputs gathered for a single candidate.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Inputs {
    pub quota_left_pct: Option<f64>,
    pub quota_floor_pct: f64,
    pub quota_5h_left_pct: Option<f64>,
    pub quiet_secs: Option<f64>,
    pub lease_secs: f64,
    pub holds_lead: bool,
    pub live_runs_launched: u32,
    pub total_live_runs: u32,
    pub max_live_runs: u32,
    pub owner_window: bool,
    pub context_used: Option<f64>,
}

/// A session or seat lane considered by the election.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate {
    pub origin: Option<Origin>,
    pub seat_lane: Option<String>,
    pub label: String,
    pub provider: Provider,
    pub mode: Mode,
    pub model: Judgment,
    pub filters: Filters,
    pub inputs: Inputs,
    pub incumbent: bool,
    pub incumbent_age_secs: Option<f64>,
    /// Current live interactive lead with a verified process and open turn.
    pub active_interactive_incumbent: bool,
}

/// Weighted score contribution per rubric part (DESIGN 16.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScoreParts {
    pub quota: f64,
    pub capability: f64,
    pub cache: f64,
    pub holds: f64,
    pub owner_window: f64,
    pub context: f64,
    pub load: f64,
    pub incumbent: f64,
    pub total: f64,
}

/// Scored or rejected candidate entry in `Outcome::ranked`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Scored {
    pub index: usize,
    pub label: String,
    pub provider: Provider,
    pub mode: Mode,
    pub seat_lane: Option<String>,
    pub session: Option<String>,
    pub rung: Option<u8>,
    pub incumbent: bool,
    pub rejected: Vec<String>,
    pub scores: Option<ScoreParts>,
    pub quota_left_pct: Option<f64>,
}

/// Result of `elect`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Outcome {
    pub winner: Option<usize>,
    pub ranked: Vec<Scored>,
    pub reason: String,
    pub tie: Option<&'static str>,
    pub held_by_min_term: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held_by_active_turn: bool,
}

/// Deterministic election seed for a room and upcoming term (`blake3(room, next_term)`).
pub(crate) fn seed(room: &str, next_term: u64) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"csr.bridge.lead.election.seed.v1");
    hasher.update(&(room.len() as u64).to_le_bytes());
    hasher.update(room.as_bytes());
    hasher.update(&next_term.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

/// Deterministic claim jitter in `0..2000` ms (`blake3(room, next_term, session) mod 2000`).
pub(crate) fn jitter_ms(room: &str, next_term: u64, session: &str) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"csr.bridge.lead.election.jitter.v1");
    hasher.update(&(room.len() as u64).to_le_bytes());
    hasher.update(room.as_bytes());
    hasher.update(&next_term.to_le_bytes());
    hasher.update(&(session.len() as u64).to_le_bytes());
    hasher.update(session.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest.as_bytes()[..8]);
    u64::from_le_bytes(bytes) % 2_000
}

fn candidate_identity(c: &Candidate) -> &str {
    c.origin
        .as_ref()
        .map(|o| o.session.as_str())
        .or(c.seat_lane.as_deref())
        .unwrap_or("")
}

fn stable_key(c: &Candidate) -> (&str, &str, &str) {
    (c.provider.as_str(), candidate_identity(c), c.label.as_str())
}

fn draw_key(seed_val: u64, c: &Candidate) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"csr.bridge.lead.election.draw.v1");
    hasher.update(&seed_val.to_le_bytes());
    let (prov, id, label) = stable_key(c);
    for field in [prov, id, label] {
        hasher.update(&(field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn prefer_rank(provider: Provider, prefer: &[Provider]) -> usize {
    prefer
        .iter()
        .position(|p| *p == provider)
        .unwrap_or(usize::MAX)
}

fn score_candidate(c: &Candidate, weights: &Weights) -> ScoreParts {
    let floor = c.inputs.quota_floor_pct;
    let quota_val = c
        .inputs
        .quota_left_pct
        .filter(|l| l.is_finite())
        .map(|left| {
            let denom = 100.0 - floor;
            if denom <= 0.0 {
                0.0
            } else {
                ((left - floor) / denom).clamp(0.0, 1.0)
            }
        })
        .unwrap_or(0.0);

    let capability_val = c.model.capability_score();

    let cache_val = match c.inputs.quiet_secs {
        Some(quiet)
            if c.inputs.lease_secs > 0.0
                && c.inputs.lease_secs.is_finite()
                && quiet.is_finite() =>
        {
            (1.0 - (quiet.max(0.0) / c.inputs.lease_secs)).clamp(0.0, 1.0)
        }
        _ => 0.0,
    };

    let holds_val = if c.incumbent || c.inputs.holds_lead {
        1.0
    } else if c.inputs.total_live_runs > 0 {
        (f64::from(c.inputs.live_runs_launched) / f64::from(c.inputs.total_live_runs))
            .clamp(0.0, 1.0)
    } else {
        0.0
    };

    let owner_window_val = if c.inputs.owner_window { 1.0 } else { 0.0 };

    let context_val = match c.inputs.context_used {
        Some(used) if used.is_finite() => (1.0 - used).clamp(0.0, 1.0),
        _ if c.seat_lane.is_some() && c.origin.is_none() => 1.0,
        _ => 0.5,
    };

    let load_val = if c.inputs.max_live_runs == 0 {
        if c.inputs.live_runs_launched == 0 {
            1.0
        } else {
            0.0
        }
    } else {
        (1.0 - (f64::from(c.inputs.live_runs_launched) / f64::from(c.inputs.max_live_runs)))
            .clamp(0.0, 1.0)
    };

    let quota = quota_val * weights.quota;
    let capability = capability_val * weights.capability;
    let cache = cache_val * weights.cache;
    let holds = holds_val * weights.holds;
    let owner_window = owner_window_val * weights.owner_window;
    let context = context_val * weights.context;
    let load = load_val * weights.load;
    let incumbent = if c.incumbent { weights.incumbent } else { 0.0 };
    let total = quota + capability + cache + holds + owner_window + context + load + incumbent;

    ScoreParts {
        quota,
        capability,
        cache,
        holds,
        owner_window,
        context,
        load,
        incumbent,
        total,
    }
}

fn non_quota_rejections(c: &Candidate) -> Vec<String> {
    let mut reasons = Vec::new();
    if let Err(reason) = &c.filters.live {
        reasons.push(reason.clone());
    }
    if let Err(reason) = &c.filters.can_turn {
        reasons.push(reason.clone());
    }
    if let Err(reason) = &c.filters.can_command {
        reasons.push(reason.clone());
    }
    if let Err(reason) = &c.filters.model {
        reasons.push(reason.clone());
    } else if !c.model.eligible || c.model.class != Some(Class::Lead) {
        let msg = if c.model.reason.trim().is_empty() {
            "model not eligible to lead".to_string()
        } else {
            c.model.reason.clone()
        };
        reasons.push(msg);
    }
    reasons
}

fn quota_rejections(c: &Candidate, any_known_quota: bool) -> Vec<String> {
    let mut reasons = Vec::new();
    if let Err(reason) = &c.filters.quota {
        reasons.push(reason.clone());
        return reasons;
    }
    if let Some(left_5h) = c.inputs.quota_5h_left_pct {
        if !left_5h.is_finite() || left_5h < 10.0 {
            reasons.push(format!("5h quota {left_5h:.1}% under 10.0% floor"));
        }
    }
    match c.inputs.quota_left_pct {
        Some(left) if !left.is_finite() || left <= c.inputs.quota_floor_pct => {
            reasons.push(format!(
                "weekly quota {left:.1}% at or below {:.1}% floor",
                c.inputs.quota_floor_pct
            ));
        }
        None if any_known_quota => {
            reasons.push(
                "weekly quota unknown while another candidate has a known reading".to_string(),
            );
        }
        _ => {}
    }
    reasons
}

/// T4 defers a routine transfer during a verified active turn unless the incumbent
/// has a real hard rejection or a known allowance below the handoff margin.
pub(crate) fn elect_challenge(
    candidates: &[Candidate],
    policy: &Policy,
    seed_val: u64,
    margin: f64,
) -> Outcome {
    let mut outcome = elect(candidates, policy, seed_val);
    let held_pos = outcome.ranked.iter().position(|row| {
        let c = &candidates[row.index];
        outcome.winner != Some(row.index)
            && c.active_interactive_incumbent
            && c.incumbent
            && c.mode == Mode::Interactive
            && c.seat_lane.is_none()
            && (0.0..=100.0).contains(&margin)
            && (0.0..=100.0).contains(&c.inputs.quota_floor_pct)
            && c.inputs.quota_left_pct.is_none_or(|left| {
                (0.0..=100.0).contains(&left) && left - c.inputs.quota_floor_pct >= margin
            })
            && c.inputs
                .quota_5h_left_pct
                .is_none_or(|left| (0.0..=100.0).contains(&left))
            && non_quota_rejections(c).is_empty()
            && quota_rejections(c, false).is_empty()
    });
    if let Some(pos) = held_pos {
        // Keep existing scores for a healthy, scored incumbent. An unknown weekly
        // reading may have been the sole rejection; leave its score unavailable.
        let mut held = outcome.ranked.remove(pos);
        held.rejected.clear();
        outcome.winner = Some(held.index);
        outcome.reason = if held.quota_left_pct.is_none() {
            format!(
                "{} held during active turn (weekly quota unknown)",
                held.label
            )
        } else {
            format!("{} held during active turn", held.label)
        };
        outcome.tie = None;
        outcome.held_by_min_term = false;
        outcome.held_by_active_turn = true;
        outcome.ranked.insert(0, held);
    }
    outcome
}

fn winner_reason(
    winner: &Scored,
    runner_up: Option<&Scored>,
    tie: Option<&'static str>,
    prefer_mode: PreferMode,
) -> String {
    let w_total = winner.scores.as_ref().map_or(0.0, |s| s.total);
    let Some(r) = runner_up else {
        return format!("only eligible candidate ({w_total:.1})");
    };
    let r_total = r.scores.as_ref().map_or(0.0, |s| s.total);

    if tie == Some("prefer") {
        return format!(
            "{} won near-tie over {} by prefer order ({w_total:.1} vs {r_total:.1})",
            winner.label, r.label
        );
    }
    if tie == Some("draw") {
        return format!(
            "{} won near-tie over {} by seeded draw ({w_total:.1} vs {r_total:.1})",
            winner.label, r.label
        );
    }
    if prefer_mode == PreferMode::Order && w_total + 1e-9 < r_total {
        return format!(
            "prefer order over {} ({w_total:.1} vs {r_total:.1})",
            r.label
        );
    }

    let (Some(ws), Some(rs)) = (&winner.scores, &r.scores) else {
        return format!("scored {w_total:.1} over {} ({r_total:.1})", r.label);
    };
    let deltas = [
        ("quota", ws.quota - rs.quota),
        ("capability", ws.capability - rs.capability),
        ("warm cache", ws.cache - rs.cache),
        ("holds the work", ws.holds - rs.holds),
        ("owner window", ws.owner_window - rs.owner_window),
        ("context", ws.context - rs.context),
        ("load", ws.load - rs.load),
        ("incumbent bonus", ws.incumbent - rs.incumbent),
    ];
    let best = deltas
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or(("score", 0.0));

    if best.1 <= 0.0 {
        return format!("scored {w_total:.1} over {} ({r_total:.1})", r.label);
    }
    match best.0 {
        "quota" => {
            if let (Some(wq), Some(rq)) = (winner.quota_left_pct, r.quota_left_pct) {
                format!("weekly quota {wq:.1}% to {rq:.1}% ({w_total:.1} to {r_total:.1})")
            } else {
                format!("quota +{:.1} ({w_total:.1} to {r_total:.1})", best.1)
            }
        }
        "capability" => {
            if let (Some(wr), Some(rr)) = (winner.rung, r.rung) {
                format!("capability rung {wr} to rung {rr} ({w_total:.1} to {r_total:.1})")
            } else {
                format!("capability +{:.1} ({w_total:.1} to {r_total:.1})", best.1)
            }
        }
        part => format!("{part} +{:.1} ({w_total:.1} to {r_total:.1})", best.1),
    }
}

/// Rank candidates deterministically against `policy` and `seed` (DESIGN 8 and 16).
pub(crate) fn elect(candidates: &[Candidate], policy: &Policy, seed_val: u64) -> Outcome {
    let base_rejections: Vec<Vec<String>> = candidates.iter().map(non_quota_rejections).collect();
    let any_known_quota = candidates.iter().enumerate().any(|(i, c)| {
        base_rejections[i].is_empty()
            && c.filters.quota.is_ok()
            && c.inputs.quota_left_pct.is_some()
    });

    let mut eligible = Vec::new();
    let mut rejected = Vec::new();

    for (index, c) in candidates.iter().enumerate() {
        let mut reasons = base_rejections[index].clone();
        reasons.extend(quota_rejections(c, any_known_quota));
        let session = c.origin.as_ref().map(|o| o.session.clone());
        let scores = reasons
            .is_empty()
            .then(|| score_candidate(c, &policy.election.weights));
        let entry = Scored {
            index,
            label: c.label.clone(),
            provider: c.provider,
            mode: c.mode,
            seat_lane: c.seat_lane.clone(),
            session,
            rung: c.model.rung,
            incumbent: c.incumbent,
            rejected: reasons,
            scores,
            quota_left_pct: c.inputs.quota_left_pct,
        };
        if entry.rejected.is_empty() {
            eligible.push(entry);
        } else {
            rejected.push(entry);
        }
    }

    rejected
        .sort_by(|a, b| stable_key(&candidates[a.index]).cmp(&stable_key(&candidates[b.index])));

    if eligible.is_empty() {
        let reason = match rejected.first() {
            Some(first) => format!(
                "no eligible lead candidate ({} filtered; e.g. {}: {})",
                rejected.len(),
                first.label,
                first.rejected.join("; ")
            ),
            None => "no candidates available".to_string(),
        };
        return Outcome {
            winner: None,
            ranked: rejected,
            reason,
            tie: None,
            held_by_min_term: false,
            held_by_active_turn: false,
        };
    }

    let prefer = &policy.election.prefer;
    let near_tie = policy.election.near_tie_points.max(0.0);
    let total_of = |s: &Scored| s.scores.as_ref().map_or(0.0, |p| p.total);

    let mut tie: Option<&'static str> = None;

    match policy.election.prefer_mode {
        PreferMode::Order => {
            eligible.sort_by(|a, b| {
                let ca = &candidates[a.index];
                let cb = &candidates[b.index];
                prefer_rank(ca.provider, prefer)
                    .cmp(&prefer_rank(cb.provider, prefer))
                    .then_with(|| total_of(b).total_cmp(&total_of(a)))
                    .then_with(|| draw_key(seed_val, ca).cmp(&draw_key(seed_val, cb)))
                    .then_with(|| stable_key(ca).cmp(&stable_key(cb)))
            });
            let top_pref = prefer_rank(candidates[eligible[0].index].provider, prefer);
            let top_score = total_of(&eligible[0]);
            let band_len = eligible
                .iter()
                .take_while(|s| {
                    prefer_rank(candidates[s.index].provider, prefer) == top_pref
                        && (top_score - total_of(s)) <= near_tie
                })
                .count();
            if band_len >= 2 {
                eligible[..band_len].sort_by(|a, b| {
                    let ca = &candidates[a.index];
                    let cb = &candidates[b.index];
                    draw_key(seed_val, ca)
                        .cmp(&draw_key(seed_val, cb))
                        .then_with(|| stable_key(ca).cmp(&stable_key(cb)))
                });
                tie = Some("draw");
            }
        }
        PreferMode::Tiebreak | PreferMode::Off => {
            eligible.sort_by(|a, b| {
                let ca = &candidates[a.index];
                let cb = &candidates[b.index];
                total_of(b)
                    .total_cmp(&total_of(a))
                    .then_with(|| draw_key(seed_val, ca).cmp(&draw_key(seed_val, cb)))
                    .then_with(|| stable_key(ca).cmp(&stable_key(cb)))
            });
            let top_score = total_of(&eligible[0]);
            let band_len = eligible
                .iter()
                .take_while(|s| (top_score - total_of(s)) <= near_tie)
                .count();
            if band_len >= 2 {
                if policy.election.prefer_mode == PreferMode::Tiebreak {
                    eligible[..band_len].sort_by(|a, b| {
                        let ca = &candidates[a.index];
                        let cb = &candidates[b.index];
                        prefer_rank(ca.provider, prefer)
                            .cmp(&prefer_rank(cb.provider, prefer))
                            .then_with(|| draw_key(seed_val, ca).cmp(&draw_key(seed_val, cb)))
                            .then_with(|| stable_key(ca).cmp(&stable_key(cb)))
                    });
                    let p0 = prefer_rank(candidates[eligible[0].index].provider, prefer);
                    let p1 = prefer_rank(candidates[eligible[1].index].provider, prefer);
                    tie = Some(if p0 < p1 { "prefer" } else { "draw" });
                } else {
                    eligible[..band_len].sort_by(|a, b| {
                        let ca = &candidates[a.index];
                        let cb = &candidates[b.index];
                        draw_key(seed_val, ca)
                            .cmp(&draw_key(seed_val, cb))
                            .then_with(|| stable_key(ca).cmp(&stable_key(cb)))
                    });
                    tie = Some("draw");
                }
            }
        }
    }

    let mut held_by_min_term = false;
    let mut override_reason: Option<String> = None;
    if let Some(inc_pos) = eligible.iter().position(|s| s.incumbent) {
        if inc_pos > 0 {
            let inc = &candidates[eligible[inc_pos].index];
            let blocked_by_challenge_off = !policy.election.challenge;
            let min_term_secs = policy.election.min_term_secs as f64;
            let blocked_by_min_term = inc
                .incumbent_age_secs
                .is_some_and(|age| age < min_term_secs);
            if blocked_by_challenge_off || blocked_by_min_term {
                let challenger_label = eligible[0].label.clone();
                let challenger_total = total_of(&eligible[0]);
                let inc_entry = eligible.remove(inc_pos);
                let inc_label = inc_entry.label.clone();
                let inc_total = total_of(&inc_entry);
                eligible.insert(0, inc_entry);
                held_by_min_term = blocked_by_min_term;
                tie = None;
                override_reason = Some(if blocked_by_min_term {
                    let age = inc.incumbent_age_secs.unwrap_or(0.0);
                    format!(
                        "{inc_label} held ({age:.0}s < {}s min term; challenger {challenger_label} scored {challenger_total:.1} vs {inc_total:.1})",
                        policy.election.min_term_secs
                    )
                } else {
                    format!(
                        "{inc_label} held (challenge disabled; challenger {challenger_label} scored {challenger_total:.1} vs {inc_total:.1})"
                    )
                });
            }
        }
    }

    let winner = Some(eligible[0].index);
    let reason = override_reason.unwrap_or_else(|| {
        winner_reason(
            &eligible[0],
            eligible.get(1),
            tie,
            policy.election.prefer_mode,
        )
    });

    eligible.extend(rejected);
    Outcome {
        winner,
        ranked: eligible,
        reason,
        tie,
        held_by_min_term,
        held_by_active_turn: false,
    }
}

/// Serialize `Outcome::ranked` for `bridge_lead_terms.scores`.
pub(crate) fn scores_json(outcome: &Outcome) -> std::result::Result<String, serde_json::Error> {
    serde_json::to_string(&outcome.ranked)
}

/// Format the candidate ranking table for `bridge lead elect`.
pub(crate) fn table(outcome: &Outcome) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<24} {:<6} {:<4} {:<11} {:>5} {:>5} {:>5} {:>5} {:>4} {:>4} {:>4} {:>4} {:>6}  Status",
        "Candidate",
        "Prov",
        "Rung",
        "Mode",
        "Quota",
        "Cap",
        "Cache",
        "Holds",
        "Win",
        "Ctx",
        "Load",
        "Inc",
        "Total"
    );
    for row in &outcome.ranked {
        let rung = row
            .rung
            .map_or_else(|| "-".to_string(), |r| format!("R{r}"));
        let is_winner = outcome.winner == Some(row.index);
        if let Some(s) = &row.scores {
            let status = if is_winner && outcome.held_by_active_turn {
                "held"
            } else if is_winner {
                "winner"
            } else if row.incumbent {
                "incumbent"
            } else {
                "eligible"
            };
            let _ = writeln!(
                out,
                "{:<24} {:<6} {:<4} {:<11} {:>5.1} {:>5.1} {:>5.1} {:>5.1} {:>4.1} {:>4.1} {:>4.1} {:>4.1} {:>6.1}  {}",
                row.label,
                row.provider.as_str(),
                rung,
                row.mode.as_str(),
                s.quota,
                s.capability,
                s.cache,
                s.holds,
                s.owner_window,
                s.context,
                s.load,
                s.incumbent,
                s.total,
                status
            );
        } else {
            let status = if is_winner && outcome.held_by_active_turn {
                "held".to_owned()
            } else {
                format!("filtered: {}", row.rejected.join("; "))
            };
            let _ = writeln!(
                out,
                "{:<24} {:<6} {:<4} {:<11} {:>5} {:>5} {:>5} {:>5} {:>4} {:>4} {:>4} {:>4} {:>6}  {}",
                row.label,
                row.provider.as_str(),
                rung,
                row.mode.as_str(),
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                status
            );
        }
    }
    match outcome
        .winner
        .and_then(|idx| outcome.ranked.iter().find(|r| r.index == idx))
    {
        Some(w) => {
            let _ = writeln!(out, "Winner: {} — {}", w.label, outcome.reason);
        }
        None => {
            let _ = writeln!(out, "Winner: none — {}", outcome.reason);
        }
    }
    out
}

#[cfg(test)]
#[path = "election_tests.rs"]
mod election_tests;

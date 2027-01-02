//! S8 partition before ranking: which candidate units later evidence retired.
//!
//! Pure module. The caller reads the assertion rows (one batched query) and the
//! claim rules, builds one [`Unit`] per candidate (chunk rows and episode rows
//! alike), and gets back the units that must leave every fused channel
//! (`sunk`) and a receipt note for each unit that carries an assertion
//! (`notes`). Nothing rises: a superseded unit only sinks, so session max and
//! the cross-encoder pool never see it.
//!
//! A unit sinks when one of these holds:
//!
//! * its id has a `superseded` chunk assertion;
//! * its session has a `superseded` session assertion;
//! * a user-decision claim matches its text (the frozen rule: every subject
//!   term, one superseded phrase, no current phrase).
//!
//! Precedence per unit is superseded, then annotate, then proposed. Inside one
//! state a chunk assertion beats a session assertion beats a claim. A note
//! names the key and the receipt only; no claim or current-claim text enters it.

use std::collections::{HashMap, HashSet};

use crate::storage::assertions::{Assertion, ClaimAssertion};

/// One candidate unit: a chunk row or an episode row.
#[derive(Debug, Clone, Copy)]
pub struct Unit<'a> {
    pub id: &'a str,
    pub session: &'a str,
    pub text: &'a str,
}

/// What the partition decided.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartitionOutcome {
    /// Unit ids that leave every fused channel (state `superseded`).
    pub sunk: HashSet<String>,
    /// One receipt note per unit that carries a superseded, annotate or
    /// proposed assertion.
    pub notes: HashMap<String, String>,
}

/// Kill switch: `CSR_NO_ASSERTIONS=1` (the exact value) skips the whole stage.
pub fn assertions_enabled_from(value: Option<&str>) -> bool {
    value != Some("1")
}

/// Strength of a state; lower is stronger. `None` for a state the table's
/// CHECK constraint forbids, which is ignored.
fn state_strength(state: &str) -> Option<u8> {
    match state {
        "superseded" => Some(0),
        "annotate" => Some(1),
        "proposed" => Some(2),
        _ => None,
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The receipt note of one assertion: `[superseded] <key> (receipt <receipt>)`,
/// `[annotated] ...` or `[proposed] ...`. An empty key falls back to the
/// source name. Whitespace is folded so a note is one line.
pub fn note_for(source: &str, state: &str, key: &str, receipt: &str) -> String {
    let label = match state {
        "superseded" => "superseded",
        // The `task` source holds annotate rows only for DB evidence from a
        // later memory (`feed_memory_evolved`): the claim has evolved.
        "annotate" if source == "task" => "evolved",
        "annotate" => "annotated",
        "proposed" => "proposed",
        other => other,
    };
    let key = one_line(key);
    let key = if key.is_empty() {
        one_line(source)
    } else {
        key
    };
    format!("[{label}] {key} (receipt {})", one_line(receipt))
}

/// The frozen claim rule over a text already lowercased once. Mirrors
/// `ClaimAssertion::matches`, which lowercases on every call.
fn claim_matches_lower(claim: &ClaimAssertion, hay: &str) -> bool {
    let has = |p: &String| {
        let p = p.trim().to_lowercase();
        !p.is_empty() && hay.contains(&p)
    };
    claim
        .subject_terms
        .iter()
        .filter(|t| !t.trim().is_empty())
        .all(has)
        && claim.superseded_phrases.iter().any(has)
        && !claim.current_phrases.iter().any(has)
}

/// Decide which units sink and which carry a note. `by_target` is the result
/// of `Storage::assertions_for_targets` for the units' ids and sessions.
pub fn partition(
    units: &[Unit<'_>],
    by_target: &HashMap<String, Assertion>,
    claims: &[ClaimAssertion],
) -> PartitionOutcome {
    let mut out = PartitionOutcome::default();
    for unit in units {
        // (state strength, tier inside the state, note)
        let mut best: Option<(u8, u8, String)> = None;
        let mut offer = |strength: u8, tier: u8, note: String| {
            let better = match &best {
                None => true,
                Some((s, t, _)) => (strength, tier) < (*s, *t),
            };
            if better {
                best = Some((strength, tier, note));
            }
        };
        let from_row = |a: &Assertion| {
            state_strength(&a.state).map(|strength| {
                let key = if a.source == "task" && a.state == "annotate" {
                    "later-memory"
                } else {
                    a.source.as_str()
                };
                (strength, note_for(&a.source, &a.state, key, &a.receipt))
            })
        };
        if let Some(a) = by_target.get(unit.id).filter(|a| a.target_kind == "chunk") {
            if let Some((strength, note)) = from_row(a) {
                offer(strength, 0, note);
            }
        }
        if let Some(a) = by_target
            .get(unit.session)
            .filter(|a| a.target_kind == "session")
        {
            if let Some((strength, note)) = from_row(a) {
                offer(strength, 1, note);
            }
        }
        if !claims.is_empty() && !unit.text.is_empty() {
            let hay = unit.text.to_lowercase();
            if let Some(claim) = claims.iter().find(|c| claim_matches_lower(c, &hay)) {
                offer(
                    0,
                    2,
                    note_for("user_decision", "superseded", &claim.key, &claim.receipt),
                );
            }
        }
        if let Some((strength, _, note)) = best {
            if strength == 0 {
                out.sunk.insert(unit.id.to_string());
            }
            out.notes.insert(unit.id.to_string(), note);
        }
    }
    out
}

/// Drop the sunk ids from one ranking, keeping the order of the rest.
pub fn without_sunk(order: &[String], sunk: &HashSet<String>) -> Vec<String> {
    if sunk.is_empty() {
        return order.to_vec();
    }
    order
        .iter()
        .filter(|id| !sunk.contains(*id))
        .cloned()
        .collect()
}

/// Stable partition of one ranking: the rest first, the sunk ids after them,
/// each part in its original order.
pub fn sunk_to_tail(order: Vec<String>, sunk: &HashSet<String>) -> Vec<String> {
    if sunk.is_empty() {
        return order;
    }
    let (kept, tail): (Vec<String>, Vec<String>) =
        order.into_iter().partition(|id| !sunk.contains(id));
    kept.into_iter().chain(tail).collect()
}

/// Append the sunk units to a session-collapsed list. `fused` is the fused
/// order of every unit before the partition. A session already represented in
/// `collapsed` is not shown again; a session made only of sunk units gets one
/// slot, held by its first unit in fused order. The sessions trail in the
/// order their first unit was fused.
pub fn trail_sunk(
    mut collapsed: Vec<String>,
    fused: &[String],
    sunk: &HashSet<String>,
    session_of: impl Fn(&str) -> String,
) -> Vec<String> {
    if sunk.is_empty() {
        return collapsed;
    }
    let mut seen: HashSet<String> = collapsed.iter().map(|id| session_of(id)).collect();
    for id in fused {
        if sunk.contains(id) && seen.insert(session_of(id)) {
            collapsed.push(id.clone());
        }
    }
    collapsed
}

/// Keep the sunk units that were in the pre-partition top `limit` on the page,
/// so the `[superseded] ... (receipt ...)` note they carry is still read.
/// `shown` is the ranking with the sunk units trailing ([`trail_sunk`],
/// [`sunk_to_tail`]); `fused` is the order of every unit before the partition.
///
/// A unit already inside the first `limit` of `shown` is left alone. The
/// others fill the page's last slots, best pre-partition rank first, so the
/// worst of them holds the last shown slot. A unit counts even when a healthy
/// unit of its session is on the page: the note is on the retired row, not on
/// its session. At most `limit / 2` slots (one at least) go to retired units,
/// and the first slot never does: a page of one has no such slot, and a page
/// with no healthy unit is left as it is.
pub fn keep_sunk_in_page(
    shown: Vec<String>,
    fused: &[String],
    sunk: &HashSet<String>,
    limit: usize,
) -> Vec<String> {
    if sunk.is_empty() || limit < 2 {
        return shown;
    }
    let on_page: HashSet<&String> = shown.iter().take(limit).collect();
    let wanted: Vec<String> = fused
        .iter()
        .take(limit)
        .filter(|id| sunk.contains(*id) && !on_page.contains(id))
        .take((limit / 2).max(1))
        .cloned()
        .collect();
    if wanted.is_empty() {
        return shown;
    }
    let mut rest: Vec<String> = shown
        .into_iter()
        .filter(|id| !wanted.contains(id))
        .collect();
    if rest.is_empty() {
        return wanted;
    }
    let first_slot = limit - wanted.len();
    for (i, id) in wanted.into_iter().enumerate() {
        let at = (first_slot + i).min(rest.len()).max(1);
        rest.insert(at, id);
    }
    rest
}

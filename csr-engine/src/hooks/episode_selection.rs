//! Choose episode revisions before applying a display limit.

use std::collections::HashSet;

use crate::hooks::stop::Episode;

fn anchor(ep: &Episode) -> &str {
    ep.anchor_request.as_deref().unwrap_or(&ep.request).trim()
}

/// A Stop reflection's write time can be later than a PreCompact snapshot
/// that saw more of the source. Compare observed transcript revisions first.
pub(super) fn newest_revisions(episodes: &mut Vec<(Episode, String)>) {
    let revision = |ep: &Episode, stored_at: &str| {
        ep.watermark
            .as_deref()
            .and_then(crate::temporal::parse_timestamp)
            .or_else(|| crate::temporal::parse_timestamp(stored_at))
    };
    episodes.sort_by(|(a, a_at), (b, b_at)| {
        revision(b, b_at)
            .cmp(&revision(a, a_at))
            .then_with(|| b_at.cmp(a_at))
    });
    let mut seen = HashSet::new();
    episodes.retain(|(ep, _)| {
        seen.insert((
            ep.project.clone(),
            ep.session_id.clone(),
            anchor(ep).to_owned(),
        ))
    });
}

/// Only after workspace verification: copies of one commit-backed episode
/// with identical anchored claims can share a display slot. Task numbers and
/// prose alone cannot establish that two sessions saw the same evidence.
pub(super) fn collapse_receipted_copies(episodes: &mut Vec<(Episode, String)>) {
    let mut seen = HashSet::new();
    episodes.retain(|(ep, _)| {
        let receipts = crate::hooks::recap::anchor_completions(ep);
        if receipts.is_empty()
            || receipts
                .iter()
                .any(|done| !crate::hooks::recap::is_commit_receipt(&done.receipt))
        {
            return true;
        }
        let claims: Vec<_> = receipts
            .into_iter()
            .map(|done| (done.claim, done.receipt))
            .collect();
        seen.insert((
            ep.project.clone(),
            anchor(ep).to_owned(),
            ep.latest_ask.clone(),
            ep.completed.clone(),
            ep.next_steps.clone(),
            ep.blockers.clone(),
            serde_json::to_string(&ep.todos).unwrap_or_default(),
            claims,
        ))
    });
}

/// Historical host context cannot establish that a pending item or an
/// assistant's closing summary is the user's current directive. Keep the
/// source handle, the typed anchor, and independent completion receipts.
pub(super) fn historical_projection(storage: &crate::storage::Storage, ep: &mut Episode) {
    ep.next_steps = None;
    ep.blockers = None;
    ep.todos.clear();
    ep.approved_plan = None;
    ep.completed.clear();
    if let Some(latest) = ep
        .latest_ask
        .take()
        .filter(|text| crate::hooks::recap::is_substantive_ask(text))
    {
        if latest.trim() != anchor(ep) {
            ep.request = latest.clone();
            ep.anchor_request = Some(latest);
            ep.completions_untied = true;
            ep.anchor_receipts = Some(Vec::new());
        }
    }
    ep.compact_anchor = None;
    ep.recap_extras = Default::default();
    ep.outcome_version = None;
    let observed = ep.watermark.as_deref().unwrap_or(&ep.timestamp);
    if let Ok(corrections) = storage.scoped_host_corrections(&ep.project, &ep.session_id, observed)
    {
        if let Some(correction) = corrections.into_iter().next() {
            ep.request = correction.quote.clone();
            ep.anchor_request = Some(correction.quote);
            ep.completions_untied = true;
            ep.anchor_receipts = Some(Vec::new());
        }
    }
}

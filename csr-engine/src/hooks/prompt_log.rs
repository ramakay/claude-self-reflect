//! Prompt injection diagnostics without prompt text.

use crate::injection::predictor::{ScoredResult, Signal};
use crate::telemetry::timing_scrub::{load_salt, query_fields};

/// Renderer-owned decision, carried only by a completed daemon response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DecisionReason {
    OnTopic,
    TrialHoldout,
    LookalikeOnly,
    BelowFloor,
    /// The send gate's score cleared its floor but too few items rendered.
    ThinPool,
    NoCandidates,
    TooShort,
    /// The prompt was written by the harness or another agent, not a person.
    MachinePrompt,
    /// Candidates were found, but none of a kind the automatic block carries.
    KindFiltered,
    /// Every candidate left was harness text or boilerplate.
    BoilerplateOnly,
    /// The block would have rested on keyword-only hits, with no vector hit.
    KeywordOnly,
    /// The pool reached its minimum only through items this session already received.
    AlreadyDelivered,
    /// The payload named no session, so the session's own work could not be left out.
    NoSession,
}

impl DecisionReason {
    /// The `reason=` word of the timing log, the serde name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::OnTopic => "on_topic",
            Self::TrialHoldout => "trial_holdout",
            Self::LookalikeOnly => "lookalike_only",
            Self::BelowFloor => "below_floor",
            Self::ThinPool => "thin_pool",
            Self::NoCandidates => "no_candidates",
            Self::TooShort => "too_short",
            Self::MachinePrompt => "machine_prompt",
            Self::KindFiltered => "kind_filtered",
            Self::BoilerplateOnly => "boilerplate_only",
            Self::KeywordOnly => "keyword_only",
            Self::AlreadyDelivered => "already_delivered",
            Self::NoSession => "no_session",
        }
    }
}

pub(crate) fn log_injection_detail(
    hook: &str,
    query: &str,
    total_items: usize,
    anti_count: usize,
    stdout_bytes: usize,
    scored: &[ScoredResult],
) {
    let disabled = std::env::var("CSR_NO_TIMING_DETAIL").ok();
    if disabled.as_deref() == Some("1") {
        return;
    }
    let Some(path) = crate::telemetry::default_log_path() else {
        return;
    };
    let Ok(salt) = load_salt(&path) else {
        return;
    };
    if let Some(line) = detail_line(
        disabled.as_deref(),
        &salt,
        hook,
        query,
        total_items,
        anti_count,
        stdout_bytes,
        scored,
    ) {
        crate::telemetry::append_timing_line(&line);
    }
}

#[allow(clippy::too_many_arguments)]
fn detail_line(
    disabled: Option<&str>,
    salt: &[u8],
    hook: &str,
    query: &str,
    total_items: usize,
    anti_count: usize,
    stdout_bytes: usize,
    scored: &[ScoredResult],
) -> Option<String> {
    if disabled == Some("1") {
        return None;
    }
    let top_scores: Vec<String> = scored
        .iter()
        .take(3)
        .map(|s| format!("{:.3}/{}", s.final_score, s.source))
        .collect();
    let ancestry_candidates = scored
        .iter()
        .filter(|result| {
            result
                .signals
                .iter()
                .any(|signal| matches!(signal, Signal::AncestryDecay(_)))
        })
        .count();
    Some(format!(
        "CSR {} inject: {} items={} anti={} ancestry={} stdout={}B top=[{}]",
        hook,
        query_fields(Some(salt), query),
        total_items,
        anti_count,
        ancestry_candidates,
        stdout_bytes,
        top_scores.join(", "),
    ))
}

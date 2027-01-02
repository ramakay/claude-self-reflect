//! Lifecycle-aware weight profiles for LAPI (Lifecycle-Aware Predictive Injection).
//!
//! Different hook phases need different retrieval priorities:
//! - SessionStart: strategies + anti-patterns (big picture)
//! - PromptSubmit: code context + error solutions (specific help)
//! - Stop: stuck patterns + iteration learnings (escape hatch)
//! - PreCompact: session state (preserve work)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HookPhase {
    SessionStart,
    PromptSubmit,
    Stop,
    PreCompact,
}

#[derive(Debug, Clone, Copy)]
pub struct WeightProfile {
    pub semantic: f32,
    pub recency: f32,
    pub file_overlap: f32,
    pub error_match: f32,
    pub phase_boost: f32,
}

impl WeightProfile {
    pub fn for_phase(phase: HookPhase) -> Self {
        match phase {
            HookPhase::SessionStart => Self {
                semantic: 0.25,
                recency: 0.10,
                file_overlap: 0.15,
                error_match: 0.10,
                phase_boost: 0.40,
            },
            HookPhase::PromptSubmit => Self {
                semantic: 0.30,
                recency: 0.25,
                file_overlap: 0.20,
                error_match: 0.10,
                phase_boost: 0.15,
            },
            HookPhase::Stop => Self {
                semantic: 0.20,
                recency: 0.10,
                file_overlap: 0.10,
                error_match: 0.25,
                phase_boost: 0.35,
            },
            HookPhase::PreCompact => Self {
                semantic: 0.30,
                recency: 0.30,
                file_overlap: 0.15,
                error_match: 0.05,
                phase_boost: 0.20,
            },
        }
    }
}

/// Phase-specific boost: how well does this result's TYPE match what this phase needs?
pub fn compute_phase_boost(source: &str, tags: &[String], phase: HookPhase) -> f32 {
    match phase {
        HookPhase::SessionStart => {
            if tags.iter().any(|t| t.starts_with("outcome_")) {
                return 1.0;
            }
            if source == "anti_pattern" {
                return 0.9;
            }
            if source == "reflection" {
                return 0.7;
            }
            0.2
        }
        HookPhase::PromptSubmit => {
            if source == "code_evolution" {
                return 0.9; // v9: structural context is high-priority
            }
            if source == "consolidated_fact"
                || tags.iter().any(|t| t.starts_with("consolidated_fact"))
            {
                return 0.85; // v9: conventions and decisions
            }
            if source == "chunk" {
                return 0.8;
            }
            if tags.iter().any(|t| t == "error_recovery") {
                return 1.0;
            }
            if source == "reflection" {
                return 0.5;
            }
            0.3
        }
        HookPhase::Stop => {
            if source == "anti_pattern" {
                return 1.0;
            }
            if tags.iter().any(|t| t.starts_with("iteration_")) {
                return 0.9;
            }
            0.2
        }
        HookPhase::PreCompact => {
            if tags.iter().any(|t| t == "session_story") {
                return 1.0;
            }
            if source == "reflection" {
                return 0.7;
            }
            0.3
        }
    }
}

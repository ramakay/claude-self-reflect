use super::*;

// --- episode_carries_state tests (Tier-0 anchor selection) ---

fn minimal_episode(request: &str, completed: &str, next_steps: Option<&str>) -> Episode {
    use crate::hooks::stop::Episode;
    Episode {
        schema: "v2".into(),
        session_id: "s".into(),
        project: "p".into(),
        timestamp: "2026-07-07T12:00:00Z".into(),
        request: request.into(),
        investigated: vec![],
        completed: completed.into(),
        next_steps: next_steps.map(String::from),
        blockers: None,
        outcome: "success".into(),
        error_signatures: vec![],
        tools_used: vec![],
        files_modified: vec![],
        message_count: 10,
        duration_minutes: 5,
        todos: vec![],
        approved_plan: None,
        prev_episode_id: None,
        error_count: None,
        top_errors: vec![],
        steer_count: None,
        steers: vec![],
        instrumentation_version: None,
        correction_count: None,
        recap_evidence_version: None,
        anchor_request: None,
        completions: vec![],
        completions_untied: false,
        anchor_receipts: None,
        compact_anchor: None,
        late_errors: false,
        closing_success: false,
        closing_ended: false,
        final_failed: false,
        closing_receipt: true,
        outcome_version: Some(1),
        latest_ask: None,
        watermark: None,
        recap_extras: Default::default(),
        anchors: vec![],
    }
}

const COMPACT_TASKS: [&str; 3] = [
    "Design the GitHub discussion side pane for users.",
    "Show the subscription cost as a percentage of usage.",
    "Drive release readiness and verify all candidate checks.",
];

fn lineage_episodes(ids: &[&str]) -> Vec<(Episode, String)> {
    ids.iter()
        .map(|id| {
            let mut ep = minimal_episode("Fix the auth middleware regression", "", None);
            ep.session_id = (*id).into();
            (ep, format!("{id} ago"))
        })
        .collect()
}

fn session_ids(episodes: &[(Episode, String)]) -> Vec<&str> {
    episodes
        .iter()
        .map(|(e, _)| e.session_id.as_str())
        .collect()
}

fn learnt_input(source: Option<&str>, session_id: &str) -> HookInput {
    HookInput {
        source: source.map(String::from),
        session_id: Some(session_id.into()),
        ..Default::default()
    }
}

#[path = "session_start_tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "session_start_tests/episode_relative_tests.rs"]
mod episode_relative_tests;

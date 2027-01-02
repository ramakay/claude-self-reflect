use super::*;
use crate::hooks::stop::{CompletionReceipt, Episode, TodoItem};

fn episode() -> Episode {
    Episode {
        schema: "session_episode/v2".into(),
        session_id: "session-1".into(),
        project: "csr".into(),
        timestamp: "2026-08-07T10:00:00Z".into(),
        request: "Fix\nthe recap composer".into(),
        investigated: vec![],
        completed: "Implemented deterministic recap output".into(),
        next_steps: Some("Run the integration suite".into()),
        blockers: Some("waiting for storage migration".into()),
        outcome: "partial".into(),
        error_signatures: vec![],
        tools_used: vec![],
        files_modified: vec![],
        message_count: 4,
        duration_minutes: 12,
        todos: vec![
            TodoItem {
                content: "wire session start".into(),
                status: "pending".into(),
            },
            TodoItem {
                content: "write composer".into(),
                status: "completed".into(),
            },
        ],
        approved_plan: None,
        prev_episode_id: None,
        error_count: None,
        top_errors: vec![],
        steer_count: None,
        steers: vec![],
        instrumentation_version: None,
        correction_count: None,
        recap_evidence_version: Some(crate::hooks::stop::RECAP_EVIDENCE_VERSION),
        anchor_request: Some("Fix the recap composer".into()),
        completions: vec![CompletionReceipt {
            claim: "Implemented deterministic recap output".into(),
            receipt: "abc1234".into(),
        }],
        completions_untied: false,
        anchor_receipts: None,
        compact_anchor: None,
        late_errors: false,
        closing_success: false,
        closing_ended: false,
        final_failed: false,
        closing_receipt: false,
        outcome_version: None,
        latest_ask: None,
        watermark: None,
        recap_extras: Default::default(),
        anchors: vec![],
    }
}

// ---- session evidence clauses (hooks::recap_evidence) ----

impl RecapFeeds {
    fn empty() -> Self {
        Self {
            settled: vec![],
            still_open: vec![],
            retired_while_away: vec![],
            corrections: vec![],
            open_proposals: 0,
            native_warn: None,
            top_dream: None,
        }
    }
}

#[path = "recap_tests/composed_recap_tests.rs"]
mod composed_recap_tests;

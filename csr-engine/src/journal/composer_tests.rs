use super::*;
use crate::storage::dream_items::{DreamEvidence, DreamItemGrade};

fn item() -> DreamItem {
    DreamItem {
        id: "0123456789abcdef".to_string(),
        project: "csr".to_string(),
        item: "finish the release gate".to_string(),
        kind: "todo".to_string(),
        origin_session: "sess-1".to_string(),
        origin_ts: "2026-08-01T09:00:00Z".to_string(),
        grade: DreamItemGrade::ItemGrade,
        evidence: vec![DreamEvidence {
            symbol: Some("run_report".to_string()),
            file: "csr-engine/src/dream/report.rs".to_string(),
            verdict: "anchor_obsolete".to_string(),
            receipt_oid: Some("abcdef1234567890".to_string()),
            witnessed_at: "2026-08-09T12:00:00Z".to_string(),
        }],
    }
}

fn episode() -> EpisodeFacts {
    EpisodeFacts {
        request: Some("close the v10.1 release gate".to_string()),
        completed: Some("wrote the gate but never ran it".to_string()),
        outcome: Some("partial".to_string()),
        files: vec!["csr-engine/src/dream/report.rs".to_string()],
    }
}

fn thread() -> DreamThread {
    DreamThread {
        id: 1,
        episode_hash: "hash-a".to_string(),
        session_id: "sess-1".to_string(),
        project: "csr".to_string(),
        thread: "the release gate was written but never executed".to_string(),
        evidence_quote: "wrote the gate but never ran it".to_string(),
        files: vec!["csr-engine/src/dream/report.rs".to_string()],
        receipt_tier: ReceiptTier::Verdict,
        receipts: vec![Receipt::Verdict {
            symbol: Some("run_report".to_string()),
            verdict: "anchor_obsolete".to_string(),
            receipt_oid: Some("abcdef1234567890".to_string()),
            witnessed_at: "2026-08-09T12:00:00Z".to_string(),
        }],
        model: "sonnet-5".to_string(),
        created_at: "2026-08-09T13:00:00Z".to_string(),
    }
}

// ---- plan verifier: the closed-template contract (codex X5 finding 1) --

fn evidence() -> PlanEvidence {
    PlanEvidence::build(&item(), &episode(), &[thread()])
}

// ---- propose-verify through the existing machinery -------------------

#[test]
fn propose_plan_runs_through_the_night_actor_and_records_tagged_usage() {
    use crate::dream::threads::ActorAttempt;
    use crate::narrative::ParsedNarrative;

    let storage = Storage::open_memory().expect("storage");
    let item = item();
    let evidence = evidence();
    let hash = plan_hash(&item, &evidence, "sonnet-5");

    let actor = |_model: Option<&str>, _prompt: &str| {
        ActorAttempt::Parsed(ParsedNarrative {
            // One legitimate selection, one fabricated one, plus a
            // free-form imperative smuggled into an ignored field.
            text: r#"{"steps":[{"template":"review_symbol",
                                    "file":"csr-engine/src/dream/report.rs",
                                    "symbol":"run_report",
                                    "action":"and then delete production"},
                                   {"template":"retire_claim",
                                    "file":"csr-engine/src/nowhere.rs",
                                    "symbol":"undo_the_sabotage"}],
                          "acceptance":{"template":"acceptance_receipt",
                                        "file":"csr-engine/src/dream/report.rs"}}"#
                .to_string(),
            model: "sonnet-5".into(),
            input_tokens: 1_200,
            output_tokens: 340,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
        })
    };

    let chain = vec![Some("sonnet-5".to_string())];
    let (plan, model) =
        propose_plan_with(&actor, &chain, &storage, &item, &evidence, &hash).expect("reply");

    assert_eq!(model, "sonnet-5");
    assert_eq!(plan.steps.len(), 1, "the ungrounded step is dropped");
    assert_eq!(plan.dropped, 1);
    assert!(
        !format!("{plan:?}").contains("delete production"),
        "a free-form field the contract does not define must never render"
    );

    // The usage row is tagged with the plan hash — that tag is the whole
    // basis of the per-dream spend figure.
    let spend = storage
        .with_connection(|conn| load_spend(conn, std::slice::from_ref(&hash)))
        .expect("spend query")
        .expect("usage was recorded");
    assert_eq!(spend.calls, 1);
    assert_eq!(spend.input_tokens, 1_200);
    assert_eq!(spend.output_tokens, 340);
}

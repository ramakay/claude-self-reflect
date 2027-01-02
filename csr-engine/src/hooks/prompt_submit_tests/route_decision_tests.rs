use super::*;

pub(super) fn effects(engine: &Engine) -> PendingEffects {
    PendingEffects {
        trial_line: None,
        reason: None,
        storage: engine.storage().clone(),
        receipts: engine.storage().clone(),
        impressions: Vec::new(),
        retrievals: Vec::new(),
        dream_claims: Vec::new(),
        withheld_claims: Vec::new(),
        prompt_id: None,
        serve_only: false,
    }
}

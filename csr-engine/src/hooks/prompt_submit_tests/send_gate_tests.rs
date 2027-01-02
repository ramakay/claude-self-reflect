use super::*;

/// A claim is a receipt only when its line went out: an unacknowledged render
/// and a line the send gate withheld both give it back.
#[test]
fn undelivered_or_withheld_dream_claim_is_released_but_a_delivered_one_survives() {
    use crate::storage::dream_delivery::{already_delivered, claim_delivery, DeliveryChannel};
    let storage = std::sync::Arc::new(crate::storage::Storage::open_memory().unwrap());
    // A delivered claim stays, so it goes last: no later case could claim again.
    for (acknowledged, withheld, delivered) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        assert!(claim_delivery(
            &storage,
            "dream",
            DeliveryChannel::Prompt,
            Some("session")
        ));
        let mut pending = PendingEffects {
            trial_line: None,
            reason: None,
            storage: storage.clone(),
            receipts: storage.clone(),
            impressions: Vec::new(),
            retrievals: Vec::new(),
            dream_claims: vec![("dream".into(), Some("session".into()))],
            withheld_claims: Vec::new(),
            prompt_id: None,
            serve_only: false,
        };
        let held = || {
            storage
                .with_connection(|conn| {
                    Ok(already_delivered(conn, "dream", DeliveryChannel::Prompt))
                })
                .unwrap()
        };
        if withheld {
            pending.withhold_dream_claims(0);
        }
        if acknowledged {
            pending.commit_exposures();
            pending.commit_retrievals();
        }
        // Nothing is deleted while the render may still hold admission.
        assert!(held(), "acknowledged={acknowledged} withheld={withheld}");
        drop(pending);
        assert_eq!(
            held(),
            delivered,
            "acknowledged={acknowledged} withheld={withheld}"
        );
    }
}

//! Import-side attribution scanner (Journal v4 P4b).
//!
//! When the user pastes a journal copy block into a fresh session, the block's
//! marker line travels with it into that session's transcript. This module is
//! the only place a marker becomes a binding.
//!
//! Three properties, all deliberate:
//!
//! * **Binding is evidence.** The scanner reads the chunks that were actually
//!   parsed for embedding — the same text the corpus keeps. No marker in that
//!   text, no binding. There is no heuristic fallback, no fuzzy title match,
//!   nothing that infers use from timing.
//! * **The marker is retained, not suppressed.** It is scanned from imported
//!   content precisely because the anti-contamination machinery lets it
//!   through; see `storage::dream_attribution` for why that is correct and
//!   for the standing regression that pins it.
//! * **Fail-soft.** A binding failure is logged and import continues. Losing
//!   an attribution costs a metric; failing an import costs the corpus.

use crate::import::ConversationChunk;
use crate::storage::{dream_attribution, Storage};

/// Scan one conversation's parsed chunks for attribution markers and bind
/// each distinct dream to this conversation. Returns the number of NEW
/// bindings written (re-imports write none).
///
/// `conversation_id` is the transcript's own id — the session that carried
/// the pasted prompt.
pub fn bind_markers(
    storage: &Storage,
    conversation_id: &str,
    chunks: &[ConversationChunk],
) -> usize {
    let mut dream_ids: Vec<String> = Vec::new();
    for chunk in chunks {
        for id in dream_attribution::scan_markers(&chunk.content) {
            if !dream_ids.contains(&id) {
                dream_ids.push(id);
            }
        }
    }
    if dream_ids.is_empty() {
        return 0;
    }

    let mut bound = 0usize;
    for dream_id in &dream_ids {
        match storage
            .with_connection(|conn| dream_attribution::bind_marker(conn, dream_id, conversation_id))
        {
            Ok(true) => bound += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    dream = %dream_id,
                    conversation = %conversation_id,
                    "dream attribution binding failed (non-fatal, import continues)"
                );
            }
        }
        // Attach the outcome once the bound session has an episode. Attempted
        // on EVERY pass, not only the one that created the binding: at first
        // import the session is usually still running and has no episode yet,
        // so the outcome can only land on a later pass. A no-op when there is
        // nothing to attach.
        if let Err(error) =
            storage.with_connection(|conn| dream_attribution::refresh_outcome(conn, dream_id))
        {
            tracing::debug!(
                %error,
                dream = %dream_id,
                "dream outcome refresh unavailable (non-fatal)"
            );
        }
    }
    if bound > 0 {
        tracing::info!(
            conversation = %conversation_id,
            bound,
            "bound pasted dream prompt(s) to their originating dreams"
        );
    }
    bound
}

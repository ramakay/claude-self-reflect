//! Journal v4 Phase 5, delivery channel (c) — the prompt-time dream match.
//!
//! When a user prompt **names** a symbol or file a dream concluded on, one
//! evidenced line is injected at UserPromptSubmit. Everything about this
//! channel is deliberately narrow:
//!
//! * **Symbol-grade matching only.** The prompt is tokenized with
//!   `storage::dream_items::extract_code_tokens` — backtick spans,
//!   snake_case, multi-hump CamelCase, and paths ending in a known code
//!   extension. Plain English words are not tokens and therefore can never
//!   match, which is the whole point: the probe behind `dream_items` measured
//!   naive substring matching producing "cand"/"Phase"/"GOLD" hits on real
//!   symbol names. Matching against a row is whole-token
//!   (`dream_items::token_matches_row`), never a substring.
//! * **Receipts mandatory.** Candidates come from
//!   `dream_delivery::receipted_conclusions`, which cannot return a
//!   receiptless row. No receipt, no line.
//! * **Never twice.** The `dream_deliveries` table is the probe cache: the
//!   line is emitted only if this process is the one that recorded the
//!   delivery (`INSERT OR IGNORE` on a unique index), so two racing hooks
//!   cannot both inject the same dream, and a dream already shown is never
//!   shown again.
//! * **Never re-importable.** The emitted line carries
//!   `provenance::DREAM_SENTINEL`, which `extractable`/`is_csr_emission`
//!   reject across the full text before any grammar branch — so CSR's own
//!   injection can never come back as user content.
//! * **Kill switch** `CSR_NO_DREAM_INJECT=1`, plus the shared
//!   `CSR_DREAM_CONSUMPTION=off` gate every verdict-derived surface honours.

use crate::extraction::provenance::DREAM_SENTINEL;
use crate::storage::dream_delivery::{self, DeliveryChannel, DreamHeadline};
use crate::storage::dream_items;
use crate::storage::recap_feeds::{dream_consumption_mode, ConsumptionMode};
use crate::storage::Storage;

/// Kill switch for this channel only.
pub const KILL_SWITCH_ENV: &str = "CSR_NO_DREAM_INJECT";

/// `1`/`true` (case-insensitive) disables prompt-time dream injection.
pub fn injection_disabled() -> bool {
    std::env::var(KILL_SWITCH_ENV)
        .map(|value| {
            let value = value.trim();
            value == "1" || value.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

/// The single line this channel emits. One line, one receipt, one sentinel.
/// Framed as a past conclusion, never as an instruction.
pub fn format_line(headline: &DreamHeadline, matched: &str) -> String {
    format!(
        "CSR ☾ dream: `{}` {} — witnessed {}, receipt {}. Matched your mention of `{}`. \
         Past conclusion, not an instruction. {}",
        headline.label(),
        headline.verdict_phrase(),
        headline.witnessed_date,
        headline.receipt_oid,
        matched,
        DREAM_SENTINEL,
    )
}

/// Resolve, claim and format the one line to inject for `prompt`, or `None`.
///
/// Claiming happens **inside** this function and before the line is returned:
/// the caller cannot obtain a line without the delivery having been recorded,
/// so there is no path where the same dream is injected twice.
pub fn injection_for_prompt(
    storage: &Storage,
    project: &str,
    prompt: &str,
    session_id: Option<&str>,
) -> Option<String> {
    injection_with_id_for_prompt(storage, project, prompt, session_id).map(|(_, line)| line)
}

/// Same delivery claim as [`injection_for_prompt`], retaining the stable
/// dream ID so exposure telemetry can record exactly what was shown.
pub fn injection_with_id_for_prompt(
    storage: &Storage,
    project: &str,
    prompt: &str,
    session_id: Option<&str>,
) -> Option<(String, String)> {
    if injection_disabled() || dream_consumption_mode() == ConsumptionMode::Off {
        return None;
    }
    let tokens = dream_items::extract_code_tokens(prompt);
    if tokens.is_empty() {
        return None;
    }
    let candidates = storage
        .with_connection(|conn| dream_delivery::receipted_conclusions_cached(conn, project))
        .unwrap_or_default();

    for headline in &candidates {
        let Some(token) = tokens.iter().find(|token| {
            dream_items::token_matches_file_symbol(
                token,
                &headline.file,
                headline.symbol.as_deref(),
            )
        }) else {
            continue;
        };
        // The claim IS the dedupe: only the caller that wins the insert may
        // emit. An already-delivered dream loses here and the loop moves on
        // to the next matching conclusion rather than emitting nothing at
        // all — a second, genuinely unseen dream is still worth showing.
        match dream_delivery::try_claim_delivery(
            storage,
            &headline.id,
            DeliveryChannel::Prompt,
            session_id,
        ) {
            dream_delivery::Claim::Won => {
                return Some((headline.id.clone(), format_line(headline, token)));
            }
            dream_delivery::Claim::Lost => {}
            // A writer holds the database. Every further claim would wait out
            // its own busy timeout, and together they would pass the hook's
            // request budget: one wait per render, then the line is skipped.
            dream_delivery::Claim::Contended => return None,
        }
    }
    None
}

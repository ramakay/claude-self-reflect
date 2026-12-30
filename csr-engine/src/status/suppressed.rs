//! What import kept out of the index: redacted secrets and loaded skill bodies.

use serde::Serialize;

use crate::storage::Storage;

/// What the shared secret scrubber has redacted from imported text.
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct SecretsRedactedStatus {
    pub total: i64,
    /// Non-zero kinds only, e.g. `{"github_token": 3}`.
    pub by_kind: std::collections::BTreeMap<String, i64>,
    /// `CSR_NO_SECRET_SCRUB=1` is set in the reporting process.
    pub disabled: bool,
}

impl SecretsRedactedStatus {
    pub(super) fn read(storage: &Storage) -> Self {
        let (total, by_kind) = storage.get_secrets_redacted().unwrap_or_default();
        Self {
            total,
            by_kind: by_kind.into_iter().collect(),
            disabled: crate::redact::scrub_disabled(),
        }
    }
}

/// Conversations whose chunk rows predate the secret scrubber. Import resumes
/// after the last message they cover.
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub struct LegacyFrontierStatus {
    /// A frontier is recorded: new messages import, scrubbed, after the stored rows.
    pub placed: i64,
    /// Import could not find where the stored rows end in the transcript, so it
    /// left the conversation alone (its new messages stay out) until it can.
    pub waiting: i64,
}

impl LegacyFrontierStatus {
    pub fn read(storage: &Storage) -> Self {
        let (placed, waiting) = storage.legacy_frontier_counts().unwrap_or_default();
        Self { placed, waiting }
    }
}

/// Loaded skill bodies import kept out of the index, over all files.
pub(super) fn skill_bodies(storage: &Storage) -> i64 {
    storage
        .get_meta_counter(crate::import::SKILL_BODIES_SUPPRESSED_KEY)
        .ok()
        .flatten()
        .unwrap_or(0)
}

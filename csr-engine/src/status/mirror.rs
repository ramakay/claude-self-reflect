use super::*;

/// The transcript mirror's footprint, summed from the `transcript_mirror`
/// state table. Never walks the mirror directory.
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct MirrorStatus {
    pub strip_pause: Option<String>,
    pub agent_capture: serde_json::Value,
    pub files: i64,
    pub source_bytes: i64,
    pub zst_bytes: i64,
    /// `source_bytes / zst_bytes`; 0 while the mirror is empty.
    pub ratio: f64,
    pub sealed: i64,
    pub sources_gone: i64,
    pub errors: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub last_sync: Option<String>,
    /// `CSR_NO_MIRROR=1` is set in the reporting process.
    pub disabled: bool,
}

impl MirrorStatus {
    pub(super) fn read(storage: &Storage) -> Self {
        let totals = storage.mirror_totals().unwrap_or_default();
        let ratio = if totals.zst_bytes > 0 {
            ((totals.source_bytes as f64 / totals.zst_bytes as f64) * 100.0).round() / 100.0
        } else {
            0.0
        };
        Self {
            strip_pause: None,
            agent_capture: crate::bridge::runs::counts(storage),
            files: totals.files,
            source_bytes: totals.source_bytes,
            zst_bytes: totals.zst_bytes,
            ratio,
            sealed: totals.sealed,
            sources_gone: totals.sources_gone,
            errors: storage
                .get_meta_counter(crate::storage::transcript_mirror::MIRROR_ERRORS_KEY)
                .ok()
                .flatten()
                .unwrap_or(0),
            last_error: storage
                .get_meta(crate::storage::transcript_mirror::MIRROR_LAST_ERROR_KEY)
                .ok()
                .flatten(),
            last_sync: storage
                .get_meta(crate::storage::transcript_mirror::MIRROR_LAST_SYNC_KEY)
                .ok()
                .flatten(),
            disabled: crate::mirror::mirror_disabled(),
        }
    }

    pub fn for_cli(storage: &Storage) -> Self {
        Self::read(storage)
    }
}

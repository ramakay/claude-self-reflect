//! CSR live bridge (`csr.bridge.item.v1`): local multi-agent event bus across
//! Claude Code, Codex CLI, and Antigravity (`agy`).
//!
//! On by default from setup (`<keep>/bridge.json`), kill switch `CSR_NO_BRIDGE=1`.
//! All items pass through the fail-closed sanitizer (`sanitize.rs`) and carry
//! the `[[CSR:BRIDGE]]` echo guard registered in `extraction::provenance` and
//! `import::contamination`.

pub mod agent_delivery;
pub mod agents;
pub mod agy;
pub(crate) mod api_lane;
pub(crate) mod api_ledger;
pub(crate) mod api_limits;
pub(crate) mod api_price;
pub(crate) mod api_source;
pub(crate) mod brief;
mod budget;
mod builder;
pub(crate) mod capacity;
pub mod claude;
mod claude_agents;
pub mod cli;
pub mod codex;
pub mod config;
mod dry_run;
pub(crate) mod duck_setting;
pub(crate) mod duck_verdict;
pub(crate) mod edit_spool;
pub mod feed;
pub mod fleet;
mod gate_delta;
pub(crate) mod gates;
pub(crate) mod goal_consumers;
pub mod goals;
mod guard;
pub(crate) mod handoff_config;
pub(crate) mod helper_assignment;
pub(crate) mod herdr_wake;
mod host_memory;
mod independent;
pub mod instructions;
pub(crate) mod integrity;
pub mod item;
pub mod kits;
pub(crate) mod launch;
pub(crate) mod lead;
mod loop_guard;
pub(crate) mod loop_watch;
mod message_cli;
pub(crate) mod native_wake;
pub mod offer;
pub(crate) mod pane_binding;
pub(crate) mod pane_seat;
mod pane_start;
pub(crate) mod pi_wake;
mod read_watch;
pub(crate) mod reader;
mod recipe;
pub mod routing;
mod run_cli;
pub(crate) mod run_state;
pub(crate) mod runs;
mod sandbox_watch;
pub mod sanitize;
pub mod schema;
pub mod scope;
pub mod setup_agy;
pub mod setup_codex_approvals;
pub(crate) mod setup_vendors;
pub(crate) mod standing;
pub mod store;
pub(crate) mod store_lead; // S12 WP2: bridge_lead_terms (declared here, not in store.rs, which is near 2,000 lines)
pub mod team;
mod verify;
pub(crate) mod wake_setting;
pub mod wake_wait;

#[cfg(test)]
mod late_edit_tests;

/// Explicitly unlock at the end of the operation. A helper forked by another
/// thread can still hold a duplicate of this open file description until exec.
/// Closing the file alone would leave the lock to that copy, and a caller that
/// tries once and gives up would skip its work.
#[derive(Debug)]
pub struct HeldFlock(std::fs::File);

impl HeldFlock {
    /// Keep `file`, which the caller has just locked.
    pub(crate) fn new(file: std::fs::File) -> Self {
        Self(file)
    }

    fn unlock(&self) -> std::io::Result<()> {
        fs2::FileExt::unlock(&self.0)
    }
}

impl std::ops::Deref for HeldFlock {
    type Target = std::fs::File;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for HeldFlock {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for HeldFlock {
    fn drop(&mut self) {
        let _ = self.unlock();
    }
}

pub fn poll_lead_monitor(keep: &std::path::Path, projects: &std::path::Path, now: f64) {
    lead::poll_once(keep, projects, now);
}

fn maintain_retention(keep: &std::path::Path, now: f64) {
    let Some(data_dir) = keep.parent() else {
        return;
    };
    let archive = data_dir.join("bridge-archive/archive.db");
    let db = store::default_path(keep);
    if db.exists() || archive.exists() {
        match store::BridgeStore::open(&db)
            .and_then(|store| store.maintain_retention(&archive, now))
        {
            Ok(0) => {}
            Ok(imported) => tracing::info!(imported, "imported bridge archive"),
            Err(error) => {
                tracing::warn!(error = %store::safe_err(&error), "bridge retention maintenance failed")
            }
        }
    }
}

/// Frozen schema version string for all live bridge items.
pub const SCHEMA: &str = "csr.bridge.item.v1";

/// Maximum age of a bridge hook delivery (24 hours).
pub const PUSH_WINDOW_SECS: f64 = 86_400.0;

/// Maximum UTF-8 byte length of a single-line item summary.
pub const MAX_SUMMARY_BYTES: usize = 240;

/// Maximum UTF-8 byte length of an optional item body (64 KiB).
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Maximum provenance hop chain length (anti-echo guard).
pub const MAX_CHAIN_LEN: usize = 3;

/// Maximum items injected per turn-boundary hook push.
pub const PUSH_MAX_ITEMS: usize = 2;

/// Maximum mid-turn addressed injections allowed within one running turn (Tier 1).
pub const MID_TURN_MAX_PER_TURN: i64 = 3;

/// Maximum UTF-8 byte length of a turn-boundary hook push block (including header and sentinel).
pub const PUSH_MAX_BYTES: usize = 512;

/// Per-item summary ceiling when two items share one 512-byte push block.
pub const PUSH_TWO_SUMMARY_BYTES: usize = 176;

/// Page size for `csr_bridge_pull(id, offset)` body reads (fits inside 20 KiB MCP cap).
pub const PULL_PAGE_BYTES: usize = 16 * 1024;

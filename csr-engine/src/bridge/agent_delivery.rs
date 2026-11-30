//! Delivery of items addressed to one child (`to = <parent>`, `data.to_agent = <agent_id>`).
use std::{io::Write, path::Path};

use super::agents::AgentKey;

/// Write at most one addressed item into the child's turn. True when it wrote one.
pub fn deliver_to_child(_keep: &Path, _key: &AgentKey, _w: &mut impl Write, _now: f64) -> bool {
    false // TODO(SUBAGENTS1 S3): delivery, last commit, gated on probe P1.
}

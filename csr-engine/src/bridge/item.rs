//! Frozen `csr.bridge.item.v1` item schema, deterministic blake3 ids,
//! strict validation, and bounded 512-byte turn-boundary prompt framing.

use anyhow::{bail, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    MAX_BODY_BYTES, MAX_CHAIN_LEN, MAX_SUMMARY_BYTES, PUSH_MAX_BYTES, PUSH_MAX_ITEMS,
    PUSH_TWO_SUMMARY_BYTES, SCHEMA,
};
use crate::extraction::provenance::BRIDGE_SENTINEL;
use crate::import::contamination::BRIDGE_HEADER;

/// Agent runtime that originated or receives a bridge item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
    Agy,
    Pi,
}

impl Provider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Pi => "pi",
        }
    }

    /// Plain display name shown to the person in the companion pane.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Agy => "Neon",
            Self::Pi => "Pi",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" | "neon" => Some(Self::Agy),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }
}

/// Typed item categories frozen for 10.1.3: 8 shared peer kinds plus `turn`
/// (rubber-duck subscriber-only stream of host turns).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Decision,
    FileChanged,
    Blocker,
    Task,
    WaitingOn,
    ContextState,
    Ask,
    Answer,
    Turn,
}

impl ItemKind {
    /// The 8 peer-shared kinds visible to enrolled peers and the companion pane.
    pub const SHARED: [Self; 8] = [
        Self::Decision,
        Self::FileChanged,
        Self::Blocker,
        Self::Task,
        Self::WaitingOn,
        Self::ContextState,
        Self::Ask,
        Self::Answer,
    ];

    /// All 9 frozen kinds including subscriber-only `turn`.
    pub const ALL: [Self; 9] = [
        Self::Decision,
        Self::FileChanged,
        Self::Blocker,
        Self::Task,
        Self::WaitingOn,
        Self::ContextState,
        Self::Ask,
        Self::Answer,
        Self::Turn,
    ];

    /// True for kinds delivered only to explicit `bridge_subscriptions` readers
    /// (never pushed in 512 B peer notices and never shown as pane rows by default).
    pub const fn is_stream_only(self) -> bool {
        matches!(self, Self::Turn)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::FileChanged => "file_changed",
            Self::Blocker => "blocker",
            Self::Task => "task",
            Self::WaitingOn => "waiting_on",
            Self::ContextState => "context_state",
            Self::Ask => "ask",
            Self::Answer => "answer",
            Self::Turn => "turn",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "decision" => Some(Self::Decision),
            "file_changed" => Some(Self::FileChanged),
            "blocker" => Some(Self::Blocker),
            "task" => Some(Self::Task),
            "waiting_on" => Some(Self::WaitingOn),
            "context_state" => Some(Self::ContextState),
            "ask" => Some(Self::Ask),
            "answer" => Some(Self::Answer),
            "turn" => Some(Self::Turn),
            _ => None,
        }
    }

    /// Plain verb used in the companion pane. `context_state` reads directly as
    /// a sentence ("Codex is at 84% of its window"), so its verb is empty.
    pub const fn pane_verb(self, addressed: bool) -> &'static str {
        match self {
            Self::Decision => "decided",
            Self::FileChanged => "changed",
            Self::Blocker => "blocked on",
            Self::Task if addressed => "hands off",
            Self::Task => "task",
            Self::WaitingOn => "waiting on",
            Self::ContextState => "",
            Self::Ask => "asks",
            Self::Answer => "answered",
            Self::Turn => "turn",
        }
    }
}

/// Content kind of an optional body stored in `bridge_bodies`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    Diff,
    File,
    Transcript,
    ToolOutput,
}

impl BodyKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Diff => "diff",
            Self::File => "file",
            Self::Transcript => "transcript",
            Self::ToolOutput => "tool_output",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "diff" => Some(Self::Diff),
            "file" => Some(Self::File),
            "transcript" => Some(Self::Transcript),
            "tool_output" => Some(Self::ToolOutput),
            _ => None,
        }
    }
}

/// Whether the item was observed directly by CSR hooks/tailers or reported by a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    Observed,
    AgentReported,
}

impl Trust {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::AgentReported => "agent_reported",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "observed" => Some(Self::Observed),
            "agent_reported" => Some(Self::AgentReported),
            _ => None,
        }
    }
}

/// Verified identity of the originating session. Bound by CSR from the hook
/// or ancestor process chain, never from model tool arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub provider: Provider,
    pub session: String,
    pub worktree: String,
}

/// Metadata for an optional body stored in `bridge_bodies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyMeta {
    pub kind: BodyKind,
    pub bytes: usize,
}

/// One typed bridge item (`csr.bridge.item.v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeItem {
    pub schema: String,
    pub id: String,
    pub seq: i64,
    pub room: String,
    pub origin: Origin,
    pub kind: ItemKind,
    pub summary: String,
    pub data: Value,
    pub to: Option<String>,
    pub body: Option<BodyMeta>,
    pub trust: Trust,
    pub chain: Vec<String>,
    pub caused_by: Option<String>,
    pub observed_at: f64,
    pub expires_at: Option<f64>,
}

/// Compute the deterministic room identifier (`r_<12 lowercase hex>`) from a
/// repository's canonical `git-common-dir`.
pub fn room_id(common_dir: &str) -> String {
    let hash = blake3::hash(common_dir.as_bytes()).to_hex();
    format!("r_{}", &hash[..12])
}

/// Compute the deterministic item identifier (`b1_<16 lowercase hex>`) for
/// idempotent retries.
pub fn item_id(room: &str, origin_session: &str, kind: ItemKind, event_key: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(room.as_bytes());
    hasher.update(b"\0");
    hasher.update(origin_session.as_bytes());
    hasher.update(b"\0");
    hasher.update(kind.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(event_key.as_bytes());
    let hex = hasher.finalize().to_hex();
    format!("b1_{}", &hex[..16])
}

pub fn is_valid_room_id(id: &str) -> bool {
    id.strip_prefix("r_")
        .is_some_and(|hex| hex.len() == 12 && hex.bytes().all(is_lower_hex))
}

pub fn is_valid_item_id(id: &str) -> bool {
    id.strip_prefix("b1_")
        .is_some_and(|hex| hex.len() == 16 && hex.bytes().all(is_lower_hex))
}

fn is_lower_hex(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'a'..=b'f')
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// Cut `s` to at most `max_bytes` UTF-8 bytes on a character boundary.
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let end = s.floor_char_boundary(max_bytes);
    &s[..end]
}

impl BridgeItem {
    /// Hook-observed final text shared with room peers. Ordinary turn-stream
    /// rows can contain a full prompt and tool outputs and stay subscriber-only.
    pub(crate) fn is_peer_reply(&self) -> bool {
        self.kind == ItemKind::Turn && self.data["channel"] == "peer_reply"
    }

    /// Validate every frozen invariant of `csr.bridge.item.v1`.
    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            bail!("unsupported bridge schema: {}", self.schema);
        }
        if !is_valid_item_id(&self.id) {
            bail!("invalid bridge item id: {}", self.id);
        }
        if self.seq < 0 {
            bail!("negative bridge item seq: {}", self.seq);
        }
        if !is_valid_room_id(&self.room) {
            bail!("invalid bridge room id: {}", self.room);
        }
        if self.origin.session.trim().is_empty()
            || self.origin.session.len() > 256
            || has_control(&self.origin.session)
        {
            bail!("invalid origin.session");
        }
        if !std::path::Path::new(&self.origin.worktree).is_absolute()
            || self.origin.worktree.trim() == "/"
            || has_control(&self.origin.worktree)
        {
            bail!("origin.worktree must be an absolute non-root path without control characters");
        }
        if self.summary.trim().is_empty() {
            bail!("bridge item summary is empty");
        }
        if self.summary.len() > MAX_SUMMARY_BYTES {
            bail!(
                "bridge item summary exceeds {} bytes ({})",
                MAX_SUMMARY_BYTES,
                self.summary.len()
            );
        }
        if has_control(&self.summary) {
            bail!("bridge item summary must be one line without control characters");
        }
        if !self.data.is_object() {
            bail!("bridge item data must be a JSON object");
        }
        if let Some(to) = &self.to {
            if to.trim().is_empty() || to.len() > 256 || has_control(to) {
                bail!("invalid bridge item recipient");
            }
        }
        if let Some(body) = &self.body {
            if body.bytes > MAX_BODY_BYTES {
                bail!(
                    "bridge body exceeds {} bytes ({})",
                    MAX_BODY_BYTES,
                    body.bytes
                );
            }
        }
        if self.chain.is_empty() || self.chain.len() > MAX_CHAIN_LEN {
            bail!(
                "bridge chain must hold 1..={} sessions (got {})",
                MAX_CHAIN_LEN,
                self.chain.len()
            );
        }
        if self.chain[0] != self.origin.session {
            bail!("bridge chain[0] must equal origin.session");
        }
        let mut seen = std::collections::HashSet::with_capacity(self.chain.len());
        for hop in &self.chain {
            if hop.trim().is_empty() || hop.len() > 256 || has_control(hop) {
                bail!("invalid session id in bridge chain");
            }
            if !seen.insert(hop.as_str()) {
                bail!("duplicate session in bridge chain");
            }
        }
        if let Some(parent) = &self.caused_by {
            if !is_valid_item_id(parent) {
                bail!("invalid caused_by item id: {parent}");
            }
        }
        if !self.observed_at.is_finite()
            || self
                .expires_at
                .is_some_and(|at| !at.is_finite() || at <= self.observed_at)
        {
            bail!("expires_at must be greater than observed_at");
        }
        Ok(())
    }
}

/// Short session label (at most 8 safe ASCII chars) for injection framing.
pub fn short_sid(session: &str) -> String {
    let cleaned: String = session
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(8)
        .collect();
    if cleaned.is_empty() {
        "session".to_string()
    } else {
        cleaned
    }
}

/// One brief tool-call record included in a `turn` item body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnToolBrief {
    pub name: String,
    pub detail: String,
}

/// Per-tool output cap inside a `turn` body before cutting with a marker.
const TURN_TOOL_DETAIL_CAP: usize = 2048;

/// Cut `text` to `cap` UTF-8 bytes, appending a visible truncation marker when cut.
pub fn truncate_with_marker(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let omitted = text.len().saturating_sub(cap);
    let marker = format!("\n[... truncated {omitted} bytes ...]");
    if cap <= marker.len() {
        return truncate_utf8(text, cap).to_string();
    }
    let head_cap = cap - marker.len();
    let head = truncate_utf8(text, head_cap);
    let real_omitted = text.len().saturating_sub(head.len());
    let final_marker = format!("\n[... truncated {real_omitted} bytes ...]");
    let keep = cap.saturating_sub(final_marker.len());
    format!("{}{final_marker}", truncate_utf8(text, keep))
}

/// Extract the single-line summary for a `turn` item from the prompt's first
/// non-empty line (or fallback label), capped to [`MAX_SUMMARY_BYTES`].
pub fn turn_summary_from_prompt(prompt: &str, fallback: &str) -> String {
    let first = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback);
    let single: String = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = single.trim();
    let chosen = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    truncate_utf8(chosen, MAX_SUMMARY_BYTES)
        .trim_end()
        .to_string()
}

/// Assemble a `turn` body (full prompt + brief tool calls + reply) bounded to
/// [`MAX_BODY_BYTES`] (64 KiB), cutting long tool outputs and overall overflow
/// with an explicit truncation marker.
pub fn format_turn_body(
    prompt: Option<&str>,
    reply: Option<&str>,
    tools: &[TurnToolBrief],
) -> String {
    let mut sections: Vec<String> = Vec::new();
    if let Some(p) = prompt.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("Prompt:\n{p}"));
    }
    if !tools.is_empty() {
        let mut lines = vec!["Tools:".to_string()];
        for t in tools {
            let name = t.name.trim();
            if name.is_empty() {
                continue;
            }
            let detail = t.detail.trim();
            if detail.is_empty() {
                lines.push(format!("- {name}"));
            } else {
                let cut = truncate_with_marker(detail, TURN_TOOL_DETAIL_CAP);
                lines.push(format!("- {name}: {cut}"));
            }
        }
        if lines.len() > 1 {
            sections.push(lines.join("\n"));
        }
    }
    if let Some(r) = reply.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("Reply:\n{r}"));
    }
    let assembled = sections.join("\n\n");
    truncate_with_marker(&assembled, MAX_BODY_BYTES)
}

/// Format at most 2 peer items into the bounded 512-byte turn-boundary prompt
/// block carrying `BRIDGE_HEADER` and closing `BRIDGE_SENTINEL`.
///
/// Stream-only items (`turn`) are always excluded from 512-byte peer pushes.
/// With 1 item, the summary gets up to 240 bytes; with 2 items, each summary is
/// cut on a UTF-8 character boundary to at most 176 bytes (or tighter if needed
/// so the complete block never exceeds 512 UTF-8 bytes).
pub fn format_injection(items: &[BridgeItem]) -> Option<String> {
    let batch: Vec<&BridgeItem> = items
        .iter()
        .filter(|i| !i.kind.is_stream_only())
        .take(PUSH_MAX_ITEMS)
        .collect();
    if batch.is_empty() {
        return None;
    }
    let prefixes: Vec<String> = batch
        .iter()
        .map(|item| {
            format!(
                "- {}:{} {} {}: ",
                item.origin.provider.as_str(),
                short_sid(&item.origin.session),
                item.kind.as_str(),
                item.id
            )
        })
        .collect();
    // Total fixed overhead: header + "\n" + each (prefix + "\n") + sentinel
    let fixed: usize = BRIDGE_HEADER.len()
        + 1
        + prefixes.iter().map(|p| p.len() + 1).sum::<usize>()
        + BRIDGE_SENTINEL.len();
    let remaining = PUSH_MAX_BYTES.saturating_sub(fixed);
    let cap_each = if batch.len() == 1 {
        remaining.min(MAX_SUMMARY_BYTES)
    } else {
        (remaining / batch.len()).min(PUSH_TWO_SUMMARY_BYTES)
    };
    if cap_each == 0 {
        return None;
    }

    let mut out = String::with_capacity(PUSH_MAX_BYTES);
    out.push_str(BRIDGE_HEADER);
    out.push('\n');
    for (item, prefix) in batch.iter().zip(&prefixes) {
        let single_line: String = item
            .summary
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let trimmed = single_line.trim();
        let summary = truncate_utf8(trimmed, cap_each).trim_end();
        if summary.is_empty() {
            continue;
        }
        out.push_str(prefix);
        out.push_str(summary);
        out.push('\n');
    }
    out.push_str(BRIDGE_SENTINEL);
    debug_assert!(out.len() <= PUSH_MAX_BYTES);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bridge")
    }

    #[test]
    fn golden_fixtures_for_all_nine_kinds_and_body_validate() {
        let dir = fixtures_dir();
        let expected = [
            ("decision.json", ItemKind::Decision),
            ("file_changed.json", ItemKind::FileChanged),
            ("blocker.json", ItemKind::Blocker),
            ("task.json", ItemKind::Task),
            ("waiting_on.json", ItemKind::WaitingOn),
            ("context_state.json", ItemKind::ContextState),
            ("ask.json", ItemKind::Ask),
            ("answer.json", ItemKind::Answer),
            ("turn.json", ItemKind::Turn),
            ("with_body.json", ItemKind::FileChanged),
        ];
        for (name, kind) in expected {
            let raw = std::fs::read_to_string(dir.join(name))
                .unwrap_or_else(|e| panic!("missing fixture {name}: {e}"));
            let item: BridgeItem = serde_json::from_str(&raw)
                .unwrap_or_else(|e| panic!("fixture {name} failed to deserialize: {e}"));
            item.validate()
                .unwrap_or_else(|e| panic!("fixture {name} failed validation: {e}"));
            assert_eq!(item.kind, kind, "{name}");
            let roundtrip: BridgeItem =
                serde_json::from_str(&serde_json::to_string(&item).unwrap()).unwrap();
            assert_eq!(item, roundtrip, "{name}");
        }
    }

    #[test]
    fn turn_items_are_excluded_from_peer_injection_and_turn_bodies_truncate_with_marker() {
        let room = room_id("/Users/dev/repo/.git");
        let turn_item = BridgeItem {
            schema: SCHEMA.into(),
            id: item_id(&room, "host-1", ItemKind::Turn, "t-1"),
            seq: 1,
            room,
            origin: Origin {
                provider: Provider::Claude,
                session: "host-1".into(),
                worktree: "/Users/dev/repo".into(),
            },
            kind: ItemKind::Turn,
            summary: turn_summary_from_prompt("First line\nSecond line", "turn"),
            data: serde_json::json!({"turn_id": "t-1"}),
            to: Some("peer-1".into()),
            body: None,
            trust: Trust::Observed,
            chain: vec!["host-1".into()],
            caused_by: None,
            observed_at: 1_795_730_000.0,
            expires_at: Some(1_795_816_400.0),
        };
        assert_eq!(turn_item.summary, "First line");
        assert_eq!(format_injection(&[turn_item]), None);

        let long_tool = TurnToolBrief {
            name: "Bash".into(),
            detail: "z".repeat(4000),
        };
        let body = format_turn_body(
            Some(&"p".repeat(1000)),
            Some(&"r".repeat(70_000)),
            &[long_tool],
        );
        assert!(body.len() <= MAX_BODY_BYTES, "len={}", body.len());
        assert!(body.contains("[... truncated "), "missing marker: {body}");
    }

    #[test]
    fn reject_fixtures_all_fail_deserialization_or_validation() {
        let raw = std::fs::read_to_string(fixtures_dir().join("rejects.json")).unwrap();
        let cases: Vec<Value> = serde_json::from_str(&raw).unwrap();
        assert!(cases.len() >= 8);
        for case in cases {
            let label = case["case"].as_str().unwrap_or("unnamed");
            let parsed = serde_json::from_value::<BridgeItem>(case["item"].clone());
            let rejected = match parsed {
                Err(_) => true,
                Ok(item) => item.validate().is_err(),
            };
            assert!(rejected, "reject fixture '{label}' unexpectedly validated");
        }
    }

    #[test]
    fn deterministic_ids_match_frozen_prefix_and_length() {
        let room = room_id("/Users/dev/repo/.git");
        assert!(is_valid_room_id(&room), "{room}");
        assert_eq!(room, room_id("/Users/dev/repo/.git"));
        assert_ne!(room, room_id("/Users/dev/other/.git"));

        let id = item_id(&room, "sess-1", ItemKind::Decision, "turn-4");
        assert!(is_valid_item_id(&id), "{id}");
        assert_eq!(id, item_id(&room, "sess-1", ItemKind::Decision, "turn-4"));
        assert_ne!(id, item_id(&room, "sess-1", ItemKind::Blocker, "turn-4"));
        assert_ne!(id, item_id(&room, "sess-2", ItemKind::Decision, "turn-4"));
    }

    #[test]
    fn format_injection_stays_within_512_bytes_and_triggers_contamination_registry() {
        let room = room_id("/Users/dev/repo/.git");
        let long_utf8 = "é".repeat(120); // 240 bytes
        let make = |idx: u8, provider: Provider, session: &str, kind: ItemKind| BridgeItem {
            schema: SCHEMA.into(),
            id: item_id(&room, session, kind, &format!("ev-{idx}")),
            seq: i64::from(idx),
            room: room.clone(),
            origin: Origin {
                provider,
                session: session.into(),
                worktree: "/Users/dev/repo".into(),
            },
            kind,
            summary: long_utf8.clone(),
            data: serde_json::json!({}),
            to: None,
            body: None,
            trust: Trust::Observed,
            chain: vec![session.into()],
            caused_by: None,
            observed_at: 1_795_730_000.0,
            expires_at: Some(1_795_816_400.0),
        };

        assert_eq!(format_injection(&[]), None);

        let one = make(1, Provider::Codex, "01a21ac7-ffff", ItemKind::Decision);
        let one_block = format_injection(std::slice::from_ref(&one)).unwrap();
        assert!(one_block.len() <= PUSH_MAX_BYTES, "len={}", one_block.len());
        assert!(one_block.contains(&long_utf8), "1 item keeps 240 B summary");
        let hits = crate::import::contamination::detect(&one_block);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].reason,
            crate::import::contamination::ContaminationReason::BridgeItem
        );
        assert!(crate::extraction::provenance::is_csr_emission(&one_block));

        let two = make(2, Provider::Agy, "ad6a4337-aaaa", ItemKind::Blocker);
        let three = make(3, Provider::Claude, "e8804001-bbbb", ItemKind::Ask);
        let two_block = format_injection(&[one, two, three]).unwrap();
        assert!(two_block.len() <= PUSH_MAX_BYTES, "len={}", two_block.len());
        assert_eq!(
            two_block.lines().count(),
            4,
            "header + 2 items + sentinel (3rd item dropped)"
        );
        let hits2 = crate::import::contamination::detect(&two_block);
        assert_eq!(hits2.len(), 1);
        assert_eq!(
            hits2[0].reason,
            crate::import::contamination::ContaminationReason::BridgeItem
        );
    }
}

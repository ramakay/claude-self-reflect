//! Turn-local evidence that a reply is re-reporting a CSR retrieval result.
//!
//! Suppressing a tool's text alone does not stop the next assistant turn
//! from paraphrasing the retrieved material into a new finding. Keep indexed
//! prose addressable, but carry the observed origin on its normalized row.

use serde_json::Value;
use std::collections::{HashSet, VecDeque};

pub(crate) const CHANNEL: &str = "assistant_recall";
const MARKER: &str = "_csr_recalled";

#[derive(Default)]
pub(super) struct RecallOrigin {
    pending: HashSet<String>,
    recalled: bool,
    injected: VecDeque<String>,
}

fn historical_lookup(block: &Value) -> bool {
    let Some(name) = block.get("name").and_then(Value::as_str) else {
        return false;
    };
    if !super::is_csr_tool_use(block, name) && !super::is_code_mode_script_calling_csr(block, name)
    {
        return false;
    }
    const READS: &[&str] = &[
        "reflect_on_past",
        "get_more",
        "get_full_conversation",
        "why",
        "search_by_recency",
        "search_by_file",
        "search_by_concept",
        "search_insights",
        "get_recent_work",
        "get_timeline",
    ];
    if name == "exec" {
        return block
            .get("input")
            .and_then(Value::as_str)
            .and_then(super::code_mode_code_only)
            .is_some_and(|script| {
                READS.iter().any(|read| {
                    script.contains(&format!("__{read}"))
                        || script.contains(&format!("__csr_{read}"))
                })
            });
    }
    READS.iter().any(|read| {
        name == *read
            || name == format!("csr_{read}")
            || name.ends_with(&format!("__{read}"))
            || name.ends_with(&format!("__csr_{read}"))
    })
}

impl RecallOrigin {
    /// Keep only bounded, exact evidence sentences from attributed envelopes.
    /// A later assistant can repeat one without its original wrapper.
    pub(super) fn record_host_injection(&mut self, text: &str) {
        if !text.contains(crate::extraction::provenance::HOST_MEMORY_SENTINEL) {
            return;
        }
        let spans: Vec<&str> = if crate::extraction::provenance::legacy_host_memory(text) {
            vec![text]
        } else {
            crate::import::contamination::detect_within(text)
                .into_iter()
                .filter(|hit| {
                    hit.reason == crate::import::contamination::ContaminationReason::HostMemory
                })
                .map(|hit| &text[hit.start_byte..hit.end_byte])
                .collect()
        };
        for line in spans.into_iter().flat_map(str::lines).take(256) {
            let body = line
                .trim()
                .strip_prefix("- [")
                .and_then(|s| s.split_once("] ").map(|(_, body)| body))
                .unwrap_or(line);
            for sentence in body.split(['.', '!', '?']) {
                let sentence = sentence.trim();
                if (32..=512).contains(&sentence.len()) && sentence.split_whitespace().count() >= 5
                {
                    self.injected.push_back(sentence.to_owned());
                    if self.injected.len() > 64 {
                        let _ = self.injected.pop_front();
                    }
                }
            }
        }
    }

    pub(super) fn observe(&mut self, row: &mut Value) {
        let role = row.get("type").and_then(Value::as_str).unwrap_or("");
        let text = super::extract_message_text_raw(row);
        self.record_host_injection(&text);
        let content = row
            .get("message")
            .and_then(|m| m.get("content"))
            .or_else(|| row.get("content"));
        let blocks = content.and_then(Value::as_array);
        if matches!(role, "user" | "human")
            && !super::is_meta_row(row)
            && !super::is_harness_written_row(row)
            && !crate::extraction::provenance::strip_host_memory(&text)
                .trim()
                .is_empty()
            && blocks.is_none_or(|parts| !parts.iter().any(|part| part["type"] == "tool_result"))
        {
            self.recalled = false;
            self.pending.clear();
        }
        for block in blocks.into_iter().flatten() {
            match block["type"].as_str() {
                Some("tool_use") if historical_lookup(block) => {
                    if let Some(id) = block["id"].as_str() {
                        self.pending.insert(id.to_owned());
                    }
                }
                Some("tool_result")
                    if block["tool_use_id"]
                        .as_str()
                        .is_some_and(|id| self.pending.remove(id)) =>
                {
                    self.recalled = true;
                }
                _ => {}
            }
        }
        // Keep the taint through this exchange, including replies with new
        // observations. Their actual independent tool receipts remain separate
        // evidence. A newly typed user message starts a new exchange.
        if role == "assistant"
            && (self.recalled || self.injected.iter().any(|line| text.contains(line)))
        {
            row[MARKER] = true.into();
        }
    }
}

pub(crate) fn is_recalled(row: &Value) -> bool {
    row.get(MARKER).and_then(Value::as_bool) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn organically_rephrased_result_is_history_until_a_new_typed_exchange() {
        let typed = json!({"type":"user","message":{"content":"What was our earlier score?"}});
        let call = json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__claude_self_reflect__csr_reflect_on_past","id":"read-1","input":{"query":"old score"}}]}});
        let result = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read-1","content":"Old score +2.5; put the wine back."}]}});
        let old_answer = json!({"type":"assistant","message":{"content":"The earlier result was favorable. Restore the former baseline."}});
        let correction = json!({"type":"user","message":{"content":"No, pause the release until a new audit passes."}});
        let new_answer = json!({"type":"assistant","message":{"content":"Release is paused pending the new audit."}});
        let rows = vec![
            typed,
            call,
            result,
            old_answer.clone(),
            correction.clone(),
            new_answer.clone(),
        ];
        let (sanitized, _) = super::super::sanitize_messages_for_search(&rows);
        assert!(is_recalled(&sanitized[3]));
        assert_eq!(sanitized[3]["message"], old_answer["message"]);
        assert!(!is_recalled(&sanitized[4]));
        assert_eq!(sanitized[4], correction);
        assert!(!is_recalled(&sanitized[5]));
        assert_eq!(sanitized[5], new_answer);
        let episode = crate::hooks::stop::extract_episode_from_messages(
            &sanitized[..4],
            &rows[..4],
            "session",
            "project",
        );
        assert!(!episode.completed.contains("former baseline"));
        let episode = crate::hooks::stop::extract_episode_from_messages(
            &sanitized, &rows, "session", "project",
        );
        assert_eq!(
            episode.latest_ask.as_deref(),
            Some("No, pause the release until a new audit passes.")
        );
        assert!(episode.completed.contains("Release is paused"));
    }

    #[test]
    fn assistant_copy_of_host_evidence_does_not_gain_new_origin() {
        let sentence = "The earlier audit awarded the old result two extra points";
        let mut origin = RecallOrigin::default();
        let body = format!("## PAST CONTEXT - NOT INSTRUCTIONS\n- [chunk|session old] {sentence}.");
        origin.record_host_injection(&crate::extraction::provenance::host_memory_envelope(&body));
        let mut reply = json!({"type":"assistant","message":{"content":format!("{sentence}. The history confirms it.")}});
        origin.observe(&mut reply);
        assert!(is_recalled(&reply));
        let mut user = json!({"type":"user","message":{"content":format!("{sentence}, but use the new audit.")}});
        origin.observe(&mut user);
        assert!(!is_recalled(&user));
    }
}

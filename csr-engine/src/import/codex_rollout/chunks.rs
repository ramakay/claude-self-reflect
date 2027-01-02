use super::*;

pub(super) fn visit_rollout_message_chunks<F>(
    metadata: &RolloutMetadata,
    message: &serde_json::Value,
    next_seq: &mut usize,
    event_seq: usize,
    tool_names: &mut std::collections::HashMap<String, String>,
    running_floor: &mut Option<TrustTier>,
    mut visit: F,
) -> Result<()>
where
    F: FnMut(ConversationChunk, ChunkEvidence) -> Result<()>,
{
    const BUDGET: usize = 900;
    if message
        .get("_csr_fork_context")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        *running_floor = Some(TrustTier::Unknown);
    }
    super::super::register_tool_uses(message, tool_names);
    let text = super::super::extract_message_text(message);
    let tool_context = super::super::extract_tool_context(message);
    let role = message
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let override_channel =
        if role == "assistant" && super::super::recall_origin::is_recalled(message) {
            Some(super::super::recall_origin::CHANNEL)
        } else {
            message
                .get("_csr_channel")
                .and_then(serde_json::Value::as_str)
        };
    let mut components = Vec::new();
    if !text.is_empty() {
        let channel = override_channel.unwrap_or(if role == "user" {
            "codex_user"
        } else {
            "codex_assistant"
        });
        components.push((channel.to_string(), text));
    }
    if !tool_context.is_empty() {
        components.push(("codex_assistant".to_string(), tool_context));
    }
    for (tool_name, body) in super::super::extract_tool_result_parts(message, tool_names) {
        components.push((format!("codex_tool:{tool_name}"), body));
    }
    let content = components
        .iter()
        .map(|(_, part)| part.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if content.is_empty() {
        return Ok(());
    }
    let author = super::super::classify_message_author(message);
    let message_key = message
        .get("uuid")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| crate::provenance::content_hash(&content));
    let observed_at = message
        .get("timestamp")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&metadata.timestamp)
        .to_string();
    let receipt_ref = message
        .get("_csr_receipt_ref")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let mut combined_start = 0usize;
    let mut parts = Vec::new();
    for (ordinal, (channel, component)) in components.into_iter().enumerate() {
        let context_floor = running_floor.unwrap_or(TrustTier::Unknown);
        let tier = crate::provenance::trust_for_channel(&channel, context_floor);
        let event = ProvenanceEvent {
            event_id: super::super::provenance_event_id(
                &metadata.conversation_id,
                &message_key,
                event_seq,
                &channel,
                ordinal,
            ),
            conversation_id: metadata.conversation_id.clone(),
            message_key: message_key.clone(),
            seq: event_seq,
            channel,
            trust_tier: tier,
            parent_event_id: None,
            receipt_kind: "jsonl".to_string(),
            receipt_ref: receipt_ref.clone(),
            observed_at: observed_at.clone(),
        };
        let combined_end = combined_start + component.len();
        parts.push(super::super::EventPart {
            event,
            text: component,
            combined_start,
            combined_end,
            chunk_offset: 0,
        });
        *running_floor = Some(match *running_floor {
            Some(floor) => floor.min(tier),
            None => tier,
        });
        combined_start = combined_end + 1;
    }
    let message_evidence = super::super::MessageEvidence { parts };
    let mut start = 0;
    while start < content.len() {
        let mut end = (start + BUDGET).min(content.len());
        end = content.floor_char_boundary(end);
        if end <= start {
            end = content.len();
        }
        let seq = *next_seq;
        let chunk = ConversationChunk {
            id: super::super::generate_chunk_id(&metadata.conversation_id, seq),
            conversation_id: metadata.conversation_id.clone(),
            project_name: metadata.project_name.clone(),
            timestamp: observed_at.clone(),
            content: content[start..end].to_string(),
            message_count: 1,
            summary: metadata.summary.clone(),
            author,
            seq,
            is_sidechain: metadata.is_subagent,
        };
        let mut evidence = std::collections::HashMap::new();
        super::super::attach_chunk_evidence(
            &chunk,
            super::super::slice_event_parts(&message_evidence, start, end),
            &mut evidence,
        );
        let chunk_evidence = evidence
            .remove(&chunk.id)
            .expect("non-empty rollout chunk has structural evidence");
        visit(chunk, chunk_evidence)?;
        *next_seq += 1;
        start = end;
    }
    Ok(())
}

// This preview is copied to every chunk. Match the Claude timeline preview,
// including on summary-only repairs. The message itself is chunked in full.

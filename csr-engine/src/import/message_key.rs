//! The key a Codex receipt carries for a message: its id, or the hash of the
//! text its chunks were made from. A mirrored row with the same key holds the
//! same words.

use std::collections::HashMap;

use serde_json::Value;

use crate::import;

/// `names` holds the tool calls seen so far, as the importer keeps them: hand
/// the same map over for every row of a conversation, in order.
pub(crate) fn of(message: &Value, names: &mut HashMap<String, String>) -> Option<String> {
    import::register_tool_uses(message, names);
    let mut components = vec![
        import::extract_message_text(message),
        import::extract_tool_context(message),
    ];
    components.retain(|part| !part.is_empty());
    components.extend(
        import::extract_tool_result_parts(message, names)
            .into_iter()
            .map(|(_, body)| body),
    );
    let content = components.join("\n");
    if content.is_empty() {
        return None;
    }
    Some(
        message
            .get("uuid")
            .and_then(Value::as_str)
            .map_or_else(|| crate::provenance::content_hash(&content), str::to_owned),
    )
}

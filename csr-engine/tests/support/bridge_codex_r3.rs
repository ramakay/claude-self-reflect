use super::*;

pub(super) fn update_plan(ordinal: u64, step: &str) -> Value {
    json!({
        "ordinal": ordinal,
        "type": "response_item",
        "payload": {
            "type": "function_call",
            "name": "update_plan",
            "arguments": json!({"plan": [{"step": step, "status": "in_progress"}]}).to_string()
        }
    })
}

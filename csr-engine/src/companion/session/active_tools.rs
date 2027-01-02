use serde_json::{json, Value};

const MAX_CALLS: usize = 128;

#[derive(Default)]
pub(super) struct ActiveTools {
    calls: Vec<Call>,
}

struct Call {
    id: String,
    name: String,
    at: f64,
    pending: bool,
}

impl ActiveTools {
    pub(super) fn observe(&mut self, row: &Value, kind: &str, at: Option<f64>) -> bool {
        let message = &row["message"];
        let content = &message["content"];
        match kind {
            "assistant" => {
                if matches!(
                    message["stop_reason"].as_str(),
                    Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
                ) {
                    return self.clear();
                }
                let Some(at) = at else { return false };
                let mut changed = false;
                for part in content.as_array().into_iter().flatten() {
                    if part["type"] == "tool_use" {
                        changed |= self.start(&part["id"], &part["name"], at);
                    }
                }
                changed
            }
            "user" | "human" => {
                let mut changed = false;
                let mut has_result = false;
                for part in content.as_array().into_iter().flatten() {
                    if part["type"] == "tool_result" {
                        has_result = true;
                        if let Some(id) = part["tool_use_id"].as_str() {
                            changed |= self.finish(id);
                        }
                    }
                }
                if !has_result && row["isMeta"] != true && is_new_prompt(content) {
                    changed |= self.clear();
                }
                changed
            }
            "attachment" => {
                let attachment = &row["attachment"];
                attachment["type"] == "queued_command"
                    && super::super::truthy(&attachment["humanTurn"])
                    && is_new_prompt(&attachment["prompt"])
                    && self.clear()
            }
            "system" => row["subtype"] == "compact_boundary" && self.clear(),
            _ => false,
        }
    }

    fn start(&mut self, id: &Value, name: &Value, at: f64) -> bool {
        let Some(id) = id.as_str().filter(|id| !id.is_empty() && id.len() <= 256) else {
            return false;
        };
        let Some(name) = name.as_str().filter(|s| safe_tool_name(s)) else {
            return false;
        };
        if self.calls.iter().any(|c| c.id == id) {
            return false;
        }
        if self.calls.len() == MAX_CALLS {
            let oldest_completed = self.calls.iter().position(|call| !call.pending);
            self.calls.remove(oldest_completed.unwrap_or(0));
        }
        self.calls.push(Call {
            id: id.to_owned(),
            name: name.to_owned(),
            at,
            pending: true,
        });
        true
    }

    fn finish(&mut self, id: &str) -> bool {
        let Some(call) = self.calls.iter_mut().find(|c| c.id == id && c.pending) else {
            return false;
        };
        call.pending = false;
        true
    }

    fn clear(&mut self) -> bool {
        let changed = !self.calls.is_empty();
        self.calls.clear();
        changed
    }

    pub(super) fn latest(&self) -> Value {
        self.calls
            .iter()
            .rfind(|c| c.pending)
            .map_or(Value::Null, |c| json!({"name": c.name, "at": c.at}))
    }
}

fn safe_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
}

fn is_new_prompt(content: &Value) -> bool {
    let typed = |text: &str| !text.trim().is_empty() && !text.trim_start().starts_with('<');
    content.as_str().is_some_and(typed)
        || content.as_array().into_iter().flatten().any(|part| {
            matches!(part["type"].as_str(), Some("image" | "document"))
                || (part["type"] == "text" && part["text"].as_str().is_some_and(typed))
        })
}

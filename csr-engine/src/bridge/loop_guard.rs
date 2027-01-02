//! Per-response guard shared by the supervisor and read-only agy tailer.

use serde_json::Value;

use super::{item::Provider, schema::LoopLimits};

mod codex_usage;
mod supervisor;
pub(super) use {codex_usage::CodexUsage, supervisor::supervise_stream};
#[cfg(test)]
mod tests;

const DISCARD: &str = "exceeded the output token limit";

#[derive(Debug)]
pub(super) struct Trip {
    pub step: Option<u64>,
    pub tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub repeated_line: Option<String>,
    reason: &'static str,
}

impl Trip {
    pub(super) fn report(&self, name: &str, pid: u32, action: &str) -> String {
        let step = self
            .step
            .map_or_else(|| "unknown".into(), |n| n.to_string());
        let usage = if let Some(tokens) = self.input_tokens {
            format!("{tokens} input tokens")
        } else {
            let tokens = self
                .tokens
                .map_or_else(|| "unknown".into(), |n| n.to_string());
            format!("{tokens} output tokens")
        };
        let summary = format!(
            "{action} · {name} · PID {pid} · step {step} · {usage} · {}",
            self.reason
        );
        match &self.repeated_line {
            Some(line) => format!("{summary}\nRepeated line: {line}"),
            None => summary,
        }
    }
}

#[derive(Default)]
struct Lines {
    digest: blake3::Hasher,
    preview: String,
    preview_chars: usize,
    nonblank: bool,
    previous: Option<blake3::Hash>,
    repeats: usize,
}

impl Lines {
    fn push(&mut self, text: &str, limit: usize) -> Option<String> {
        for fragment in text.split_inclusive('\n') {
            let part = fragment.strip_suffix('\n').unwrap_or(fragment);
            self.digest.update(part.as_bytes());
            self.nonblank |= part.chars().any(|c| !c.is_whitespace());
            for c in part.chars().take(80 - self.preview_chars) {
                self.preview.push(c);
                self.preview_chars += 1;
            }
            if part.len() != fragment.len() {
                if let Some(line) = self.end(limit) {
                    return Some(line);
                }
            }
        }
        None
    }

    fn end(&mut self, limit: usize) -> Option<String> {
        let current = self.digest.finalize();
        self.digest.reset();
        self.preview_chars = 0;
        let preview = std::mem::take(&mut self.preview);
        // agy can insert paragraph spacing between copies of the same line.
        if !std::mem::take(&mut self.nonblank) {
            return None;
        }
        if self.previous.replace(current) == Some(current) {
            self.repeats += 1;
        } else {
            self.repeats = 1;
        }
        (self.repeats > limit).then_some(preview.trim_end_matches('\r').to_owned())
    }
}

pub(super) struct Guard {
    limits: LoopLimits,
    step: Option<u64>,
    tokens: Option<u64>,
    lines: Lines,
    codex_item: Option<String>,
    codex_turn: u64,
}

impl Guard {
    pub(super) fn new(limits: LoopLimits) -> Self {
        Self {
            limits,
            step: None,
            tokens: None,
            lines: Lines::default(),
            codex_item: None,
            codex_turn: 0,
        }
    }

    fn trip(&self, reason: &'static str, repeated_line: Option<String>) -> Trip {
        Trip {
            step: self.step,
            tokens: self.tokens,
            input_tokens: None,
            repeated_line,
            reason,
        }
    }

    fn input_ceiling(&self, step: Option<u64>, input_tokens: u64) -> Option<Trip> {
        (input_tokens > self.limits.input_tokens).then_some(Trip {
            step,
            tokens: None,
            input_tokens: Some(input_tokens),
            repeated_line: None,
            reason: "input token ceiling",
        })
    }

    fn output_ceiling(&self, step: Option<u64>, output_tokens: u64) -> Option<Trip> {
        (output_tokens > self.limits.output_tokens).then_some(Trip {
            step,
            tokens: Some(output_tokens),
            input_tokens: None,
            repeated_line: None,
            reason: "output token ceiling",
        })
    }

    fn reset(&mut self, step: Option<u64>) {
        self.step = step;
        self.tokens = None;
        self.lines = Lines::default();
    }

    fn response(&mut self, text: &str, done: bool, tokens: Option<u64>) -> Option<Trip> {
        self.tokens = tokens.or(self.tokens);
        let limit = self.limits.repeated_lines;
        let repeated = self.lines.push(text, limit).or_else(|| {
            (done && self.lines.preview_chars > 0)
                .then(|| self.lines.end(limit))
                .flatten()
        });
        if repeated.is_some() {
            return Some(self.trip("consecutive repeated lines", repeated));
        }
        self.output_ceiling(self.step, self.tokens?)
    }

    pub(super) fn snapshot(&mut self, step: u64, text: &str) -> Option<Trip> {
        self.reset(Some(step));
        self.response(text, true, None)
    }

    pub(super) fn discard(&self, diagnostic: &str) -> Option<Trip> {
        diagnostic
            .to_ascii_lowercase()
            .contains(DISCARD)
            .then(|| self.trip(DISCARD, None))
    }

    pub(super) fn event(&mut self, provider: Provider, e: &Value) -> Option<Trip> {
        match provider {
            Provider::Pi => None,
            Provider::Agy => self.agy(e),
            Provider::Codex => self.codex(e),
            Provider::Claude => None,
        }
    }

    fn agy(&mut self, e: &Value) -> Option<Trip> {
        let step = &e["step_update"];
        let index = step["step_index"]
            .as_u64()
            .or_else(|| e["step_index"].as_u64());
        let is_response = step["step_type"] == "agent_response"
            || (step["step_type"].is_null() && step["text_delta"].is_string());
        if is_response && index != self.step {
            self.reset(index);
        }
        let tokens = step["usage"]["output_tokens"].as_u64();
        for v in [
            &e["error"],
            &e["message"],
            &e["error"]["message"],
            &e["result"]["error"],
            &e["result"]["error"]["message"],
            &e["result"]["message"],
            &e["result"]["termination_reason"],
            &step["error"],
            &step["error"]["message"],
            &step["message"],
            &step["status_message"],
        ] {
            if let Some(trip) = v.as_str().and_then(|s| self.discard(s)) {
                return Some(Trip {
                    step: index.or(trip.step),
                    tokens: tokens.or(trip.tokens),
                    ..trip
                });
            }
        }
        if !is_response {
            return None;
        }
        let usage = &step["usage"];
        let input = usage["input_tokens"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(usage["cache_read_tokens"].as_u64().unwrap_or_default());
        if let Some(trip) = self.input_ceiling(index, input) {
            return Some(trip);
        }
        self.response(
            step["text_delta"].as_str().unwrap_or_default(),
            step["state"] == "DONE",
            tokens,
        )
    }

    fn codex(&mut self, e: &Value) -> Option<Trip> {
        match e["type"].as_str()? {
            "turn.started" => {
                self.codex_turn += 1;
                self.codex_item = None;
                self.reset(Some(self.codex_turn));
                None
            }
            // Exec reports a turn total here. The rollout carries per-response usage.
            "turn.completed" => self.response("", true, None),
            "item.completed" if e["item"]["type"] == "agent_message" => {
                let step = self.step.or(Some(1));
                self.reset(step);
                self.response(e["item"]["text"].as_str().unwrap_or_default(), true, None)
            }
            "item.updated" if e["item"]["type"] == "agent_message" => {
                let id = e["item"]["id"].as_str()?;
                if self.codex_item.as_deref() != Some(id) {
                    self.codex_item = Some(id.into());
                    self.reset(self.step.or(Some(1)));
                }
                if let Some(delta) = e["item"]["delta"].as_str() {
                    self.response(delta, false, None)
                } else {
                    self.snapshot(self.step.unwrap_or(1), e["item"]["text"].as_str()?)
                }
            }
            _ => None,
        }
    }
}

//! What fills the context, and what the last turn added, from the transcript alone.
//!
//! No request is made and nothing is measured by Claude Code: the total is the newest reply's own
//! usage, and the parts are the text the transcript holds, sized by characters. Tool results, text
//! (the prompts, the replies, the tool calls) and what CSR's hooks injected are counted as the
//! rows go by. What the characters cannot explain is the floor under them, taken from the first
//! reply after the start or a compaction. At the start it is the setup (the system prompt, the
//! tool list, the memory files, the skill list); after a compaction it also holds the summary
//! that replaced the old context, which no row counts (`floor_name` says which).
//! The parts are scaled to the reply's real total, so every figure but the total is an estimate,
//! and the card says so.

use super::pyfmt::short;
use serde_json::{json, Value};

/// The rough size of a token in characters, for the parts' shares and the floor. Claude Code's own
/// /context gives about 3 for skills, and a fit over real sessions gives 2.4 to 3.
pub const CHARS_PER_TOKEN: f64 = 3.0;

/// What the floor holds, in words. Before any compaction it is the setup alone; after one it is the
/// summary as well, since the counts restart at the compaction and the summary is in no row.
pub fn floor_name(compacted: bool) -> &'static str {
    if compacted {
        "Summary + setup"
    } else {
        "Setup"
    }
}

/// Characters by what they were.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Chars {
    /// Tool results.
    pub tool: u64,
    /// What CSR's hooks put in.
    pub csr: u64,
    /// What the person typed.
    pub you: u64,
    /// Everything else the conversation holds: Claude's replies and tool calls, other hooks.
    pub text: u64,
}

impl Chars {
    fn since(self, base: Chars) -> Chars {
        Chars {
            tool: self.tool.saturating_sub(base.tool),
            csr: self.csr.saturating_sub(base.csr),
            you: self.you.saturating_sub(base.you),
            text: self.text.saturating_sub(base.text),
        }
    }
    fn sum(self) -> u64 {
        self.tool + self.csr + self.text + self.you
    }
    fn json(self) -> Value {
        json!({"tool": self.tool, "csr": self.csr, "text": self.text, "you": self.you})
    }
}

/// The running count for one session, kept beside the transcript reader.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    /// Characters since the start or the last compaction.
    seen: Chars,
    /// The newest main-thread reply: its total and the characters before it.
    reply: Option<(f64, Chars)>,
    /// The newest reply before the latest prompt: what "this turn" is measured from.
    turn_from: Option<(f64, Chars)>,
    /// The tokens no characters explain, fixed by the first reply after a start or a compaction.
    floor: Option<f64>,
    /// Whether the session has compacted: it outlives `compacted()`, which clears the counts.
    after_compaction: bool,
}

impl Tally {
    pub fn tool_result(&mut self, chars: usize) {
        self.seen.tool += chars as u64;
    }
    pub fn csr(&mut self, chars: usize) {
        self.seen.csr += chars as u64;
    }
    pub fn text(&mut self, chars: usize) {
        self.seen.text += chars as u64;
    }
    pub fn you(&mut self, chars: usize) {
        self.seen.you += chars as u64;
    }
    /// A prompt came in: the turn it starts is measured from the newest reply.
    pub fn prompt(&mut self) {
        self.turn_from = self.reply;
    }
    /// A compaction ended the old context: everything counted so far is gone.
    pub fn compacted(&mut self) {
        *self = Tally {
            after_compaction: true,
            ..Tally::default()
        };
    }
    /// A main-thread reply reported `total` tokens of context. Returns the kept figures.
    pub fn reply(&mut self, total: f64) -> Value {
        if self.floor.is_none() {
            let explained = self.seen.sum() as f64 / CHARS_PER_TOKEN;
            self.floor = Some((total - explained).clamp(0., total));
        }
        self.reply = Some((total, self.seen));
        json!({
            "total": total,
            "floor": self.floor,
            "after_compaction": self.after_compaction,
            "chars": self.seen.json(),
            "turn": self.turn_from.map(|(from, base)| json!({
                "from": from,
                "chars": self.seen.since(base).json(),
            })),
        })
    }
}

/// Split `tokens` over `chars` by share. All zero when there are no characters.
fn shared(tokens: f64, chars: Chars) -> [f64; 4] {
    let sum = chars.sum() as f64;
    if sum <= 0. || tokens <= 0. {
        return [0.; 4];
    }
    [chars.tool, chars.text, chars.csr, chars.you].map(|n| tokens * n as f64 / sum)
}

fn chars_of(v: &Value) -> Chars {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    Chars {
        tool: n("tool"),
        csr: n("csr"),
        you: n("you"),
        text: n("text"),
    }
}

/// The figure's breakdown of a context of `tokens` in a window of `size`, from the session's kept
/// figures. `Null` when there is nothing to base it on: no reply has been counted, or the total
/// no longer matches (a compaction since). Every part is in tokens and the parts add up to
/// `size`; `turn` is the last turn's change and its parts, when it grew.
pub fn figure(kept: &Value, tokens: f64, size: f64) -> Value {
    figure_for(kept, tokens, size, crate::bridge::item::Provider::Claude)
}

pub fn figure_for(
    kept: &Value,
    tokens: f64,
    size: f64,
    provider: crate::bridge::item::Provider,
) -> Value {
    // The kept figures belong to the newest reply: a total far from it is another context.
    let current = kept["total"]
        .as_f64()
        .is_some_and(|t| t > 0. && (tokens - t).abs() <= (t * 0.1).max(2_000.));
    if !(tokens > 0. && size >= tokens && current) {
        return Value::Null;
    }
    let floor = kept["floor"].as_f64().unwrap_or(0.).min(tokens);
    let [tool, text, csr, you] = shared(tokens - floor, chars_of(&kept["chars"]));
    // Characters that explain nothing leave their share in the floor.
    let floor = tokens - tool - text - csr - you;
    let turn = kept["turn"]
        .as_object()
        .and_then(|t| {
            let from = t.get("from")?.as_f64()?;
            let grew = tokens - from;
            (grew > 0.).then(|| {
                let [tool, text, csr, you] =
                    shared(grew, chars_of(t.get("chars").unwrap_or(&Value::Null)));
                json!({"grew": grew, "tool": tool, "text": text, "csr": csr, "you": you})
            })
        })
        .unwrap_or(Value::Null);
    let caption = caption_for(&turn, provider);
    json!({
        "caption": caption,
        "floor": floor,
        "floor_name": floor_name(kept["after_compaction"] == true),
        "text": text,
        "you": you,
        "tool": tool,
        "csr": csr,
        "free": size - tokens,
        "total": tokens,
        "size": size,
        "turn": turn,
        "estimated": true,
    })
}

/// The last turn's change in words, every number with its owner: what grew, then what it was
/// made of, the biggest part first. The total is the replies' own; the parts are estimates.
fn caption_for(turn: &Value, provider: crate::bridge::item::Provider) -> Option<String> {
    let grew = turn["grew"].as_f64()?;
    let least = (grew * 0.05).max(100.);
    let agent = super::bridge_view::provider_display(provider);
    let mut parts: Vec<(&str, f64)> = [
        ("tool results", "tool"),
        (agent, "text"),
        ("you", "you"),
        ("CSR", "csr"),
    ]
    .iter()
    .map(|(name, key)| (*name, turn[*key].as_f64().unwrap_or(0.)))
    .filter(|p| p.1 >= least)
    .collect();
    parts.sort_by(|a, b| b.1.total_cmp(&a.1));
    Some(if parts.is_empty() {
        format!("this turn +{}", short(grew))
    } else {
        let owners: Vec<_> = parts
            .iter()
            .map(|(name, n)| format!("{name} {}", short(*n)))
            .collect();
        format!("this turn +{} · {} (est.)", short(grew), owners.join(" · "))
    })
}

/// The characters one transcript row adds, as (tool results, CSR hooks, other text).
pub fn row_chars(row: &Value) -> Chars {
    let mut out = Chars::default();
    let len = |v: &Value| v.as_str().map_or(0, |s| s.chars().count());
    let message = &row["message"];
    match row["type"].as_str().unwrap_or("") {
        "assistant" | "user" => {
            let content = &message["content"];
            let said = |out: &mut Chars, n: u64| {
                if row["type"] == "user" {
                    out.you += n;
                } else {
                    out.text += n;
                }
            };
            if let Some(text) = content.as_str() {
                said(&mut out, text.chars().count() as u64);
            }
            for part in content.as_array().into_iter().flatten() {
                match part["type"].as_str().unwrap_or("") {
                    "text" => said(&mut out, len(&part["text"]) as u64),
                    "tool_use" => out.text += part["input"].to_string().len() as u64,
                    "tool_result" => {
                        let body = &part["content"];
                        out.tool += match body {
                            Value::String(s) => s.chars().count() as u64,
                            Value::Array(items) => {
                                items.iter().map(|i| len(&i["text"]) as u64).sum()
                            }
                            _ => 0,
                        };
                    }
                    _ => {}
                }
            }
        }
        "attachment" => {
            let a = &row["attachment"];
            if a["type"] == "hook_success" {
                let n = len(&a["content"]) as u64;
                if is_csr_hook(a) {
                    out.csr += n;
                } else {
                    out.text += n;
                }
            }
        }
        _ => {}
    }
    out
}

/// Whether a hook attachment is CSR's: its command or its name says so.
fn is_csr_hook(a: &Value) -> bool {
    let has = |k: &str| {
        a[k].as_str().is_some_and(|s| {
            let s = s.to_ascii_lowercase();
            s.contains("csr-engine") || s.contains("claude-self-reflect")
        })
    };
    has("command") || has("hookName")
}

impl Tally {
    /// Count one transcript row of the main thread.
    pub fn row(&mut self, row: &Value) {
        let c = row_chars(row);
        self.seen.tool += c.tool;
        self.seen.csr += c.csr;
        self.seen.text += c.text;
        self.seen.you += c.you;
    }
}

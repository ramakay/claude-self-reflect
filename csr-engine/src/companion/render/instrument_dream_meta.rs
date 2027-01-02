//! Metadata of the dream in view, including the look's own usage.
use super::{panel_parts::dream_delivery_meta, receipt, Composition};
use crate::companion::{dreams, pyfmt::short};
use serde_json::Value;

fn budget(v: &Value) -> Option<String> {
    Some(format!(
        "{} of {}",
        short(v["spent"].as_f64()?),
        short(v["cap"].as_f64()?.max(0.))
    ))
}

pub(crate) fn meta(c: &Composition) -> String {
    let d = &c.dream;
    let mut bits = vec![];
    if let Some(conf) = d.top["confidence"].as_f64() {
        bits.push(format!("{conf:.2}"));
    }
    if let Some(thread) = d.top["thread"].as_str().filter(|s| !s.is_empty()) {
        bits.push(thread.into());
    }
    if d.top["receipt"].is_string() {
        bits.push(receipt(&d.top));
    }
    if !d.queue.is_empty() {
        bits.push(format!("+{} more", d.queue.len()));
    }
    if let Some(b) = budget(&d.budget) {
        bits.push(format!("dreamer {b}"));
    }
    bits.extend(dreams::look_token_line(&d.top));
    dream_delivery_meta(d, &mut bits);
    if d.carried {
        bits.push("carried".into());
    }
    bits.join(" · ")
}

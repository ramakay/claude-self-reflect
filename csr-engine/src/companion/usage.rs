//! The session's usage figures, kept for the pane's masthead.
//!
//! Claude Code fires `session.measure` with the context fill, the rate-limit windows and the cost;
//! the relay forwards it as the hook key `measure`. This handler writes the figures to
//! `<keep>/usage/<sid>.json`, and `sources::kept_status` reads them back. The mod's own field names
//! are kept, and only the fields the event carries.

use super::{
    app::state::dreaming_switched_off,
    paths::{valid_id, Paths},
    private,
    relay::dispatch::{handler, Ctx, Handler, Reply},
};
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// The folder under the pane's keep where the usage files live.
pub const FOLDER: &str = "usage";

/// The fields of a `session.measure` event that the masthead reads.
const KEPT: [&str; 5] = ["context", "rateLimits", "cost", "dreamsStopped", "model"];

/// The event with `dreamsStopped: true` added while `CSR_NO_DREAMING` is set where Claude Code
/// runs. The terminal pane is another process and cannot see that variable, so the usage file
/// carries it. Unset, the event is left as it came.
async fn flagged(cx: &Ctx, mut event: Value) -> Value {
    if dreaming_switched_off(cx).await {
        if let Some(fields) = event.as_object_mut() {
            fields.insert("dreamsStopped".into(), json!(true));
        }
    }
    event
}

/// How long a `session.model` question may take before the figures are written without it.
const MODEL_ASK: std::time::Duration = std::time::Duration::from_secs(2);

/// The event with `model: { id }` added: `session.measure` itself carries no model, so the host
/// is asked for the one the session runs now, on every measurement, and a `/model` switch shows
/// by the next one. An event that has a model keeps it. A host that does not answer, or answers
/// with no model, leaves the event as it came and the figures are still written.
async fn with_model(cx: &Ctx, mut event: Value) -> Value {
    if event.get("model").is_some_and(|m| !m.is_null()) {
        return event;
    }
    let asked = tokio::time::timeout(MODEL_ASK, cx.host.call("session.model", vec![])).await;
    let Ok(Ok(said)) = asked else {
        return event;
    };
    let id = said
        .as_str()
        .or_else(|| said["id"].as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.len() <= 96);
    if let (Some(id), Some(fields)) = (id, event.as_object_mut()) {
        fields.insert("model".into(), json!({ "id": id }));
    }
    event
}

/// The `measure` handler: it writes under the real keep, found from `HOME` when the event comes.
pub fn measure() -> Handler {
    handler(|cx, e| async move {
        let e = with_model(&cx, flagged(&cx, e).await).await;
        write(&Paths::from_env().keep, &cx.sid, &e, cx.clock.now() / 1000.)?;
        Ok(Reply::none())
    })
}

/// The same handler writing under `keep`, for a test that must not touch the real home.
pub fn measure_in(keep: PathBuf) -> Handler {
    handler(move |cx, e| {
        let keep = keep.clone();
        async move {
            let e = with_model(&cx, flagged(&cx, e).await).await;
            write(&keep, &cx.sid, &e, cx.clock.now() / 1000.)?;
            Ok(Reply::none())
        }
    })
}

/// What one measurement keeps: the time, and each of `KEPT` that the event has.
pub fn kept(event: &Value, at: f64) -> Value {
    let mut out = Map::new();
    out.insert("at".into(), json!(at));
    for name in KEPT {
        if let Some(value) = event.get(name).filter(|v| !v.is_null()) {
            out.insert(name.into(), value.clone());
        }
    }
    Value::Object(out)
}

/// Write `<keep>/usage/<sid>.json`: private, atomic, and refusing a link anywhere in the path.
pub fn write(keep: &Path, sid: &str, event: &Value, at: f64) -> Result<()> {
    if !valid_id(sid) {
        bail!("usage: refusing a conversation id that is not a plain name");
    }
    let path = keep.join(FOLDER).join(format!("{sid}.json"));
    let body = kept(event, at);
    private::write_atomic(&path, &body.to_string(), keep)?;
    // The window readings also join the history the reset forecast reads.
    super::forecast::record(
        keep,
        at,
        &super::sources::usage_fields(&body)["rate_limits"],
    );
    Ok(())
}

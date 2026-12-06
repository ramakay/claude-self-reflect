//! What a bridge API worker leaves in the api-lanes folder, so `lanes.py status`, `api_credit.rs`
//! and the pane all read one ledger. While it runs: `live/csr-<run>.json`, the shape `lanes.py`
//! writes, so the caps of running workers count against the credit. When it ends: one row in
//! `ledger.jsonl` with the field names `lanes.py` writes (`_worker`).
use super::{run_state::Run, schema::Lane};
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// The `run` field of a bridge row: the spec name in a `lanes.py` row.
pub const RUN_NAME: &str = "csr-bridge";

/// The folder of the runner's files, by the same rules as the pane (`api_credit::dir`).
pub fn dir() -> Option<PathBuf> {
    Some(crate::companion::api_credit::dir(
        &dirs::home_dir()?,
        std::env::var_os("API_LANES_HOME"),
    ))
}

/// What the worker's `claude -p` said last, and how the process exited.
#[derive(Default)]
pub struct Outcome {
    pub result: Option<Value>,
    pub exit: Option<i32>,
}

impl Outcome {
    /// Keep the `result` event of the stream: it carries `total_cost_usd`.
    pub fn see(&mut self, event: &Value) {
        if event["type"] == "result" {
            self.result = Some(event.clone());
        }
    }
}

fn round4(x: f64) -> f64 {
    (x * 1e4).round() / 1e4
}

fn model_costs(res: &Value) -> Value {
    let costs: serde_json::Map<String, Value> = res["modelUsage"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(model, u)| {
            (
                model.clone(),
                json!(round4(u["costUSD"].as_f64().unwrap_or(0.))),
            )
        })
        .collect();
    Value::Object(costs)
}

/// The ledger row of a finished worker: the field names `lanes.py` writes.
pub fn row(r: &Run, l: &Lane, o: &Outcome, start: f64, end: f64) -> Value {
    let res = o.result.as_ref().unwrap_or(&Value::Null);
    let subtype = match res["subtype"].as_str() {
        Some(s) => s.to_owned(),
        None if o.exit == Some(0) => "done".to_owned(),
        None => "no-json".to_owned(),
    };
    json!({
        "ts": end,
        "run": RUN_NAME,
        "id": r.id,
        "lane": r.lane,
        "exit": o.exit,
        "subtype": subtype,
        "cost": round4(res["total_cost_usd"].as_f64().unwrap_or(0.)),
        "wall_s": (end - start).round() as i64,
        "api_s": (res["duration_api_ms"].as_f64().unwrap_or(0.) / 1000.).round() as i64,
        "turns": res["num_turns"],
        "cap": l.cap_usd,
        "report": "",
        "swept": 0,
        "model": r.model,
        "advisor": super::api_lane::advisor(l),
        "models": model_costs(res),
        "runner": "claude",
        "tokens": res["tokens"],
    })
}

pub fn append(dir: &Path, row: &Value) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("ledger.jsonl"))?;
    file.write_all(format!("{row}\n").as_bytes())?;
    Ok(())
}

fn live_path(dir: &Path, r: &Run) -> PathBuf {
    let id: String =
        r.id.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
    dir.join("live").join(format!("csr-{id}.json"))
}

/// Mark the worker as running with its cap, in the shape of `lanes.py`'s live files.
pub fn live_start(dir: &Path, r: &Run, l: &Lane, at: f64) -> Result<()> {
    let path = live_path(dir, r);
    fs::create_dir_all(path.parent().unwrap_or(dir))?;
    let live = json!({
        "run": RUN_NAME,
        "pid": std::process::id(),
        "workers": {r.id.clone(): {
            "lane": r.lane,
            "state": "running",
            "started": at,
            "cap": l.cap_usd,
            "model": r.model,
        }},
    });
    fs::write(path, live.to_string())?;
    Ok(())
}

/// The worker ended: write its row and drop its live file.
pub fn finish(dir: &Path, r: &Run, l: &Lane, o: &Outcome, start: f64, end: f64) -> Result<()> {
    let appended = append(dir, &row(r, l, o, start, end));
    let _ = fs::remove_file(live_path(dir, r));
    appended
}

#[cfg(test)]
#[path = "api_ledger_tests.rs"]
mod tests;

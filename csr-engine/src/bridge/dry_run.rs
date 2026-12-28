//! `bridge run <api-lane> --brief FILE --dry`: size the first prompt before any spend. It counts
//! the kickoff and the brief with the free `POST /v1/messages/count_tokens`, prices the first
//! turn's input from the one price table (`api_price`, dated), and states the lane's cap as the
//! ceiling. It starts no run, makes no worktree, writes nothing and spends nothing.
//!
//! The key goes to `curl` on stdin as a header file. The count is of the kickoff template and
//! the brief the worker reads first; the few tokens of the run-specific contact line are not in it.
use super::{
    api_limits::{self, Limits},
    api_price,
    schema::{Config, Lane},
};
use crate::companion::api_setup::{self, Tools};
use anyhow::{bail, ensure, Context, Result};
use std::path::Path;

const COUNT_TOKENS: &str = "https://api.anthropic.com/v1/messages/count_tokens";
/// The body goes in curl's argv; refuse one that could not fit.
const MAX_BODY_BYTES: usize = 200_000;

/// The free count of what `text` costs as input to `model`.
pub fn count_tokens(t: &Tools, key: &str, model: &str, text: &str) -> Result<u64> {
    let body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": text}],
    })
    .to_string();
    ensure!(
        body.len() <= MAX_BODY_BYTES,
        "the first prompt is too large to count here"
    );
    match api_setup::post(t, key, COUNT_TOKENS, &body) {
        Ok((200, answer)) => serde_json::from_str::<serde_json::Value>(&answer)
            .ok()
            .and_then(|v| v["input_tokens"].as_u64())
            .context("count_tokens answered without a token count"),
        Ok((400, _)) => bail!("count_tokens answered HTTP 400: this key is not scoped to a workspace, or the model name is wrong"),
        Ok((401, _)) => bail!("count_tokens answered HTTP 401: the key is not valid"),
        Ok((code, _)) => bail!("count_tokens answered HTTP {code}"),
        Err(e) => bail!("count_tokens did not answer ({e})"),
    }
}

fn money(v: f64) -> String {
    if v.abs() < 0.1 {
        format!("${v:.4}")
    } else {
        format!("${v:.2}")
    }
}

/// What the dry run says, line by line. `credit_left` is the credit less running caps, `limits`
/// the account limits read at setup; either may be missing.
pub fn lines(
    lane_name: &str,
    lane: &Lane,
    model: &str,
    tokens: u64,
    credit_left: Option<f64>,
    min_left: f64,
    limits: Option<&Limits>,
) -> Vec<String> {
    let cap = lane.cap_usd.unwrap_or(0.);
    let mut out = vec![
        format!(
            "Dry run of lane {lane_name} ({model}): nothing was started and nothing was spent."
        ),
        format!(
            "First prompt (kickoff and brief): {} input tokens, counted by count_tokens (free).",
            api_limits::thousands(tokens)
        ),
    ];
    match api_price::price(model) {
        Some(p) => {
            let cost = p.first_turn_input(tokens);
            out.push(format!(
                "First-turn input cost: about {} at ${:.2} per MTok (prices of {}, {}).",
                money(cost),
                p.input_rate(tokens),
                api_price::AS_OF,
                api_price::SOURCE
            ));
            if cap > 0. {
                out.push(format!(
                    "The first turn is {:.2}% of the cap. Output and later turns come on top.",
                    100. * cost / cap
                ));
            }
        }
        None => out.push(format!(
            "No price for {model} in the table of {}: the cap is the only ceiling.",
            api_price::AS_OF
        )),
    }
    out.push(format!(
        "Cap: ${cap:.2} for the run (--max-budget-usd). It cannot spend more than that."
    ));
    if let Some(left) = credit_left {
        out.push(format!(
            "Credit left after running caps: {}. After a run at the cap: {} (floor ${min_left:.2}).",
            money(left),
            money(left - cap)
        ));
    }
    if let Some(limit) = limits.and_then(|l| l.input_tokens.limit).filter(|l| *l > 0) {
        out.push(format!(
            "Account limit: {} input tokens a minute; this prompt is {:.3}% of it.",
            api_limits::thousands(limit),
            100. * tokens as f64 / limit as f64
        ));
    }
    out
}

fn read_text(path: &Path) -> Result<String> {
    Ok(super::sanitize::scrub_bridge_text(&std::fs::read_to_string(path)?)?.0)
}

/// The dry run for the real machine: config, key, count, print.
pub fn run(keep: &Path, s: &super::run_cli::Start) -> Result<()> {
    let at = match &s.worktree {
        Some(w) => w.clone(),
        None => std::env::current_dir()?,
    };
    let root = super::config::repo_root(&at)?;
    let c: Config = super::config::load(keep, &root)?.config;
    let lane = c.lanes.get(s.lane()).context("unknown lane")?;
    ensure!(
        super::api_lane::is_api(lane),
        "lane {} bills the plan, not the API: --dry sizes billing = \"api\" lanes",
        s.lane()
    );
    let model = super::launch::model(lane)?;
    let kit = c.kits.get(&lane.kit).context("unknown kit")?;
    let text = format!(
        "{}\n\n{}",
        read_text(Path::new(&kit.kickoff))?,
        read_text(&s.brief)?
    );
    let key = super::api_source::read(lane, c.api.as_ref())?;
    let tokens = count_tokens(&Tools::real(), &key, &model, &text)?;
    let now = super::store::now_secs();
    let credit = super::api_lane::credit_floor(now);
    let min_left = c
        .gates
        .values()
        .find_map(|g| match g {
            super::schema::Gate::Credit { min_left_usd } => Some(*min_left_usd),
            _ => None,
        })
        .unwrap_or(5.);
    let limits = api_limits::read(keep);
    for line in lines(
        s.lane(),
        lane,
        &model,
        tokens,
        credit,
        min_left,
        limits.as_ref(),
    ) {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "dry_run_tests.rs"]
mod tests;

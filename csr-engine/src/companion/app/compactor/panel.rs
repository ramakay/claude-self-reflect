//! What the companion's panel asks of this session's compactor, over the engine's own socket
//! (`POST /panel`; the panel's side is `companion::claude_compact`): compact now, cancel, and the
//! setting.
//!
//! A cancel and a start take the same thing in one step, so there is one winner: `compact_now`
//! takes what is armed, and from there until the summary is asked for, `Stage` says who was
//! first. So a cancel counts until `session.compact` goes out, not only until the countdown runs
//! out (the keep list and the receipt take up to three seconds in between), and the panel hears
//! "late" when it came after.

use super::{
    flow::{self, Out, PlanOp},
    outside::Here,
    rules::{num, plan_text, Setting, REARM_TOKENS},
    Armed, Compactor,
};
use crate::companion::{
    app::state::{config_row, config_rows, k, update},
    relay::dispatch::Ctx,
};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::{sync::Arc, time::Duration};

/// Where a compaction by CSR stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Stage {
    #[default]
    None,
    /// What the summary keeps is gathered: a cancel still wins.
    Preparing,
    /// The person cancelled while it was prepared.
    Stopped,
    /// `session.compact` went out.
    Asked,
}

/// How long the panel waits for Claude Code to take a setting.
const SET_LIMIT: Duration = Duration::from_millis(1500);

/// What an offer adds to the plan file: it stands until a press or a turn.
pub(super) fn offer_fields(at: &Armed, why: &str) -> Map<String, Value> {
    named(vec![
        ("offer", json!(true)),
        ("ctx", num(at.ctx)),
        ("why", json!(why)),
        ("running", json!(at.seam.running)),
    ])
}

pub(super) fn named(rows: Vec<(&str, Value)>) -> Map<String, Value> {
    rows.into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// `compact_now`'s first step: this compaction is the one. `at` is what stood in the band, for a
/// countdown that ran out and for a press (neither has an operation); a cancel that came first has
/// taken it. The operation is made in the same step, so that a later cancel's is newer and what
/// it writes stands.
pub(super) fn begin(
    cx: &Ctx,
    at: &Arc<Armed>,
    stamp: Option<u64>,
    operation: Option<PlanOp>,
) -> Option<PlanOp> {
    cx.kept(|s: &mut Compactor| {
        let armed = operation.is_none();
        let mine = !armed || s.armed.as_ref().is_some_and(|was| Arc::ptr_eq(was, at));
        if s.compacting || !mine {
            return None;
        }
        if armed {
            s.armed = None;
        }
        s.compacting = true;
        // This compaction is what was owed; a turn that overtakes it makes it owed again.
        s.owed = false;
        s.stage = Stage::Preparing;
        s.making = Some(at.clone());
        Some(operation.unwrap_or_else(|| flow::next_op(s, stamp)))
    })
}

pub(super) fn end(cx: &Ctx) {
    cx.kept(|s: &mut Compactor| {
        s.compacting = false;
        s.stage = Stage::None;
        s.making = None;
    });
}

pub(super) fn stopped(cx: &Ctx) -> bool {
    cx.kept(|s: &mut Compactor| s.stage == Stage::Stopped)
}

/// The last step before `session.compact`: false when a cancel was first.
pub(super) fn go(cx: &Ctx) -> bool {
    cx.kept(|s: &mut Compactor| {
        let first = s.stage != Stage::Stopped;
        if first {
            s.stage = Stage::Asked;
        }
        first
    })
}

/// A compaction the person stopped while it was prepared: the plan already says so.
pub(super) async fn log_stopped(cx: &Ctx, out: &Out, at: &Armed) {
    flow::log_compact(cx, out, "cancel", cancel_record(at)).await;
}

fn cancel_record(at: &Armed) -> Map<String, Value> {
    named(vec![
        ("by", json!("panel")),
        ("mode", json!(at.mode.as_str())),
        ("ctx_before", num(at.ctx)),
        ("why", json!(at.seam.why)),
    ])
}

/// The plan after a cancel, as the panels read it.
pub(super) fn cancelled_plan(at: &Armed) -> (String, Map<String, Value>) {
    let wait = format!("cancelled · waits for {}", k(at.ctx + REARM_TOKENS));
    let text = plan_text(at.ctx, at.payback.as_ref(), Some(&wait), at.forced);
    let again = num(at.ctx + REARM_TOKENS);
    let extra = named(vec![
        ("cancelled", json!(true)),
        ("ctx", num(at.ctx)),
        ("again", again),
    ]);
    (text, extra)
}

enum Won {
    /// A countdown or an offer: it is gone.
    Armed(Arc<Armed>, Vec<u64>),
    /// A compaction that was still being prepared.
    Prepared(Option<Arc<Armed>>),
    Late,
    Nothing,
}

async fn cancel(cx: &Ctx, out: &Out) -> Result<&'static str> {
    let won = cx.kept(|s: &mut Compactor| {
        s.owed = false;
        if let Some(at) = s.armed.take() {
            s.cancelled_at = Some(at.ctx);
            return Won::Armed(at, std::mem::take(&mut s.timers));
        }
        match s.stage {
            Stage::Preparing => {
                s.stage = Stage::Stopped;
                let at = s.making.clone();
                s.cancelled_at = at.as_ref().map(|at| at.ctx).or(s.cancelled_at);
                Won::Prepared(at)
            }
            Stage::Stopped => Won::Prepared(None),
            Stage::Asked => Won::Late,
            Stage::None => Won::Nothing,
        }
    });
    let (at, log) = match won {
        Won::Late => return Ok("late"),
        Won::Nothing => return Ok("nothing"),
        Won::Prepared(at) => (at, false),
        Won::Armed(at, timers) => {
            timers.into_iter().for_each(|id| cx.timers.cancel(id));
            (Some(at), true)
        }
    };
    let Some(at) = at else {
        return Ok("cancelled");
    };
    // It is cancelled whatever becomes of the words below.
    let op = flow::plan_op(cx, None);
    let _ = update(cx, "compact", |_| None);
    let (text, extra) = cancelled_plan(&at);
    let _ = flow::show_plan(cx, out, "planned", Some(text), extra, op).await;
    let (out, base) = (out.clone(), cx.clone());
    cx.host.detach(Box::new(move |host| {
        let cx = Ctx { host, ..base };
        Box::pin(async move {
            flow::invalidate(&cx).await;
            if log {
                log_stopped(&cx, &out, &at).await;
            }
        })
    }));
    Ok("cancelled")
}

/// 1 on the panel: what the band's own button does.
fn now(cx: &Ctx, out: &Out) -> &'static str {
    let (armed, busy) = cx.kept(|s: &mut Compactor| (s.armed.is_some(), s.turn_running));
    let compacting = cx.kept(|s: &mut Compactor| s.compacting);
    match (compacting, armed, busy) {
        (true, ..) => "running",
        (_, true, false) => {
            flow::press_compact(cx, out);
            "now"
        }
        (_, true, true) => "busy",
        _ => "nothing",
    }
}

/// The setting, written where `/config` writes it. The answer is what came of it.
async fn set(cx: &Ctx, out: &Out, setting: Setting) -> &'static str {
    let (said, heard) = tokio::sync::oneshot::channel();
    let (out, base) = (out.clone(), cx.clone());
    cx.host.detach(Box::new(move |host| {
        let cx = Ctx { host, ..base };
        Box::pin(async move {
            let key = config_row(&config_rows(&cx).await, "autoCompact");
            let ask = json!({ "key": key, "value": setting.as_str() });
            let done = cx.host.call("config.set", vec![ask]).await;
            let refused = done.is_err()
                || done.is_ok_and(|done| done.get("deny").is_some_and(|deny| !deny.is_null()));
            let _ = said.send(refused);
            // Claude Code tells the plugin of its own write as well: the second time it changes
            // nothing.
            let known = cx.kept(|s: &mut Compactor| s.loaded && s.setting == setting);
            if !refused && !known {
                let _ = flow::setting_changed(&cx, &out, setting).await;
            }
        })
    }));
    match tokio::time::timeout(SET_LIMIT, heard).await {
        Ok(Ok(false)) => "set",
        Ok(_) => "refused",
        Err(_) => "slow",
    }
}

/// The answer to one ask: `{did}`.
pub async fn answer_with(cx: &Ctx, out: &Out, ask: &Value) -> Value {
    let did = match ask["do"].as_str() {
        Some("cancel") => cancel(cx, out).await.unwrap_or("nothing"),
        Some("now") => now(cx, out),
        Some("setting") => match ask["value"].as_str() {
            Some("auto" | "suggest" | "off") => set(cx, out, Setting::of(&ask["value"])).await,
            _ => "unknown",
        },
        _ => "unknown",
    };
    json!({ "known": true, "did": did })
}

pub async fn answer(cx: &Ctx, ask: &Value) -> Value {
    let out: Out = Arc::new(Here::new());
    answer_with(cx, &out, ask).await
}

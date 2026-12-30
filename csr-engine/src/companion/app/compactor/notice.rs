//! A running turn that passes the forced line: CSR cannot compact inside it, so Auto says once,
//! on the band and the plan line, that it will at the turn's end. It says so when the forced
//! line, the payback and a cancel allow a compaction. A question the turn ends on can still hold
//! it. The turn waits on this hook, so the payback is read apart from it.

use super::{
    flow::{self, Out},
    panel,
    rules::{decide, force_at, num, Act, Ask, Mode, Pay, Seam, Setting, CEILING},
    setting, Compactor,
};
use crate::companion::{
    app::state::{is_person, k, update, BAND_LOW},
    relay::dispatch::Ctx,
};
use anyhow::Result;
use serde_json::{json, Map, Value};

/// The store's row of the notice the band shows.
const ROW: &str = "notice";

pub(super) fn shown(cx: &Ctx) -> Option<String> {
    let row = cx.store.get(&cx.sid, ROW).ok().flatten()?;
    row["text"].as_str().map(str::to_string)
}

/// `turn.step`: a main-loop request says how full the context is while its turn runs.
pub(super) async fn stepped(cx: &Ctx, out: &Out, told: &Value) -> Result<()> {
    let (e, result) = (&told["e"], &told["result"]);
    if super::has_agent(e) || setting(cx).await != Setting::Auto {
        return Ok(());
    }
    // What the request was answered over, as `session.usage` counts the context.
    let ctx: f64 = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .map(|name| result["usage"][*name].as_f64().unwrap_or(0.))
    .sum();
    let turn = (result["turnId"].as_str())
        .or(e["turnId"].as_str())
        .unwrap_or_default()
        .to_string();
    if ctx < BAND_LOW || !cx.kept(|s: &mut Compactor| free(s, &turn)) || !is_person(cx).await {
        return Ok(());
    }
    let native_window = out.native_window().await;
    if ctx < force_at(native_window) {
        return Ok(());
    }
    let (owed, cancelled_at, turns) =
        cx.kept(|s: &mut Compactor| (s.owed, s.cancelled_at, s.turns));
    let compacts = move |payback: Pay| {
        let seam = Seam {
            is_seam: true,
            ..Seam::default()
        };
        let verdict = decide(&Ask {
            setting: Setting::Auto,
            mode: Mode::Unattended,
            ctx,
            payback,
            seam: &seam,
            cancelled_at,
            native_window,
        });
        verdict.act == Act::Compact
    };
    // A cancel can still hold it.
    if !owed && !compacts(Pay::Unanswered) {
        return Ok(());
    }
    // What is owed, and the ceiling, do not ask the payback.
    if owed || ctx >= CEILING {
        return say(cx, out, &turn, turns, ctx).await;
    }
    // The payback is read once a turn.
    if !cx.kept(|s: &mut Compactor| s.looked.replace(turn.clone()) != Some(turn.clone())) {
        return Ok(());
    }
    let (out, base) = (out.clone(), cx.clone());
    cx.host.detach(Box::new(move |host| {
        let cx = Ctx { host, ..base };
        Box::pin(async move {
            let plan = out.plan(&cx.sid, ctx as usize).await;
            if compacts(flow::payback_of(plan.as_ref())) {
                let _ = say(&cx, &out, &turn, turns, ctx).await;
            }
        })
    }));
    Ok(())
}

/// Whether `turn` runs with nothing of the compactor's up and no notice yet.
fn free(s: &Compactor, turn: &str) -> bool {
    s.turn_running && !s.compacting && s.armed.is_none() && s.noticed.as_deref() != Some(turn)
}

/// The notice, once, while the turn it was read in (`turns` started by then) still runs.
async fn say(cx: &Ctx, out: &Out, turn: &str, turns: u64, ctx: f64) -> Result<()> {
    let op = cx.kept(|s: &mut Compactor| {
        (free(s, turn) && s.turns == turns).then(|| {
            s.noticed = Some(turn.to_string());
            flow::next_op(s, None)
        })
    });
    let Some(op) = op else {
        return Ok(());
    };
    let text = format!(
        "Context is at {}. I will compact when this turn ends.",
        k(ctx)
    );
    update(cx, ROW, |current| {
        if flow::current_plan(cx, op) && cx.kept(|s: &mut Compactor| s.turn_running) {
            Some(json!({ "text": text }))
        } else {
            current
        }
    })?;
    let extra = panel::named(vec![("ctx", num(ctx)), ("wait", json!("the turn end"))]);
    flow::show_plan(cx, out, "planned", Some(text), extra, op).await?;
    flow::invalidate(cx).await;
    Ok(())
}

/// The turn ended, or CSR no longer compacts by itself: the notice and its plan line go.
pub(super) async fn drop_notice(cx: &Ctx, out: &Out) -> Result<()> {
    if shown(cx).is_none() {
        return Ok(());
    }
    let op = flow::plan_op(cx, None);
    update(cx, ROW, |_| None)?;
    flow::show_plan(cx, out, "none", None, Map::new(), op).await?;
    flow::invalidate(cx).await;
    Ok(())
}

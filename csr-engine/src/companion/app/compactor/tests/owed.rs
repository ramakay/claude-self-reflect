//! A forced compaction a turn overtook stays owed, the log says why it did not run, and a turn
//! that passes the forced line says so once.

use super::kit::{Kit, Point, Setup, GO_ON, KEEP_GOING};
use crate::companion::{
    app::{
        compactor::{
            outside::compactor_window,
            panel::answer_with,
            rules::{force_at, ATTENDED_MS, COUNTDOWN_MS},
        },
        state::{k, BAND_HIGH},
    },
    relay::dispatch::testing::until,
};
use serde_json::{json, Value};

const NOTICE: &str = "Context is at 310k. I will compact when this turn ends.";
const STILL: &str = "Still going.";

/// 280k with a 338k window: past the 269k force line and under the ceiling, where an attended
/// turn end counts down first.
fn forced() -> Kit {
    Kit::new(Setup {
        git: vec![
            ("rev-parse --show-toplevel", "/repo"),
            ("status --porcelain", " M a.ts"),
        ],
        ..Setup::auto(280_000.)
    })
}

async fn started(kit: &Kit, turn: &str) {
    kit.notify("turn_start", json!({ "text": "", "turnId": turn }))
        .await;
}

async fn ended(kit: &Kit, reason: &str) {
    let done = json!({ "answer": STILL, "durationMs": 1000, "isAborted": reason != "answer",
        "turnId": "t", "reason": reason });
    kit.notify("turn_complete", done).await;
}

/// A turn end forces a compaction, and a queued prompt starts the next turn while it is
/// prepared.
async fn overtaken(kit: &Kit) {
    let hold = kit.hold_at(Point::GitStatus);
    kit.phone_sent(KEEP_GOING).await;
    let first = {
        let kit = kit.clone();
        tokio::spawn(async move { kit.turn(STILL, &[]).await })
    };
    assert!(until(|| hold.paused()).await);
    kit.typed("next thing").await;
    started(kit, "queued").await;
    hold.release();
    first.await.unwrap();
    assert!(until(|| kit.events().contains(&"skip".to_string())).await);
    assert!(kit.compacted().is_empty());
}

fn typing() -> Value {
    json!({ "origin": { "kind": "composer" }, "text": "", "cursor": 0, "start": 0, "end": 0,
        "inputText": "w", "key": { "key": "w" } })
}

#[tokio::test]
async fn a_compaction_a_queued_turn_overtook_says_a_turn_started() {
    let kit = forced();
    overtaken(&kit).await;
    assert_eq!(kit.last()["reason"], "a turn started");
}

#[tokio::test]
async fn an_overtaken_forced_compaction_runs_at_the_next_turn_end_with_no_countdown() {
    let kit = forced();
    overtaken(&kit).await;
    ended(&kit, "answer").await;
    assert_eq!(kit.compactions(), 1);
    assert!(!kit.band().await.has_like("Compacting in"));
    assert_eq!(kit.last()["by"], "owed");
    // paid: the turn end after it counts down as any other
    kit.typed(GO_ON).await;
    kit.turn(STILL, &[]).await;
    assert_eq!(kit.compactions(), 1);
    assert!(kit.band().await.has_like("Compacting in"));
}

#[tokio::test]
async fn a_queued_turn_that_ends_before_the_compaction_gives_way_is_followed_by_it() {
    let kit = forced();
    let hold = kit.hold_at(Point::GitStatus);
    kit.phone_sent(KEEP_GOING).await;
    let first = {
        let kit = kit.clone();
        tokio::spawn(async move { kit.turn(STILL, &[]).await })
    };
    assert!(until(|| hold.paused()).await);
    kit.typed("next thing").await;
    started(&kit, "queued").await;
    // no other turn end comes after this one
    ended(&kit, "answer").await;
    assert!(kit.compacted().is_empty());
    hold.release();
    first.await.unwrap();
    assert!(until(|| kit.compactions() == 1).await);
    assert_eq!(kit.last()["by"], "owed");
}

#[tokio::test]
async fn a_draft_typed_while_the_queued_turn_runs_gets_the_countdown() {
    let kit = forced();
    overtaken(&kit).await;
    kit.edit(typing()).await;
    ended(&kit, "answer").await;
    assert!(kit.compacted().is_empty());
    assert!(kit.band().await.has_like("Compacting in"));
    // more typing cancels it, as any countdown
    kit.edit(typing()).await;
    kit.advance(COUNTDOWN_MS).await;
    assert!(kit.compacted().is_empty());
    // the same when the prompt before it came from a phone
    let kit = forced();
    overtaken(&kit).await;
    kit.phone_sent(KEEP_GOING).await;
    kit.edit(typing()).await;
    ended(&kit, "answer").await;
    assert!(kit.compacted().is_empty());
    assert!(kit.band().await.has_like("Compacting in"));
    // ten minutes later nobody is there any more
    let kit = forced();
    overtaken(&kit).await;
    kit.phone_sent(KEEP_GOING).await;
    kit.edit(typing()).await;
    kit.advance(ATTENDED_MS).await;
    ended(&kit, "answer").await;
    assert_eq!(kit.compactions(), 1);
    // a draft that was sent holds nothing
    let kit = forced();
    overtaken(&kit).await;
    kit.edit(typing()).await;
    kit.typed("and this").await;
    ended(&kit, "answer").await;
    assert_eq!(kit.compactions(), 1);
}

#[tokio::test]
async fn a_compaction_refused_for_a_turn_in_flight_stays_owed() {
    let kit = forced();
    kit.refuse(Some("a turn is in flight"));
    kit.phone_sent(KEEP_GOING).await;
    kit.turn(STILL, &[]).await;
    assert_eq!(kit.compactions(), 1);
    assert_eq!(kit.last()["reason"], "a turn is in flight");
    kit.refuse(None);
    kit.typed(GO_ON).await;
    kit.turn(STILL, &[]).await;
    assert_eq!(kit.compactions(), 2);
    assert_eq!(kit.last()["event"], "compact");
}

#[tokio::test]
async fn a_queued_prompt_during_a_forced_countdown_leaves_the_compaction_owed() {
    let kit = forced();
    kit.typed(GO_ON).await;
    kit.turn(STILL, &[]).await;
    assert!(kit.band().await.has_like("Compacting in"));
    // no `edit` before it: the person did not type at this countdown
    kit.typed("queued").await;
    assert!(!kit.band().await.has_like("Compacting in"));
    assert_eq!(kit.last()["event"], "skip");
    assert_eq!(kit.last()["reason"], "a prompt was sent");
    started(&kit, "queued").await;
    ended(&kit, "answer").await;
    assert_eq!(kit.compactions(), 1);
}

#[tokio::test]
async fn a_turn_nobody_typed_during_a_forced_countdown_leaves_the_compaction_owed() {
    let kit = forced();
    kit.typed(GO_ON).await;
    kit.turn(STILL, &[]).await;
    started(&kit, "reported").await;
    assert_eq!(kit.last()["reason"], "a turn started");
    ended(&kit, "answer").await;
    assert_eq!(kit.compactions(), 1);
}

#[tokio::test]
async fn a_forced_countdown_the_person_cancels_is_not_owed() {
    let kit = forced();
    kit.typed(GO_ON).await;
    kit.turn(STILL, &[]).await;
    kit.edit(typing()).await;
    assert_eq!(kit.last()["by"], "typing");
    kit.turn(STILL, &[]).await;
    kit.advance(COUNTDOWN_MS).await;
    assert!(kit.compacted().is_empty());
}

#[tokio::test]
async fn a_panel_cancel_before_the_queued_turn_leaves_nothing_owed() {
    let kit = forced();
    let hold = kit.hold_at(Point::GitStatus);
    kit.phone_sent(KEEP_GOING).await;
    let first = {
        let kit = kit.clone();
        tokio::spawn(async move { kit.turn(STILL, &[]).await })
    };
    assert!(until(|| hold.paused()).await);
    let out = kit.out.clone() as crate::companion::app::compactor::flow::Out;
    let said = answer_with(&kit.cx, &out, &json!({ "do": "cancel" })).await;
    assert_eq!(said["did"], "cancelled");
    started(&kit, "queued").await;
    hold.release();
    first.await.unwrap();
    ended(&kit, "answer").await;
    assert!(kit.compacted().is_empty());
}

#[tokio::test]
async fn turning_the_setting_off_drops_what_was_owed() {
    let kit = forced();
    overtaken(&kit).await;
    kit.config_set("off").await;
    kit.config_set("auto").await;
    ended(&kit, "answer").await;
    assert!(kit.compacted().is_empty());
    assert!(kit.band().await.has_like("Compacting in"));
}

#[tokio::test]
async fn a_draft_typed_while_no_turn_runs_drops_what_was_owed() {
    let kit = forced();
    overtaken(&kit).await;
    ended(&kit, "aborted").await;
    kit.edit(typing()).await;
    kit.turn(STILL, &[]).await;
    assert!(kit.compacted().is_empty());
    assert!(kit.band().await.has_like("Compacting in"));
}

// ---------------------------------------------------------------- the notice in a running turn

/// One API request of a turn, as `turn.step` tells it.
async fn step(kit: &Kit, turn: &str, tokens: u64, agent: Option<&str>) {
    let mut e = json!({ "turnId": turn, "index": 0 });
    if let Some(agent) = agent {
        e["agentId"] = json!(agent);
    }
    let usage = json!({ "input_tokens": 1_000, "cache_read_input_tokens": tokens - 3_000,
        "cache_creation_input_tokens": 2_000, "output_tokens": 9_000 });
    let told = json!({ "e": e, "result": { "turnId": turn, "index": 0, "usage": usage } });
    kit.gate("step", e.clone(), async { told }).await;
}

fn native_off(setting: &'static str) -> Kit {
    Kit::new(Setup {
        native_window: None,
        setting: Some(setting),
        ..Setup::auto(200_000.)
    })
}

#[tokio::test]
async fn a_running_turn_past_the_forced_line_says_so_once() {
    let kit = native_off("auto");
    kit.typed(GO_ON).await;
    started(&kit, "t1").await;
    step(&kit, "t1", 300_000, None).await;
    assert!(!kit.band().await.has_like("Context is at"));
    step(&kit, "t1", 310_000, None).await;
    let band = kit.band().await;
    assert!(band.has(NOTICE));
    assert!(band.labels.is_empty());
    assert_eq!(kit.plan_text(), NOTICE);
    step(&kit, "t1", 330_000, None).await;
    assert!(kit.band().await.has(NOTICE));
    assert!(kit.compacted().is_empty());
    // the turn ends: the notice goes, and what it said happens
    kit.set_ctx(330_000.);
    ended(&kit, "answer").await;
    assert_eq!(kit.compactions(), 1);
    assert!(!kit.band().await.has_like("Context is at"));
}

#[tokio::test]
async fn an_interrupted_turn_takes_its_notice_with_it() {
    let kit = native_off("auto");
    started(&kit, "t1").await;
    step(&kit, "t1", 310_000, None).await;
    assert!(kit.band().await.has(NOTICE));
    ended(&kit, "aborted").await;
    assert!(!kit.band().await.has_like("Context is at"));
    assert_eq!(kit.plan().unwrap()["state"], "none");
}

#[tokio::test]
async fn no_notice_where_csr_would_not_compact_by_itself() {
    for (setting, agent) in [("suggest", None), ("off", None), ("auto", Some("sub-1"))] {
        let kit = native_off(setting);
        started(&kit, "t1").await;
        step(&kit, "t1", 310_000, agent).await;
        let band = kit.band().await;
        assert!(!band.has_like("Context is at"), "{setting} {agent:?}");
    }
    // cancelled at 280k: the next turn end waits for 300k, so nothing is promised at 290k
    let kit = forced();
    kit.typed(GO_ON).await;
    kit.turn(STILL, &[]).await;
    kit.edit(typing()).await;
    started(&kit, "t2").await;
    step(&kit, "t2", 290_000, None).await;
    assert!(!kit.band().await.has_like("Context is at"));
}

#[tokio::test]
async fn under_the_ceiling_the_turn_does_not_wait_for_the_payback_read_once() {
    // 400 requests at one a turn: it does not pay back
    let kit = Kit::new(Setup {
        plan: Some(json!({ "payback": 400, "per_turn": 1 })),
        ..Setup::auto(280_000.)
    });
    started(&kit, "t1").await;
    step(&kit, "t1", 280_000, None).await;
    step(&kit, "t1", 290_000, None).await;
    assert!(until(|| !kit.out.plans.lock().unwrap().is_empty()).await);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(kit.out.plans.lock().unwrap().len(), 1);
    assert!(!kit.band().await.has_like("Context is at"));
    // one that pays back says so
    let kit = forced();
    started(&kit, "t1").await;
    step(&kit, "t1", 280_000, None).await;
    let said = "Context is at 280k. I will compact when this turn ends.";
    assert!(until(|| kit.plan_text() == said).await);
    assert!(kit.band().await.has(said));
}

// ---------------------------------------------------------------- the words of the setting

#[test]
fn the_setting_s_words_give_the_forced_line_of_both_claude_code_settings() {
    let words = include_str!("../../../relay/plugin.json.j2");
    let line = |settings: Value| k(force_at(compactor_window(&settings, None, false)));
    let on = format!(
        "past {} while Claude Code's own auto-compact is on",
        line(json!({}))
    );
    let off = format!(
        "past {} while it is off",
        line(json!({ "autoCompactEnabled": false }))
    );
    assert!(words.contains(&on), "{on}");
    assert!(words.contains(&off), "{off}");
    assert!(words.contains(&format!("to {} at most", k(BAND_HIGH))));
}

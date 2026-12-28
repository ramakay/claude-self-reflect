//! What the companion's panel asks: one winner between its cancel and the compaction, and the
//! truth about who it was.

use super::kit::{has, strings, Kit, Point, Setup, GO_ON, LANDED};
use crate::companion::{
    app::compactor::{flow::Out, panel::answer_with, rules::COUNTDOWN_MS},
    relay::dispatch::testing::until,
};
use serde_json::{json, Value};

async fn ask(kit: &Kit, ask: Value) -> String {
    let out: Out = kit.out.clone();
    let said = answer_with(&kit.cx, &out, &ask).await;
    assert_eq!(said["known"], true);
    said["did"].as_str().unwrap().to_owned()
}
async fn press(kit: &Kit, id: &str) -> String {
    ask(kit, json!({ "do": id })).await
}
async fn counting() -> Kit {
    let kit = Kit::auto(214_000.);
    kit.typed(GO_ON).await;
    kit.turn(LANDED, &[]).await;
    assert_eq!(kit.plan().unwrap()["state"], "countdown");
    kit
}

#[tokio::test]
async fn cancel_ends_the_countdown_and_the_plan_says_so_at_once() {
    let kit = counting().await;
    assert_eq!(press(&kit, "cancel").await, "cancelled");
    // Before anything else runs: the panel reads the file right after the answer.
    let plan = kit.plan().unwrap();
    assert!(has(
        &plan,
        json!({"state": "planned", "cancelled": true, "again": 234_000})
    ));
    kit.advance(COUNTDOWN_MS).await;
    assert_eq!(kit.compactions(), 0);
    assert!(!kit.band().await.has_like("Compacting in"));
    assert!(until(|| kit.events().contains(&"cancel".to_string())).await);
    assert!(has(
        &kit.last(),
        json!({"event": "cancel", "by": "panel", "ctx_before": 214_000})
    ));
    assert_eq!(press(&kit, "cancel").await, "nothing");
    // At the same context the next turn end waits, as after the band's own Cancel.
    kit.turn(LANDED, &[]).await;
    assert!(kit.plan_text().contains("cancelled · waits for 234k"));
}

#[tokio::test]
async fn now_compacts_before_the_countdown_runs_out_and_leaves_the_sizes() {
    let kit = counting().await;
    assert_eq!(press(&kit, "now").await, "now");
    assert!(until(|| kit.events().contains(&"compact".to_string())).await);
    assert_eq!(kit.compactions(), 1);
    assert!(until(|| kit.plan().unwrap()["done"].is_object()).await);
    let plan = kit.plan().unwrap();
    assert!(has(
        &plan["done"],
        json!({"before": 214_000, "after": 21_000})
    ));
    assert_eq!(press(&kit, "now").await, "nothing");
    kit.advance(COUNTDOWN_MS).await;
    assert_eq!(kit.compactions(), 1);
}

#[tokio::test]
async fn an_offer_is_named_and_can_be_taken_or_put_away() {
    for (id, did, compactions) in [("now", "now", 1), ("cancel", "cancelled", 0)] {
        let kit = Kit::new(Setup {
            setting: Some("suggest"),
            ..Setup::auto(214_000.)
        });
        kit.typed(GO_ON).await;
        kit.turn(LANDED, &[]).await;
        let plan = kit.plan().unwrap();
        assert!(has(&plan, json!({"state": "planned", "offer": true})));
        assert_eq!(plan["why"], "commit 6369e6b landed");
        assert_eq!(press(&kit, id).await, did);
        if compactions == 1 {
            assert!(until(|| kit.compactions() == 1).await);
        }
        kit.advance(COUNTDOWN_MS).await;
        assert_eq!(kit.compactions(), compactions);
    }
}

/// The countdown has run out and what the summary keeps is being gathered: nothing is asked yet,
/// so the cancel wins.
#[tokio::test]
async fn cancel_still_wins_while_the_compaction_is_prepared() {
    let kit = Kit::new(Setup {
        git: vec![
            ("rev-parse --show-toplevel", "/repo"),
            ("status --porcelain", " M a.ts"),
        ],
        ..Setup::auto(214_000.)
    });
    kit.typed(GO_ON).await;
    kit.turn(LANDED, &[]).await;
    let hold = kit.hold_at(Point::GitStatus);
    let run = tokio::spawn({
        let kit = kit.clone();
        async move { kit.advance(COUNTDOWN_MS).await }
    });
    assert!(until(|| hold.paused()).await);
    assert!(has(
        &kit.plan().unwrap(),
        json!({"state": "compacting", "asked": false})
    ));
    assert_eq!(press(&kit, "cancel").await, "cancelled");
    assert_eq!(kit.plan().unwrap()["cancelled"], true);
    hold.release();
    run.await.unwrap();
    assert!(until(|| kit.events().contains(&"cancel".to_string())).await);
    assert_eq!(kit.compactions(), 0);
    assert_eq!(
        kit.plan().unwrap()["cancelled"],
        true,
        "nothing wrote over it"
    );
    // The next one is not stopped by the old cancel.
    kit.set_ctx(240_000.);
    kit.turn(LANDED, &[]).await;
    assert_eq!(press(&kit, "now").await, "now");
    assert!(until(|| kit.compactions() == 1).await);
}

#[tokio::test]
async fn cancel_after_the_request_is_told_it_is_late() {
    let kit = counting().await;
    kit.cx
        .kept(|s: &mut crate::companion::app::compactor::Compactor| {
            s.armed = None;
            s.compacting = true;
            s.stage = crate::companion::app::compactor::panel::Stage::Asked;
        });
    assert_eq!(press(&kit, "cancel").await, "late");
    assert_eq!(press(&kit, "now").await, "running");
}

/// The end of the countdown and the press in the same moment, on two threads, 300 times.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancel_and_a_start_at_the_same_moment_have_one_winner() {
    let (mut cancelled, mut started) = (0, 0);
    for turn in 0..300u64 {
        let kit = counting().await;
        let (a, b) = (kit.clone(), kit.clone());
        let run = tokio::spawn(async move { a.advance(COUNTDOWN_MS).await });
        let cancel = tokio::spawn(async move {
            // A little later each time, over the moments the start takes.
            for _ in 0..(turn % 60) * 40 {
                std::hint::spin_loop();
            }
            press(&b, "cancel").await
        });
        let (_, did) = (run.await.unwrap(), cancel.await.unwrap());
        let ended = |e: &String| ["cancel", "compact", "skip"].contains(&e.as_str());
        assert!(until(|| kit.events().iter().any(ended)).await);
        let (ran, events) = (kit.compactions(), kit.events());
        assert!(ran <= 1);
        assert_eq!(did == "cancelled", ran == 0, "{did}, {ran}, {events:?}");
        // The record and the file the panel reads say the same.
        let plan = kit.plan().unwrap();
        let wants = if ran == 0 { "cancel" } else { "compact" };
        assert_eq!(events.last().unwrap(), wants, "{events:?}");
        assert_eq!(plan["cancelled"] == true, ran == 0, "{plan}");
        cancelled += usize::from(ran == 0);
        started += ran;
    }
    println!("cancelled {cancelled}, started {started}");
    assert_eq!(cancelled + started, 300);
}

#[tokio::test]
async fn the_setting_goes_through_config_and_a_countdown_follows_it() {
    let kit = counting().await;
    let set = |value: &str| json!({ "do": "setting", "value": value });
    assert_eq!(ask(&kit, set("suggest")).await, "set");
    assert!(until(|| kit.plan().unwrap()["offer"] == true).await);
    assert!(kit.band().await.has_like("^Compact now"));
    assert_eq!(ask(&kit, set("off")).await, "set");
    assert!(until(|| kit.plan().unwrap()["state"] == "none").await);
    kit.advance(COUNTDOWN_MS).await;
    assert_eq!(kit.compactions(), 0);
    assert_eq!(ask(&kit, set("sometimes")).await, "unknown");
    assert_eq!(
        kit.events()[..2],
        strings(&["plan", "countdown"])[..],
        "{:?}",
        kit.events()
    );
}

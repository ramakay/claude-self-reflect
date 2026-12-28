//! A dream that CSR sent to the agent by itself must not pay for the next one, and the pointer to
//! it is no prompt of the person's.
use super::*;
use crate::companion::app::dreamer::outside::fake::ERRAND;

#[tokio::test]
async fn the_steps_of_a_sent_dream_bring_the_next_look_no_nearer() {
    let r = rig(replies(&[dream_reply()]));
    let cx = r.cx();
    r.prompt(&cx, ERRAND, "composer").await;
    r.go(30).await;
    quiesce().await;
    assert!(r.forks().is_empty(), "no look: {:?}", r.looks());
    assert_eq!(r.row(SID, "asked"), Value::Null, "no ask of the person's");
    // What it spent is still counted.
    assert_eq!(r.row(SID, "pace")["claude"], num(30. * LOOK));
    // The person's next prompt ends the errand: their steps count from here.
    r.prompt(&cx, "go on with the parser", "composer").await;
    r.go(3).await;
    quiesce().await;
    assert!(r.forks().is_empty());
    r.go(9).await;
    assert!(until(|| r.up().is_some()).await);
}

#[tokio::test]
async fn a_sent_dream_is_not_typed_past_and_the_band_lets_it_go() {
    let r = rig(replies(&[dream_reply()]));
    let cx = r.cx();
    r.go(12).await;
    assert!(r.band_has(NOTES_READ).await);
    let id = r.row(SID, "view")["note"]["id"].clone();
    for _ in 0..3 {
        r.prompt(&cx, ERRAND, "composer").await;
    }
    assert!(r.up().is_some(), "the pointer survives as no prompt");
    assert_eq!(r.row(SID, "view")["promptsSurvived"], json!(0));
    let sent = json!({"kind":"duck","id":id,"session":SID,"state":"sent","at":NOW / 1000.});
    *r.out.log.lock().unwrap() = Some(sent.to_string());
    for text in ["one", "two", "three"] {
        r.prompt(&cx, text, "human").await;
    }
    assert_eq!(r.up(), None);
    let answers = r.of_kind("answer");
    assert!(
        answers.is_empty(),
        "nothing said for the person: {answers:?}"
    );
    assert_eq!(r.row(SID, "looksToSkip"), Value::Null, "no back-off");
}

#[tokio::test]
async fn a_manual_dream_stays_up_until_delivery_or_verdict() {
    let r = rig(replies(&[dream_reply()]));
    let cx = r.cx();
    r.go(12).await;
    assert!(r.band_has(NOTES_READ).await);
    let id = r.row(SID, "view")["note"]["id"].clone();
    for state in ["in_prompt", "draft_cleared", "expired", "unsure"] {
        let row = json!({"kind":"duck","id":id,"state":state,"at":NOW / 1000.});
        *r.out.log.lock().unwrap() = Some(row.to_string());
        answers::settled_in_the_pane(&cx).await.unwrap();
        assert!(r.up().is_some(), "{state}");
    }
    let verdict = json!({"kind":"verdict","id":id,"verdict":"accepted","at":NOW / 1000.});
    *r.out.log.lock().unwrap() = Some(verdict.to_string());
    answers::settled_in_the_pane(&cx).await.unwrap();
    assert_eq!(r.up(), None);
    assert!(r.of_kind("answer").is_empty());
}

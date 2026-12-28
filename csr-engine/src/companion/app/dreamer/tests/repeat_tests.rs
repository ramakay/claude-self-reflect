//! A dream that came back three times in one morning (Dec 25, 2026): its question holds the " — "
//! that used to stand between a question and its title. These use only what existed before the
//! repair, so they fail without it.
use super::*;

/// The line and title as the dream log of that day has them.
const PILLAR_3: Said = (
    "Which verifier check would settle “Pillar 3 — Release/Mirror Safety (`R1`, `D1–D5`), \
     `setup_agy.rs` Allowlist Fix, and Codex/agy Real-Engine Parity”?",
    "Check “Pillar 3 — Release/Mirror Safety (`R1`, `D1–D5`), `setup_agy.rs` Allowlist Fix, and \
     Codex/agy Real-Engine Parity”",
);

#[test]
fn a_question_that_holds_a_dash_is_the_same_dream_again() {
    assert!(near(PILLAR_3, &entry(PILLAR_3)));
    // Without a title too, and as older versions wrote it.
    assert!(near_dream(PILLAR_3.0, None, &seen_entry(PILLAR_3.0, None)));
    let old = format!("{} — {}", PILLAR_3.0, PILLAR_3.1);
    assert!(near(PILLAR_3, &old));
    // Another goal of the same shape is another question.
    let other = "Which verifier check would settle “Pillar 1 — Release/Mirror Safety”?";
    assert!(!near_dream(other, None, &entry(PILLAR_3)));
    assert!(!near_dream(other, None, &old));
}

#[test]
fn the_prompt_lists_the_whole_question_already_offered() {
    let prompt = neon_dream_prompt("", &[entry(PILLAR_3)], &[], &[], "", &[]);
    assert!(prompt.contains(PILLAR_3.0), "{prompt}");
}

#[tokio::test]
async fn a_question_of_this_session_does_not_come_back_when_the_seen_list_forgot_it() {
    // The seen list holds 50 dreams of every session; the log still has this one.
    let r = rig(replies(&[dream_reply()]));
    let row = json!({ "kind": "dream", "id": LOGGED_ID, "at": NOW / 1000. - 960., "session": SID,
        "line": DREAM_LINE, "title": TITLE, "text": "On 08-26 [session dc24d328]." });
    *r.out.log.lock().unwrap() = Some(row.to_string());
    r.go(12).await;
    assert!(until(|| !r.looks().is_empty() || r.up().is_some()).await);
    assert_eq!(r.up(), None);
    assert_eq!(r.outcomes("repeat"), 1);
}

#[tokio::test]
async fn it_comes_back_when_it_cites_a_receipt_it_did_not_have() {
    let r = rig(replies(&[dream_reply()]));
    r.put(
        MACHINE,
        "seenDreams",
        json!([seen_entry(DREAM_LINE, Some(TITLE))]),
    );
    let row = json!({ "kind": "dream", "id": LOGGED_ID, "at": NOW / 1000. - 960., "session": SID,
        "line": DREAM_LINE, "title": TITLE, "text": "CSR only checks main." });
    let answer = json!({ "kind": "answer", "id": LOGGED_ID, "answer": "not_relevant" });
    *r.out.log.lock().unwrap() = Some(format!("{row}\n{answer}"));
    r.go(12).await;
    assert!(until(|| r.up().is_some()).await);
    assert_eq!(r.up().as_deref(), Some(DREAM_LINE));
}

#[tokio::test]
async fn another_session_s_dream_of_the_same_words_is_no_dream_of_this_one() {
    let r = rig(replies(&[dream_reply()]));
    let row = json!({ "kind": "dream", "id": LOGGED_ID, "at": NOW / 1000. - 960.,
        "session": "sess-2", "line": DREAM_LINE, "title": TITLE,
        "text": "On 08-26 [session dc24d328]." });
    *r.out.log.lock().unwrap() = Some(row.to_string());
    r.go(12).await;
    assert!(until(|| r.up().is_some()).await);
}

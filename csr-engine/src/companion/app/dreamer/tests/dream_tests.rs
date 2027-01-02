use super::*;

#[tokio::test]
async fn a_dream_that_offers_another_way_to_what_your_last_three_prompts_decided_is() {
    let reply = reply_of(RESTART_LINE, RESTART_TITLE, RESTART_TEXT);
    let r = rig(replies(&[reply]));
    r.put(SID, "asked", json!(DECIDED));
    r.go(12).await;
    assert!(until(|| r.outcomes("decided") > 0).await);
    let decided = r.find(|record| record["outcome"] == "decided").unwrap();
    assert_eq!(decided["against"], DECIDED[0]);
    assert_eq!(r.up(), None);
    assert!(r.forks()[0].contains("or another way to them"));
    let against = |dream: &Dream, asked: &[&str]| {
        let asked: Vec<String> = asked.iter().map(|line| line.to_string()).collect();
        offers_another_way(dream, &asked)
    };
    assert_eq!(against(&restart(), &DECIDED).as_deref(), Some(DECIDED[0]));
    assert_eq!(
        against(&restart(), &["fix the importer"]),
        None,
        "nothing it replaces was decided"
    );
    let queue = plain(
        "What if the import reused the upload queue, instead of a second one?",
        "",
    );
    assert_eq!(against(&queue, &DECIDED), None);
    let compacts = plain(
        "What if the import reused the upload queue?",
        "It compacts less.",
    );
    assert_eq!(against(&compacts, &DECIDED), None, "no other way offered");
}

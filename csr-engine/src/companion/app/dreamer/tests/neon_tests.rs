use super::*;
use crate::companion::paths::Paths;

#[test]
fn milestone_t2_3_verdict_keeps_only_verbatim_words_and_flags_premise_on_built() {
    use crate::companion::{
        brief,
        dream_verdict::{
            answer_row, guard_words, load_refuted_premises, parse_verdict, prompt_for, record,
            RefutedFact, Verdict, VerdictBy, VerdictLabel,
        },
        dreams::{self, DreamLog},
    };

    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let now = 1_796_052_000.;
    let repo = "/repo";

    // 1. Dream dream:1si8ez8:tpa6lr + reply containing "already finished" -> rejected with words.
    let dream_text = "What if we gated output ceilings on git progress?";
    let reply = "Both Codex runs had already finished before we checked, because Codex reports usage once at turn end.";
    let verdict_prompt = prompt_for(dream_text, reply);
    assert!(verdict_prompt.contains(dream_text));
    assert!(verdict_prompt.contains(reply));
    assert!(verdict_prompt.contains("premise_wrong"));

    let model_rejected = r#"{"label":"rejected","premise_wrong":false,"words":"already finished","refuted_fact":null}"#;
    let rejected = parse_verdict(model_rejected, reply).unwrap();
    assert_eq!(rejected.label, VerdictLabel::Rejected);
    assert_eq!(rejected.words.as_deref(), Some("already finished"));
    assert!(!rejected.premise_wrong);

    dreams::keep(
        &paths,
        &json!({
            "kind": "dream",
            "id": "dream:1si8ez8:tpa6lr",
            "session": "s1",
            "repo": repo,
            "at": now - 600.,
            "line": dream_text,
        }),
    )
    .unwrap();
    dreams::keep(
        &paths,
        &json!({
            "kind": "answer",
            "id": "dream:1si8ez8:tpa6lr",
            "answer": "sent",
            "by": "prompt",
            "at": now - 500.,
        }),
    )
    .unwrap();
    let row = record(
        &paths,
        "dream:1si8ez8:tpa6lr",
        VerdictBy::Claude,
        &rejected,
        reply,
        Some(repo),
        now - 400.,
    )
    .unwrap();
    assert_eq!(row["kind"], "answer");
    assert_eq!(row["id"], "dream:1si8ez8:tpa6lr");
    assert_eq!(row["answer"], "claude_rejected");
    assert_eq!(row["by"], "claude");
    assert_eq!(row["label"], "rejected");
    assert_eq!(row["words"], "already finished");

    // 2. A `built` verdict with `premise_wrong: true` keeps its `refuted_fact`.
    let built_reply = "Built the split cache, though a key prefix cannot split the dashboard_snapshot_cache single row.";
    let fact = RefutedFact {
        fact: "a key prefix cannot split the dashboard_snapshot_cache single row".into(),
        source: "dream:1vgcbz2:tno97j".into(),
        date: "2026-11-29".into(),
    };
    let built = Verdict {
        label: VerdictLabel::Built,
        premise_wrong: true,
        words: Some("a key prefix cannot split the dashboard_snapshot_cache single row".into()),
        refuted_fact: Some(fact.clone()),
    };
    dreams::keep(
        &paths,
        &json!({
            "kind": "dream",
            "id": "dream:1vgcbz2:tno97j",
            "session": "s1",
            "repo": repo,
            "at": now - 300.,
            "line": "What if dashboard_snapshot_cache used a key prefix?",
        }),
    )
    .unwrap();
    let built_row = dreams::keep_verdict(
        &paths,
        "dream:1vgcbz2:tno97j",
        VerdictBy::Claude,
        &built,
        built_reply,
        Some(repo),
        now - 200.,
    )
    .unwrap();
    assert_eq!(built_row["answer"], "claude_built");
    assert_eq!(built_row["premise_wrong"], true);
    assert_eq!(built_row["refuted_fact"]["fact"], fact.fact);
    let stored_premises = load_refuted_premises(&paths, repo, now);
    assert_eq!(stored_premises.len(), 1);
    assert_eq!(stored_premises[0].fact, fact.fact);

    // 3. Words not in the reply become None; >300 chars also become None.
    assert_eq!(
        guard_words(reply, Some("invented words not in reply")),
        None
    );
    let hallucinated = parse_verdict(
        r#"{"label":"rejected","premise_wrong":false,"words":"invented words not in reply","refuted_fact":null}"#,
        reply,
    )
    .unwrap();
    assert_eq!(hallucinated.words, None);
    let hallucinated_row = answer_row("dream:1si8ez8:tpa6lr", VerdictBy::Codex, &hallucinated, now);
    assert_eq!(hallucinated_row["answer"], "codex_rejected");
    assert!(hallucinated_row["words"].is_null());

    // 4. DreamLog and brief::dream_rows surface the recorded verdict rows.
    let mut log = DreamLog::default();
    log.poll(&paths);
    let indexed = log.dreams(repo);
    let rendered = brief::dream_rows(&indexed).join("\n");
    assert!(rendered.contains("[rejected]"), "{rendered}");
    assert!(rendered.contains("already finished"), "{rendered}");
    assert!(rendered.contains("[built] (premise wrong)"), "{rendered}");
}

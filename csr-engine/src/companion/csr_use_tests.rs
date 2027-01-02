//! 10.1.3 T3.5: what Self-Reflect used, by role and vendor.
use super::*;
use crate::companion::render::instrument::Composition;

const NOW: f64 = 1_800_000_000.;
const DAY: f64 = 86400.;

fn starts() -> Starts {
    Starts {
        claude: NOW - 2. * DAY,
        claude_rolling: false,
        codex: Some(NOW - 3. * DAY),
        gemini: Some(NOW - 4. * DAY),
        agy_partners: None,
    }
}

#[test]
fn usage_corrections_relay_usage_survives_unknown_finished_look_history() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let relay = |reader, id, usage| json!({"kind":"dream","id":id,"at":NOW - DAY,"every":41,"reader":reader,"usage":usage});
    let rows = [
        relay("neon", "r1", json!({"input_tokens":10})),
        relay("agy-claude", "r2", Value::Null),
        relay("agy-gpt", "r3", json!({"input_tokens":20})),
    ];
    std::fs::write(
        paths.keep.join("dreams.jsonl"),
        rows.map(|r| r.to_string()).join("\n"),
    )
    .unwrap();
    let gathered = gather_now(
        &paths,
        None,
        Starts {
            agy_partners: Some(NOW - 5. * DAY),
            ..starts()
        },
        NOW,
    );
    let dreamer = &gathered["dreamer"];
    let neon = &dreamer["neon"];
    let gpt = &dreamer["fallbacks"]["agy-gpt"];
    for (reader, tokens) in [(neon, 10), (gpt, 20)] {
        assert!(reader["looks"].is_null());
        assert!(reader["look_usage"].is_null());
        assert_eq!(reader["relay_usage"], 1);
        assert_eq!(reader["tokens"]["fresh"], tokens);
    }
    assert!(dreamer["fallbacks"]["agy-claude"].is_null());
    let mut composition = Composition::build(&json!({}), &json!({"id": "t35"}), NOW);
    composition.csr_cost.uses = gathered;
    let copy = view(&composition).plain_titled(TITLE);
    assert!(copy.contains("finished look history unknown · 1 relay dream record with usage (M)"));
    assert!(copy.contains("GPT via AGY: finished look history unknown"));
    assert!(!copy.contains("Claude via AGY:"));
    assert!(!copy.contains("0/0"));
}

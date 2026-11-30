//! The dreamer's part when it watches "You should know" (T2.5): a capped block of YSK's notes
//! where YSK ran, CSR's own heads-up lens where it did not, nothing unless opted in.

use super::*;
use crate::companion::{paths::Paths, ysk};
use std::fs;

const LABEL: &str = ysk::BLOCK_LABEL;
const LENS: &str = "Heads up lens.";

/// A fake Claude Code whose `/config` has dreams on and `ysk_watch` as given (`None`: no row).
fn world_with(watch: Option<bool>, killed: bool) -> World {
    let mut world = World::default();
    let mut rows = vec![json!({ "key": "csr-companion.dreams", "value": true })];
    if let Some(on) = watch {
        rows.push(json!({ "key": "csr-companion.ysk_watch", "value": on }));
    }
    let list = world.script.entry("config.list".into()).or_default();
    for _ in 0..3000 {
        list.push_back(Ok(json!(rows)));
    }
    if killed {
        let env = world.script.entry("env.get".into()).or_default();
        for _ in 0..3000 {
            env.push_back(Ok(json!("1")));
        }
    }
    world
}

fn forward(text: &str) -> String {
    format!("Here is a note offered by a side agent:\n\n> {text}\n")
}

/// A rig with its own home: the YSK store (`in_store`: this session is in it) and the kept notes.
fn rig_with(watch: Option<bool>, killed: bool, in_store: bool, notes: &[String]) -> (Rig, Paths) {
    rig_enabled(watch, killed, in_store, Some(true), notes)
}

/// [`rig_with`], with YSK `enabled` (or not said) in settings.json.
fn rig_enabled(
    watch: Option<bool>,
    killed: bool,
    in_store: bool,
    enabled: Option<bool>,
    notes: &[String],
) -> (Rig, Paths) {
    let r = rig(world_with(watch, killed));
    let paths = Paths::new(r.fx.dir.path().to_path_buf());
    fs::create_dir_all(&paths.keep).unwrap();
    *r.out.folders.lock().unwrap() = Some(paths.clone());
    let store = paths.home.join(".claude/plugins/store");
    fs::create_dir_all(&store).unwrap();
    let plugins = enabled.map_or(json!({}), |on| json!({ ysk::PLUGIN_ID: on }));
    fs::write(
        paths.home.join(".claude/settings.json"),
        json!({ "enabledPlugins": plugins }).to_string(),
    )
    .unwrap();
    let sessions = if in_store {
        json!([{ "id": SID }])
    } else {
        json!([])
    };
    fs::write(
        store.join("cc-plugin-you-should-know_builtin-19776595df2c.json"),
        json!({ "sessions": sessions, "seen": ["SEEN-NOT-SESSION-KEYED"],
            "known": ["KNOWN-NOT-SESSION-KEYED"] })
        .to_string(),
    )
    .unwrap();
    let now = r.cx().clock.now() / 1000.;
    for (i, text) in notes.iter().enumerate() {
        let at = now - 1000. + i as f64 * 10.;
        assert!(ysk::capture(&paths.keep, SID, &forward(text), at).unwrap());
    }
    // Another session's note and one of CSR's own never reach this session's block.
    assert!(ysk::capture(
        &paths.keep,
        "other",
        &forward("OTHER-SESSION-NOTE"),
        now - 5.
    )
    .unwrap());
    let csr = "Here is a note offered by CSR (claude-self-reflect):\n\n> CSR-OWN-NOTE\n";
    assert!(ysk::capture(&paths.keep, SID, csr, now - 4.).unwrap());
    r.put(SID, "pace", json!({"session": SID, "claude": 2_000_000}));
    (r, paths)
}

async fn look_once(r: &Rig) -> (String, Value) {
    let cx = r.cx();
    let outside: Arc<dyn outside::Outside> = r.out.clone();
    install(&cx, &outside);
    look::dream(&cx, 100., 6., None, look::Trigger::Main)
        .await
        .unwrap();
    let prompt = r.forks().last().cloned().unwrap_or_default();
    (prompt, r.looks().pop().unwrap_or(Value::Null))
}

fn notes() -> Vec<String> {
    let long = format!("DELTA-{}", "d".repeat(500));
    ["ALPHA-OLDEST", "BRAVO-ONE", "CHARLIE-TWO"]
        .iter()
        .map(|s| s.to_string())
        .chain([long])
        .collect()
}

#[tokio::test]
async fn milestone_t2_5_dreamer_gets_capped_ysk_block_only_when_opted_in() {
    // Off (no row, then a row that says off, then the kill switch on a row that says on): the
    // prompt is what it always was, and the look says nothing of YSK.
    for (watch, killed) in [(None, false), (Some(false), false), (Some(true), true)] {
        let (r, _) = rig_with(watch, killed, true, &notes());
        let (prompt, look) = look_once(&r).await;
        assert!(!prompt.is_empty(), "the look still forked");
        assert!(
            !prompt.contains(LABEL) && !prompt.contains(LENS),
            "{watch:?} {killed}"
        );
        assert!(!prompt.contains("DELTA-") && !prompt.contains("CHARLIE-TWO"));
        assert!(look.get("ysk_block").is_none(), "{look}");
    }

    // On, and YSK ran here (this session is in the store): the newest 3 of its notes, labelled,
    // each at most 300 characters. The oldest, another session's, CSR's own and the store's
    // `seen` and `known` stay out.
    let (r, _) = rig_with(Some(true), false, true, &notes());
    let (prompt, look) = look_once(&r).await;
    assert!(prompt.contains(LABEL));
    for kept in ["CHARLIE-TWO", "BRAVO-ONE", "DELTA-"] {
        assert!(prompt.contains(kept), "{kept}");
    }
    let block: Vec<&str> = prompt
        .lines()
        .skip_while(|l| !l.starts_with(LABEL))
        .skip(1)
        .take_while(|l| l.starts_with("- "))
        .collect();
    assert_eq!(block.len(), 3, "{block:?}");
    assert!(block
        .iter()
        .all(|l| l.chars().count() <= 2 + ysk::BLOCK_CHARS));
    for left_out in [
        "ALPHA-OLDEST",
        "OTHER-SESSION-NOTE",
        "CSR-OWN-NOTE",
        "NOT-SESSION-KEYED",
        LENS,
    ] {
        assert!(!prompt.contains(left_out), "{left_out}");
    }
    assert_eq!(look["ysk_block"], 3);

    // On, YSK is not enabled (or not said): CSR's own lens, no block, `ysk_block` 0, and no
    // second fork. The CSR note and the other session's note were kept, but no YSK note is for
    // this session.
    for enabled in [Some(false), None] {
        let (r, _) = rig_enabled(Some(true), false, false, enabled, &[]);
        let (prompt, look) = look_once(&r).await;
        assert!(
            prompt.contains(LENS) && !prompt.contains(LABEL),
            "{enabled:?}"
        );
        assert_eq!(look["ysk_block"], 0);
        assert_eq!(r.forks().len(), 1, "the lens costs no extra model call");
    }

    // On, YSK is enabled but this session is not in its store and holds no YSK note: it may just
    // not have started yet, so there is neither a block nor CSR playing its part.
    let (r, _) = rig_with(Some(true), false, false, &[]);
    let (prompt, look) = look_once(&r).await;
    assert!(!prompt.is_empty());
    assert!(!prompt.contains(LENS) && !prompt.contains(LABEL));
    assert_eq!(look["ysk_block"], 0);
}

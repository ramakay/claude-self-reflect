use super::*;
use serde_json::json;

const NOW: f64 = 1_798_222_800.;

fn paths(dir: &Path) -> Paths {
    let paths = Paths::new(dir.into());
    std::fs::create_dir_all(paths.keep.join("panes")).unwrap();
    paths
}

fn dream(id: &str, sid: &str, at: f64) -> String {
    json!({"kind":"dream","id":id,"session":sid,"repo":"/r","at":at,"line":"What if?"}).to_string()
}

#[test]
fn only_this_session_s_open_dreams_of_the_last_hour_the_newest_first() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths(tmp.path());
    let write = |rows: &[String]| {
        std::fs::write(paths.keep.join("dreams.jsonl"), rows.join("\n") + "\n").unwrap();
    };
    let found = |sid: &str| -> Vec<String> {
        let recent = recent_dreams(&paths, sid, NOW);
        let open = recent.iter().filter(|d| is_open(d));
        open.map(|d| string(&d["id"]).to_owned()).collect()
    };
    assert!(found("s1").is_empty(), "no log");
    let mut rows = vec![
        dream("old", "s1", NOW - 3_700.),
        dream("a", "s1", NOW - 90.),
        dream("other", "s2", NOW - 80.),
        dream("b", "s1", NOW - 70.),
        dream("ahead", "s1", NOW + 60.),
        json!({"kind":"look","session":"s1","at":NOW-60.}).to_string(),
        "no json, but s1".into(),
    ];
    write(&rows);
    assert_eq!(found("s1"), ["b", "a"]);
    assert_eq!(repo_of(&paths, "a"), "/r");
    assert!(repo_of(&paths, "z").is_null());
    // An answer and a sending name the dream, not the session.
    rows.push(json!({"kind":"answer","id":"b","answer":"helpful","at":NOW}).to_string());
    write(&rows);
    assert_eq!(found("s1"), ["a"]);
    rows.push(json!({"kind":"duck","id":"a","state":"sent","at":NOW}).to_string());
    write(&rows);
    assert!(found("s1").is_empty());
    assert!(found("codex:s1").is_empty());
    // A long log is read from its end, as far back as the hour needs.
    let filler = |n: usize| {
        let row = json!({"kind":"look","session":"s9","at":NOW-1_000.,"said":"x".repeat(2_000)});
        std::iter::repeat_n(row.to_string(), n)
    };
    let mut long = vec![dream("far", "s1", NOW - 1_100.)];
    long.extend(filler(300));
    long.push(dream("near", "s1", NOW - 5.));
    write(&long);
    assert_eq!(found("s1"), ["near", "far"]);
}

#[test]
fn manual_delivery_states_are_never_automatic_candidates() {
    for state in ["in_prompt", "draft_cleared", "expired", "unsure", "sent"] {
        let dream = json!({"duck":state});
        assert!(!is_open(&dream), "{state}");
    }
}

#[test]
fn the_last_words_are_the_agent_s_own_in_both_transcripts() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("t.jsonl");
    let said = |rows: &[Value]| {
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(&path, text).unwrap();
        last_words(&path)
    };
    let claude = |text: &str| json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}});
    let tool =
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read"}]}});
    let mut aside = claude("From a helper.");
    aside["isSidechain"] = json!(true);
    let user = json!({"type":"user","message":{"content":"The assistant said so?"}});
    let rows = [claude("First."), claude("Which one?"), tool, aside, user];
    assert_eq!(said(&rows).as_deref(), Some("Which one?"));
    let codex = |role: &str, text: &str| {
        json!({"type":"response_item","payload":{"type":"message","role":role,
            "content":[{"type":"output_text","text":text}]}})
    };
    let rows = [
        codex("assistant", "Done."),
        codex("user", "As an assistant?"),
    ];
    assert_eq!(said(&rows).as_deref(), Some("Done."));
    assert_eq!(said(&[codex("user", "Hello")]), None);
    assert_eq!(last_words(&tmp.path().join("none")), None);
}

#[test]
fn a_panel_counts_only_while_a_live_picture_panel_beats() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths(tmp.path());
    let file = paths.keep.join("panes/s1.json");
    let kept = |value: Value| {
        std::fs::write(&file, value.to_string()).unwrap();
        panel_counts(&paths, "s1")
    };
    assert!(!panel_counts(&paths, "s1"));
    let me = std::process::id();
    assert!(kept(json!({"pid": me, "counts": true})));
    assert!(!kept(json!({"pid": me})), "the text panel, or one asleep");
    assert!(!kept(json!({"pid": 4_194_000, "counts": true})), "gone");
    assert!(!kept(json!({"counts": true})));
    // A process of the same number years later touches nothing.
    std::fs::write(&file, json!({"pid": me, "counts": true}).to_string()).unwrap();
    let long_ago = SystemTime::now() - 2 * BEATS;
    let touched = File::options().write(true).open(&file).unwrap();
    touched.set_modified(long_ago).unwrap();
    assert!(!panel_counts(&paths, "s1"));
}

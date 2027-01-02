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

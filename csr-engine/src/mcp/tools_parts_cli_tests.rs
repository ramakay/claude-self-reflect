use super::*;
use crate::parts::build::tests::Rig;
use crate::parts::models::stand_ins::WordVectors;

#[test]
fn cli_recall_finds_a_message_and_keeps_the_project_scope() {
    let rig = Rig::new();
    let query = "walnut latch adjustment";
    // An index from before the rules knew this kind of key.
    let key = format!("hf_{}", "H7k9M2n4".repeat(5));
    {
        let _off = crate::redact::DisabledForTest::set(true);
        let text = format!("The walnut latch adjustment uses a shim. {key}");
        rig.transcript("a", "doors", &[&text]);
        rig.pass(&PartSettings::default());
    }
    rig.transcript(
        "b",
        "windows",
        &["The walnut latch adjustment uses a wedge."],
    );
    let settings = PartSettings::default();
    rig.pass(&settings);
    let settings = settings.asked_of(&folder(rig.dir.path())).unwrap();
    let store = rig.store();
    let storage = Arc::new(rig.storage);
    let held = models::Loaded {
        embedder: Arc::new(WordVectors),
        first: None,
        reranker: None,
        ranker: "test".to_owned(),
    };
    let cwd = "/tmp/projects/doors";
    let ask = |scope| cli_hits(&storage, &store, &settings, &held, query, scope, 5).unwrap();
    let (scoped, unknown_folder) = ask((None, cwd));
    assert!(!unknown_folder);
    let shim = scoped.iter().find(|hit| hit.passage.contains("shim"));
    let shim = &shim.unwrap().passage;
    assert!(!shim.contains(&key));
    assert!(shim.contains("[secret redacted: huggingface_token]"));
    assert!(scoped.iter().all(|hit| hit.project == "doors"));
    let (all, unknown_folder) = ask((Some("all"), cwd));
    assert!(!unknown_folder, "it was asked for");
    assert!(all.iter().any(|hit| hit.project == "windows"));
    let (elsewhere, unknown_folder) = ask((None, "/tmp/projects/roof"));
    assert!(unknown_folder, "every project was searched unasked");
    assert!(elsewhere.iter().any(|hit| hit.project == "windows"));
}

use super::*;
use crate::parts::build::tests::Rig;
use crate::parts::models::stand_ins::WordVectors;

#[test]
fn cli_recall_finds_a_message_and_keeps_the_project_scope() {
    let rig = Rig::new();
    let query = "walnut latch adjustment";
    rig.transcript("a", "doors", &["The walnut latch adjustment uses a shim."]);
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
    let scoped = cli_hits(&storage, &store, &settings, &held, query, (None, cwd), 5).unwrap();
    assert!(scoped.iter().any(|hit| hit.passage.contains("shim")));
    assert!(scoped.iter().all(|hit| hit.project == "doors"));
    let all = cli_hits(
        &storage,
        &store,
        &settings,
        &held,
        query,
        (Some("all"), cwd),
        5,
    )
    .unwrap();
    assert!(all.iter().any(|hit| hit.project == "windows"));
}

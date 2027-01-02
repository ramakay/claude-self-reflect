use super::*;

#[test]
fn offline_ready_reports_a_missing_model_and_all_present() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model");
    let bytes = b"small model fixture";
    use sha2::{Digest, Sha256};
    let digest = crate::eval::embed_sample::hex(&Sha256::digest(bytes));
    let file = || checked_file(&path, Some(bytes.len() as u64), &digest);
    let report = || readiness(&[(!file()).then(|| "fixture model".into())]);
    assert!(!file());
    assert_eq!(report(), "no: fixture model (run csr-engine setup)");
    std::fs::write(&path, bytes).unwrap();
    assert!(file());
    assert_eq!(report(), "yes");
    std::fs::write(&path, b"small model damage!").unwrap();
    assert!(!file());
}

#[test]
fn a_file_that_just_changed_gets_no_receipt() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("model");
    std::fs::write(&path, b"small model fixture").unwrap();
    assert!(!checked_file(&path, None, "another digest"));
    assert!(!dir.path().join(".model.csr-sha256").exists());
    let meta = path.metadata().unwrap();
    assert!(!settled(&meta, SystemTime::now()));
    assert!(settled(&meta, SystemTime::now() + Duration::from_secs(5)));
}

#[test]
fn minilm_without_a_cache_fails_without_creating_one() {
    let dir = tempfile::tempdir().unwrap();
    assert!(minilm(dir.path()).is_err());
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[test]
fn offline_ready_waits_for_the_index_and_names_how_to_build_it() {
    use crate::parts::build::tests::Rig;
    let rig = Rig::new();
    let dir = super::super::store::folder(rig.dir.path());
    let pending = PartSettings::default();
    assert_eq!(
        index_problem(&dir, &pending, true).unwrap().as_deref(),
        Some("no: the message index is not built yet (it builds in the background)")
    );
    assert!(index_problem(&dir, &pending, false)
        .unwrap()
        .unwrap()
        .contains("csr-engine vindex parts"));
    let chosen = PartSettings {
        embedder: language::ENGLISH.into(),
        ..pending
    };
    assert!(index_problem(&dir, &chosen, true)
        .unwrap()
        .unwrap()
        .contains("csr-engine vindex parts"));
    rig.transcript("session", "doors", &["The latch is on the walnut door."]);
    assert!(rig.pass(&chosen).complete);
    assert!(index_problem(&dir, &chosen, true).unwrap().is_none());
    let changed = PartSettings {
        piece_chars: chosen.piece_chars + 1,
        ..chosen
    };
    assert!(index_problem(&dir, &changed, true)
        .unwrap()
        .unwrap()
        .contains("csr-engine vindex parts"));
}

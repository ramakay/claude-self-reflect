use super::*;

const NAME: &str = "recover.jsonl";
const REL: &str = "-tmp-proj/recover.jsonl";

fn two_frames(rig: &Rig) -> (MirrorRow, Vec<u8>) {
    let src = rig.source(NAME);
    fs::write(&src, line(1, "first")).unwrap();
    assert!(matches!(
        rig.mirror().sync_file(&src),
        SyncOutcome::Appended { .. }
    ));
    let first = fs::read(rig.zst(NAME)).unwrap();
    append(&src, line(2, "second").as_bytes());
    assert!(matches!(
        rig.mirror().sync_file(&src),
        SyncOutcome::Appended { .. }
    ));
    let row = rig.storage.mirror_row(REL).unwrap().unwrap();
    assert_eq!(row.frames, 2);
    (row, first)
}

fn assert_preserved(rig: &Rig, row: &MirrorRow, bytes: &[u8]) {
    assert_eq!(
        rig.storage.mirror_row(&row.rel_path).unwrap().as_ref(),
        Some(row)
    );
    assert_eq!(
        fs::read(rig.mirror().zst_path(&row.rel_path)).unwrap(),
        bytes
    );
    let error = rig
        .storage
        .get_meta(MIRROR_LAST_ERROR_KEY)
        .unwrap()
        .unwrap();
    assert!(error.contains(&row.rel_path), "{error}");
    assert!(
        error.contains(&format!("recorded {}", row.zst_bytes)),
        "{error}"
    );
    assert!(
        error.contains(&format!("actual {}", bytes.len())),
        "{error}"
    );
}

fn gone_pass(rig: &Rig, row: &MirrorRow, bytes: &[u8]) {
    fs::remove_file(rig.source(NAME)).unwrap();
    for _ in 0..2 {
        let stats = rig.mirror().sync_pass(None);
        assert_eq!(
            (stats.errors, stats.sealed, stats.synced, stats.sources_gone),
            (1, 0, 0, 0)
        );
        assert_preserved(rig, row, bytes);
    }
}

#[test]
fn short_mirror_survives_gone_pass_and_rebuilds_when_source_returns() {
    let rig = Rig::new();
    let (row, first) = two_frames(&rig);
    let source = fs::read(rig.source(NAME)).unwrap();
    fs::write(rig.zst(NAME), &first).unwrap();
    gone_pass(&rig, &row, &first);

    fs::write(rig.source(NAME), &source).unwrap();
    let stats = rig.mirror().sync_pass(None);
    assert_eq!((stats.errors, stats.synced), (0, 1));
    assert_eq!(rig.decoded(NAME), source);
    assert_eq!(rig.storage.mirror_row(REL).unwrap().unwrap().frames, 1);
}

#[test]
fn extra_frame_survives_gone_pass_and_is_trimmed_when_source_returns() {
    let rig = Rig::new();
    let (row, _) = two_frames(&rig);
    let source = fs::read(rig.source(NAME)).unwrap();
    let committed = fs::read(rig.zst(NAME)).unwrap();
    append(&rig.zst(NAME), &compress_frame(b"unrecorded\n").unwrap());
    gone_pass(&rig, &row, &fs::read(rig.zst(NAME)).unwrap());

    fs::write(rig.source(NAME), source).unwrap();
    assert_eq!(rig.mirror().sync_pass(None).errors, 0);
    assert_eq!(fs::read(rig.zst(NAME)).unwrap(), committed);
    assert_eq!(rig.storage.mirror_row(REL).unwrap(), Some(row));
}

#[test]
fn direct_seal_preserves_short_mirror_without_projects_directory() {
    let rig = Rig::new();
    let (row, first) = two_frames(&rig);
    fs::remove_dir_all(&rig.projects).unwrap();
    fs::write(rig.zst(NAME), &first).unwrap();
    assert!(!rig.mirror().seal_file(REL).unwrap());
    assert_preserved(&rig, &row, &first);
}

#[cfg(unix)]
#[test]
fn direct_seal_preserves_unreadable_source_and_pending_part() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new();
    let (mut row, _) = two_frames(&rig);
    let mirror = rig.mirror();
    let zst = rig.zst(NAME);
    let before = fs::read(&zst).unwrap();
    let part = mirror.write_sealed_part(&zst, &row).unwrap();
    let staged = fs::read(&part).unwrap();
    row.zst_bytes = staged.len() as u64;
    row.frames = 1;
    row.sealed = true;
    rig.storage.mirror_upsert(&row).unwrap();
    assert_ne!(before.len(), staged.len());
    let src = rig.source(NAME);
    fs::set_permissions(&src, fs::Permissions::from_mode(0o000)).unwrap();
    if File::open(&src).is_err() {
        let stats = mirror.sync_pass(None);
        assert_eq!((stats.errors, stats.synced, stats.sealed), (1, 0, 0));
        assert_preserved(&rig, &row, &before);
        assert_eq!(fs::read(&part).unwrap(), staged);
    }
    fs::remove_file(&src).unwrap();
    // A socket occupies the name but cannot be opened as a transcript, even as root.
    let _socket = std::os::unix::net::UnixListener::bind(&src).unwrap();
    assert!(src.exists() && File::open(&src).is_err());
    assert!(!mirror.seal_file(REL).unwrap());
    assert_preserved(&rig, &row, &before);
    assert_eq!(fs::read(part).unwrap(), staged);
}

#[test]
fn orphan_frame_is_kept_without_a_source_or_row() {
    let rig = Rig::new();
    let mirror = rig.mirror();
    let zst = rig.zst(NAME);
    fs::create_dir_all(zst.parent().unwrap()).unwrap();
    let frame = compress_frame(b"only copy\n").unwrap();
    fs::write(&zst, &frame).unwrap();
    assert!(!mirror.seal_file(REL).unwrap());
    assert_eq!(fs::read(zst).unwrap(), frame);
    assert!(rig.storage.mirror_row(REL).unwrap().is_none());
    assert_eq!(mirror.error_count(), 1);
}

#[test]
fn agent_snapshot_mismatch_survives_even_with_matching_projects_path() {
    let rig = Rig::new();
    for vendor in ["agent-agy", "agent-codex"] {
        let rel = format!("{vendor}/snapshot.jsonl");
        fs::create_dir_all(rig.projects.join(vendor)).unwrap();
        fs::write(rig.projects.join(&rel), b"unrelated\n").unwrap();
        let mirror = rig.mirror();
        let bytes = b"snapshot\n";
        let mut part = tempfile::NamedTempFile::new_in(&rig.data_dir).unwrap();
        part.write_all(&compress_frame(bytes).unwrap()).unwrap();
        mirror
            .install_agent(
                &rel,
                part,
                bytes.len() as u64,
                blake3::hash(bytes).to_hex().to_string(),
            )
            .unwrap();
        let row = rig.storage.mirror_row(&rel).unwrap().unwrap();
        let zst = mirror.zst_path(&rel);
        append(&zst, &compress_frame(b"extra\n").unwrap());
        let before = fs::read(zst).unwrap();
        assert!(!mirror.seal_file(&rel).unwrap());
        assert_preserved(&rig, &row, &before);
    }
}

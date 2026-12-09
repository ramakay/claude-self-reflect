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
    assert!(
        fs::read(rig.mirror().zst_path(&row.rel_path)).unwrap() == bytes,
        "preserved transcript bytes"
    );
    let error = rig
        .storage
        .get_meta(MIRROR_LAST_ERROR_KEY)
        .unwrap()
        .unwrap();
    assert!(error.contains(&row.rel_path));
    assert!(error.contains(&format!("recorded {}", row.zst_bytes)));
    assert!(error.contains(&format!("actual {}", bytes.len())));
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
    assert!(rig.decoded(NAME) == source, "preserved transcript bytes");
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
    assert!(
        fs::read(rig.zst(NAME)).unwrap() == committed,
        "preserved transcript bytes"
    );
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

#[test]
fn direct_seal_with_source_resets_short_file_and_seals_committed_prefix_of_long_file() {
    let rig = Rig::new();
    let (_, first) = two_frames(&rig);
    let mirror = rig.mirror();
    let source = fs::read(rig.source(NAME)).unwrap();
    fs::write(rig.zst(NAME), first).unwrap();
    assert!(!mirror.seal_file(REL).unwrap());
    let reset = rig.storage.mirror_row(REL).unwrap().unwrap();
    assert_eq!(
        (reset.frames, reset.source_bytes, reset.zst_bytes),
        (0, 0, 0)
    );
    assert!(fs::read(rig.zst(NAME)).unwrap().is_empty());
    assert!(
        fs::read(rig.source(NAME)).unwrap() == source,
        "preserved transcript bytes"
    );
    assert_eq!(mirror.error_count(), 0);

    let rig = Rig::new();
    let (committed, _) = two_frames(&rig);
    let mirror = rig.mirror();
    append(&rig.zst(NAME), &compress_frame(b"unrecorded\n").unwrap());
    assert!(mirror.seal_file(REL).unwrap());
    let sealed = rig.storage.mirror_row(REL).unwrap().unwrap();
    assert!(sealed.sealed);
    assert_eq!(sealed.frames, 1);
    assert_eq!(sealed.source_bytes, committed.source_bytes);
    assert_eq!(sealed.tail_hash, committed.tail_hash);
    assert_eq!(sealed.zst_bytes, fs::metadata(rig.zst(NAME)).unwrap().len());
    assert!(rig.decoded(NAME) == source, "preserved transcript bytes");
    assert_eq!(mirror.error_count(), 0);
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
        assert!(
            fs::read(&part).unwrap() == staged,
            "preserved transcript bytes"
        );
    }
    fs::remove_file(&src).unwrap();
    // A socket occupies the name but cannot be opened as a transcript, even as root.
    let _socket = std::os::unix::net::UnixListener::bind(&src).unwrap();
    assert!(src.exists() && File::open(&src).is_err());
    let errors = mirror.error_count();
    assert!(!mirror.seal_file(REL).unwrap());
    assert_eq!(mirror.error_count(), errors + 1);
    assert_preserved(&rig, &row, &before);
    assert!(
        fs::read(part).unwrap() == staged,
        "preserved transcript bytes"
    );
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
    assert!(
        fs::read(zst).unwrap() == frame,
        "preserved transcript bytes"
    );
    assert!(rig.storage.mirror_row(REL).unwrap().is_none());
    assert_eq!(mirror.error_count(), 1);
}

#[cfg(unix)]
#[test]
fn direct_sync_distinguishes_unreadable_source_from_gone_source() {
    let rig = Rig::new();
    let (row, first) = two_frames(&rig);
    let mirror = rig.mirror();
    fs::write(rig.zst(NAME), &first).unwrap();
    let source = rig.source(NAME);
    fs::remove_file(&source).unwrap();
    assert_eq!(mirror.sync_file(&source), SyncOutcome::SourceGone);
    assert_eq!(mirror.error_count(), 1);
    assert_preserved(&rig, &row, &first);

    // A socket occupies the name but cannot be opened, even as root.
    let _socket = std::os::unix::net::UnixListener::bind(&source).unwrap();
    assert!(source.exists() && File::open(&source).is_err());
    assert_eq!(mirror.sync_file(&source), SyncOutcome::Failed);
    assert_eq!(mirror.error_count(), 2);
    assert_preserved(&rig, &row, &first);
}

#[test]
fn pass_counts_one_error_when_source_becomes_unreadable_before_recovery() {
    let rig = Rig::new();
    let (row, first) = two_frames(&rig);
    fs::write(rig.zst(NAME), &first).unwrap();
    let source = rig.source(NAME);
    let mut mirror = rig.mirror();
    mirror.seal_after = Duration::ZERO;
    mirror.after_source_open.replace(Some(Box::new(move || {
        fs::remove_file(&source).unwrap();
        fs::create_dir(&source).unwrap();
    })));

    let stats = mirror.sync_pass(None);
    assert_eq!(
        stats,
        PassStats {
            files: 1,
            errors: 1,
            ..PassStats::default()
        }
    );
    assert_preserved(&rig, &row, &first);
}

fn install_snapshot(mirror: &Mirror<'_>, rel: &str, bytes: &[u8]) {
    let mut part = tempfile::NamedTempFile::new_in(&mirror.data_dir).unwrap();
    part.write_all(&compress_frame(bytes).unwrap()).unwrap();
    mirror
        .install_agent(
            rel,
            part,
            bytes.len() as u64,
            blake3::hash(bytes).to_hex().to_string(),
        )
        .unwrap();
}

#[test]
fn agent_snapshot_mismatch_survives_even_with_matching_projects_path() {
    let rig = Rig::new();
    for vendor in ["agent-agy", "agent-codex"] {
        let rel = format!("{vendor}/snapshot.jsonl");
        fs::create_dir_all(rig.projects.join(vendor)).unwrap();
        fs::write(rig.projects.join(&rel), b"unrelated\n").unwrap();
        let mirror = rig.mirror();
        install_snapshot(&mirror, &rel, b"snapshot\n");
        let row = rig.storage.mirror_row(&rel).unwrap().unwrap();
        let zst = mirror.zst_path(&rel);
        append(&zst, &compress_frame(b"extra\n").unwrap());
        let before = fs::read(zst).unwrap();
        let errors = mirror.error_count();
        assert!(!mirror.seal_file(&rel).unwrap());
        assert_preserved(&rig, &row, &before);
        assert_eq!(mirror.error_count(), errors + 1);
    }
}

#[test]
fn projects_files_in_agent_namespaces_are_skipped() {
    for vendor in ["agent-agy", "agent-codex"] {
        let rig = Rig::new();
        let mirror = rig.mirror();
        let rel = format!("{vendor}/ordinary.jsonl");
        fs::create_dir_all(rig.projects.join(vendor)).unwrap();
        let source = rig.projects.join(&rel);
        fs::write(&source, line(1, "first")).unwrap();

        let pass = mirror.sync_pass(None);
        assert!(!mirror.zst_path(&rel).exists());
        assert!(rig.storage.mirror_row(&rel).unwrap().is_none());
        let outcome = mirror.sync_file(&source);
        assert_eq!(outcome, SyncOutcome::NotMirrored);
        assert_eq!(pass, PassStats::default());
        assert!(!mirror.zst_path(&rel).exists());
        assert!(rig.storage.mirror_row(&rel).unwrap().is_none());
        assert_eq!(mirror.error_count(), 0);
        assert!(rig
            .storage
            .get_meta(MIRROR_LAST_ERROR_KEY)
            .unwrap()
            .is_none());
    }
}

#[test]
fn projects_files_in_agent_namespaces_leave_vendor_snapshots_untouched() {
    for vendor in ["agent-agy", "agent-codex"] {
        let rig = Rig::new();
        let mirror = rig.mirror();
        let rel = format!("{vendor}/snapshot.jsonl");
        install_snapshot(&mirror, &rel, b"snapshot\n");
        let row = rig.storage.mirror_row(&rel).unwrap().unwrap();
        let zst = mirror.zst_path(&rel);
        let before = fs::read(&zst).unwrap();
        fs::create_dir_all(rig.projects.join(vendor)).unwrap();
        let source = rig.projects.join(&rel);
        fs::write(&source, b"snapshot\nunrelated\n").unwrap();

        assert_eq!(mirror.sync_pass(None), PassStats::default());
        assert!(
            fs::read(&zst).unwrap() == before,
            "preserved transcript bytes"
        );
        assert_eq!(rig.storage.mirror_row(&rel).unwrap().as_ref(), Some(&row));
        assert_eq!(mirror.sync_file(&source), SyncOutcome::NotMirrored);
        assert!(
            fs::read(&zst).unwrap() == before,
            "preserved transcript bytes"
        );
        assert_eq!(rig.storage.mirror_row(&rel).unwrap().as_ref(), Some(&row));
        assert_eq!(mirror.error_count(), 0);
        assert!(rig
            .storage
            .get_meta(MIRROR_LAST_ERROR_KEY)
            .unwrap()
            .is_none());

        let replacement = b"new vendor snapshot\n";
        install_snapshot(&mirror, &rel, replacement);
        let updated = rig.storage.mirror_row(&rel).unwrap().unwrap();
        assert_eq!(updated.source_bytes, replacement.len() as u64);
        assert_eq!(
            updated.tail_hash,
            blake3::hash(replacement).to_hex().as_str()
        );
        assert_eq!(updated.zst_bytes, fs::metadata(&zst).unwrap().len());
        assert_eq!(updated.frames, 1);
        assert!(updated.sealed);
        assert!(
            zstd::stream::decode_all(File::open(zst).unwrap()).unwrap() == replacement,
            "preserved transcript bytes"
        );
    }
}

#[test]
fn mixed_case_agent_folders_are_reserved_for_sync_and_seal() {
    let rig = Rig::new();
    let mirror = rig.mirror();
    let snapshot = "agent-codex/snapshot.jsonl";
    install_snapshot(&mirror, snapshot, b"vendor snapshot\n");
    let row = rig.storage.mirror_row(snapshot).unwrap().unwrap();
    let zst = mirror.zst_path(snapshot);
    let before = fs::read(&zst).unwrap();
    let rels = ["Agent-Codex/snapshot.jsonl", "AGENT-AGY/snapshot.jsonl"];
    for rel in rels {
        let source = rig.projects.join(rel);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(source, b"projects transcript\n").unwrap();
    }

    assert_eq!(mirror.sync_pass(None), PassStats::default());
    for rel in rels {
        assert_eq!(
            mirror.sync_file(&rig.projects.join(rel)),
            SyncOutcome::NotMirrored
        );
        assert!(rig.storage.mirror_row(rel).unwrap().is_none());
        assert_eq!(
            mirror.rebuild_source(rel).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!mirror.seal_file(rel).unwrap());
        assert!(
            fs::read(&zst).unwrap() == before,
            "preserved transcript bytes"
        );
        let current_row = rig.storage.mirror_row(snapshot).unwrap();
        assert_eq!(current_row.as_ref(), Some(&row));
    }
}

#[test]
fn direct_seal_keeps_unindexed_mirror_in_mixed_case_agent_folder() {
    let rig = Rig::new();
    let mirror = rig.mirror();
    let rel = "AGENT-AGY/snapshot.jsonl";
    let source = rig.projects.join(rel);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(source, b"projects transcript\n").unwrap();

    // Put the orphan at the exact spelling passed to seal on any filesystem.
    let zst = mirror.zst_path(rel);
    fs::create_dir_all(zst.parent().unwrap()).unwrap();
    let snapshot = compress_frame(b"vendor snapshot\n").unwrap();
    fs::write(&zst, &snapshot).unwrap();
    assert!(!mirror.seal_file(rel).unwrap());
    assert!(
        fs::read(zst).unwrap() == snapshot,
        "preserved transcript bytes"
    );
    assert!(rig.storage.mirror_row(rel).unwrap().is_none());
}

#[test]
fn vendor_install_rejects_invalid_paths_before_writing() {
    for rel in [
        "Agent-Codex/x.jsonl",
        "agent-codex/../x.jsonl",
        "agent-codex/a/b.jsonl",
        "other/x.jsonl",
        "agent-agy/.",
        "agent-agy/",
        "agent-agy/a\\b.jsonl",
    ] {
        let rig = Rig::new();
        let mirror = rig.mirror();
        let mut frame = tempfile::NamedTempFile::new_in(&rig.data_dir).unwrap();
        let bytes = b"snapshot\n";
        frame.write_all(&compress_frame(bytes).unwrap()).unwrap();
        let result = mirror.install_agent(
            rel,
            frame,
            bytes.len() as u64,
            blake3::hash(bytes).to_hex().to_string(),
        );
        assert!(result.is_err(), "accepted {rel}");
        assert!(!mirror_root(&rig.data_dir).exists(), "wrote for {rel}");
        let rows = rig.storage.mirror_rows().unwrap();
        assert!(rows.is_empty(), "row for {rel}");
    }
}

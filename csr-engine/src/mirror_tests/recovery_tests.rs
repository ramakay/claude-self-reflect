use super::*;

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

// The source can disappear before the mirror has been reconciled with its row.
#[test]
fn mirror_recovery_preserves_the_only_copy_and_reconciles_returning_sources() {
    for extra in [false, true] {
        let rig = Rig::new();
        let mirror = rig.mirror();
        let name = "recover.jsonl";
        let rel = "-tmp-proj/recover.jsonl";
        let source = rig.source(name);
        let zst = mirror.zst_path(rel);
        let first = session_message(1, "first");
        let both = first.clone() + &session_message(2, "second");
        fs::write(&source, &first).unwrap();
        mirror.sync_file(&source);
        let short = fs::read(&zst).unwrap();
        fs::write(&source, &both).unwrap();
        mirror.sync_file(&source);
        let row = rig.storage.mirror_row(rel).unwrap().unwrap();
        assert_eq!(row.frames, 2);

        // A torn file or a crash between frame append and row commit.
        let mut damaged = short;
        if extra {
            damaged = fs::read(&zst).unwrap();
            damaged.extend(compress_frame(b"uncommitted\n").unwrap());
        }
        fs::write(&zst, &damaged).unwrap();
        fs::remove_file(&source).unwrap();
        // A pass checks the length before sealing. Direct callers of seal_file
        // must also refuse to repack a damaged mirror when its source is gone.
        assert!(!mirror.seal_file(rel).unwrap());
        assert!(
            fs::read(&zst).unwrap() == damaged,
            "direct seal changed bytes"
        );
        assert_eq!(rig.storage.mirror_row(rel).unwrap().as_ref(), Some(&row));
        for _ in 0..2 {
            let pass = mirror.sync_pass(None);
            assert_eq!((pass.errors, pass.sealed, pass.synced), (1, 0, 0));
            assert!(fs::read(&zst).unwrap() == damaged, "only surviving bytes");
            assert_eq!(rig.storage.mirror_row(rel).unwrap().as_ref(), Some(&row));
        }
        fs::write(&source, &both).unwrap();
        assert_eq!(mirror.sync_pass(None).errors, 0);
        let decoded = || zstd::stream::decode_all(File::open(&zst).unwrap()).unwrap();
        assert!(
            decoded() == both.as_bytes(),
            "exactly the committed messages"
        );
        assert_eq!(
            rig.storage.mirror_row(rel).unwrap().unwrap().frames,
            if extra { 2 } else { 1 }
        );

        // A shorter source, then a longer rewrite with a different prefix.
        for text in [
            session_message(3, "short"),
            session_message(4, "changed and longer"),
        ] {
            fs::write(&source, &text).unwrap();
            assert!(matches!(
                mirror.sync_file(&source),
                SyncOutcome::Rewritten { .. }
            ));
            assert!(decoded() == text.as_bytes(), "stale mirror contents");
        }
    }
}

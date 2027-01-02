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

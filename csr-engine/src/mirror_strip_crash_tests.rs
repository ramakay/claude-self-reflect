use super::*;

fn check_refusal(check: fn(&Path) -> Result<()>, evidence: &str) {
    for recovery in [false, true] {
        let rig = Rig::new();
        rig.two();
        if recovery {
            rig.stop(Step::Committed);
        }
        let rows = rig.storage.mirror_rows().unwrap();
        let before = tree(&rig.data);
        let (outcome, _) = rig.call(&Hooks {
            check_writers: Some(check),
            ..Hooks::default()
        });
        assert!(format!("{:#}", outcome.unwrap_err()).contains(evidence));
        let after = tree(&rig.data);
        assert_eq!(
            before.keys().collect::<Vec<_>>(),
            after.keys().collect::<Vec<_>>()
        );
        for (path, bytes) in &before {
            assert!(
                after.get(path) == Some(bytes),
                "refusal changed {}",
                path.display()
            );
        }
        assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
    }
}

#[test]
fn simulated_older_daemon_or_stdio_build_refuses_before_fresh_or_recovery_writes() {
    check_refusal(
        |_| {
            writers::assess(
                Ok([(321, Err("different build".into()))].into()),
                Ok(vec![]),
            )
        },
        "321",
    );
}

#[test]
fn simulated_unreadable_live_record_refuses_before_fresh_or_recovery_writes() {
    check_refusal(
        |_| writers::assess(Ok([(322, Err("unknown build".into()))].into()), Ok(vec![])),
        "322",
    );
}

#[test]
fn simulated_other_db_holder_refuses_before_fresh_or_recovery_writes() {
    check_refusal(
        |_| {
            writers::assess(
                Ok(Default::default()),
                Ok(vec![crate::maintenance::DbHolder {
                    pid: 323,
                    executable: "reader".into(),
                }]),
            )
        },
        "323",
    );
}

#[test]
fn simulated_enumeration_failure_refuses_before_fresh_or_recovery_writes() {
    check_refusal(
        |_| writers::assess(Err(anyhow::anyhow!("incomplete process list")), Ok(vec![])),
        "incomplete process list",
    );
}

#[test]
fn newly_seen_writer_stops_before_commit_and_before_first_link() {
    thread_local! {
        static CHECK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
    }
    fn check(_: &Path) -> Result<()> {
        CHECK.with(|counter| {
            let (done, stop) = counter.get();
            counter.set((done + 1, stop));
            ensure!(done + 1 != stop, "new older writer appeared");
            Ok(())
        })
    }
    for stop in [2, 3] {
        let rig = Rig::new();
        rig.two();
        let old = rig.bytes(FIRST);
        let row = rig.row(FIRST);
        CHECK.with(|v| v.set((0, stop)));
        let (result, _) = rig.call(&Hooks {
            check_writers: Some(check),
            ..Hooks::default()
        });
        assert!(result.unwrap_err().to_string().contains("older writer"));
        assert_eq!(rig.bytes(FIRST), old);
        assert_eq!(rig.row(FIRST) == row, stop == 2);
        assert!(files::backups(&rig.paths.root).unwrap().is_empty());
        assert!(rig.paths.work.join(PENDING).is_file());
        assert_eq!(rig.apply().exit(true), 0);
    }
}

#[test]
fn sqlite_busy_aborts_before_row_changes_or_the_first_link() {
    let rig = Rig::new();
    rig.two();
    let before = tree(&rig.paths.transcripts);
    let rows = rig.storage.mirror_rows().unwrap();
    let owner = rusqlite::Connection::open(&rig.database).unwrap();
    owner.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (result, _) = rig.call(&Hooks {
        before_commit: Some(|db, _| db.set_busy_timeout(std::time::Duration::ZERO).unwrap()),
        ..Hooks::default()
    });
    let err = result.unwrap_err();
    assert!(err
        .chain()
        .any(|cause| cause
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|e| matches!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ))));
    assert_eq!(tree(&rig.paths.transcripts), before);
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
    assert!(rig.storage.get_meta(META).unwrap().is_none());
    assert!(files::backups(&rig.paths.root).unwrap().is_empty());
    owner.execute_batch("ROLLBACK").unwrap();
    assert_eq!(rig.apply().stripped, 2);
}

#[test]
fn existing_database_only_and_durable_sqlite_settings() {
    let rig = Rig::new();
    let wrong = rig.data.join("absent.db");
    let before = tree(&rig.data);
    for apply_flag in [true, false] {
        let result = run(&rig.data, &wrong, apply_flag, false, false);
        assert_eq!(result.unwrap_or(1), 1);
        assert_eq!(tree(&rig.data), before);
    }
    Storage::open_strip_existing(&rig.database)
        .unwrap()
        .with_connection(|conn| {
            for (pragma, expected) in [
                ("synchronous", 2),
                ("fullfsync", 1),
                ("checkpoint_fullfsync", 1),
            ] {
                let actual: i32 = conn.query_row(&format!("PRAGMA {pragma}"), [], |r| r.get(0))?;
                assert_eq!(actual, expected, "{pragma}");
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn append_enters_shared_lock_after_commit_and_leaves_file_and_row_alone() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    rig.stop(Step::Committed);
    let bytes = rig.bytes(FIRST);
    let row = rig.row(FIRST);
    assert_ne!(bytes.len() as u64, row.zst_bytes);
    let source = rig.projects.join(FIRST);
    fs::OpenOptions::new()
        .append(true)
        .open(&source)
        .unwrap()
        .write_all(b"new source line\n")
        .unwrap();
    assert!(matches!(rig.mirror().sync_file(&source), SyncOutcome::Busy));
    assert_eq!(rig.bytes(FIRST), bytes);
    assert_eq!(rig.row(FIRST), row);
}

#[test]
fn removed_pending_with_active_meta_preserves_every_recovery_file_and_backup() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Renamed(1));
    fs::remove_file(rig.paths.work.join(PENDING)).unwrap();
    let before = tree(&rig.paths.root);
    let rows = rig.storage.mirror_rows().unwrap();
    assert!(rig.call(&Hooks::default()).0.is_err());
    assert!(purge_old(&rig.paths, &rig.database, true).is_err());
    assert_eq!(tree(&rig.paths.root), before);
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
}

#[test]
fn purge_preserves_unrecorded_entries_and_changed_retained_content() {
    let rig = Rig::new();
    rig.two();
    rig.apply();
    let folder = files::backups(&rig.paths.root).unwrap().remove(0).0;
    let unknown = folder.join("unrecorded.zst");
    fs::write(&unknown, b"keep me").unwrap();
    let before = tree(&folder);
    assert!(purge_old(&rig.paths, &rig.database, true).is_err());
    assert_eq!(tree(&folder), before);
    fs::remove_file(unknown).unwrap();
    let file = folder.join(format!("{SECOND}.zst"));
    let mut bytes = fs::read(&file).unwrap();
    bytes[0] ^= 1;
    fs::write(&file, &bytes).unwrap();
    assert_eq!(purge_old(&rig.paths, &rig.database, true).unwrap(), 3);
    assert_eq!(fs::read(file).unwrap(), bytes);
    assert!(!folder.join(format!("{FIRST}.zst")).exists());
}

#[test]
fn changed_planned_row_is_skipped_in_commit_and_stays_skipped_on_resume() {
    let rig = Rig::new();
    rig.two();
    let original = rig.bytes(FIRST);
    let change = |db: &Storage, _: &Journal| {
        let mut row = db.mirror_row(FIRST).unwrap().unwrap();
        row.updated_at = "external change".into();
        db.mirror_upsert(&row).unwrap();
    };
    let (outcome, _) = rig.call(&Hooks {
        before_commit: Some(change),
        stop: Some(Step::Committed),
        ..Hooks::default()
    });
    assert!(outcome.is_err());
    assert_eq!(rig.row(FIRST).updated_at, "external change");
    let run = rig.pending();
    let report = rig.apply();
    assert_eq!(report.untouched[Skip::ChangedRow.label()], 1);
    assert_eq!(report.resumed, 1);
    assert_eq!(rig.row(FIRST).updated_at, "external change");
    assert_eq!(rig.bytes(FIRST), original);
    assert!(!rig.paths.backup(&run.id, FIRST).exists());
    rig.clean();
}

#[test]
fn linked_stop_then_resume_detaches_the_public_inode_for_each_outcome() {
    for failure in ["none", "exdev", "missing", "prefix", "damaged"] {
        let rig = Rig::new();
        rig.seed(FIRST, &text("first", &payload()));
        let old = rig.bytes(FIRST);
        rig.stop(Step::Linked);
        let backup = rig.paths.backup(&rig.pending().id, FIRST);
        let public = rig.paths.original(FIRST);
        assert!(files::same_inode(
            &fs::metadata(&backup).unwrap(),
            &fs::metadata(&public).unwrap()
        ));
        let staged = rig.paths.staged(FIRST);
        match failure {
            "missing" => fs::remove_file(&staged).unwrap(),
            "prefix" => fs::write(&staged, zstd_frame(b"fir")).unwrap(),
            "damaged" => {
                let mut bytes = fs::read(&staged).unwrap();
                bytes[0] ^= 1;
                fs::write(&staged, bytes).unwrap();
            }
            _ => {}
        }
        let (outcome, report) = rig.call(&Hooks {
            rename_error: (failure == "exdev").then_some(libc::EXDEV),
            ..Hooks::default()
        });
        assert_eq!(outcome.unwrap(), Outcome::Done);
        if failure == "damaged" {
            assert_eq!(report.exit(true), 1);
            assert!(rig.paths.work.join(PENDING).is_file());
            assert!(staged.is_file());
            assert!(files::same_inode(
                &fs::metadata(&public).unwrap(),
                &fs::metadata(&backup).unwrap()
            ));
            continue;
        }
        if failure == "none" {
            assert_eq!(report.resumed, 1);
            assert_eq!(fs::read(&backup).unwrap(), old);
            assert!(!files::same_inode(
                &fs::metadata(&backup).unwrap(),
                &fs::metadata(&public).unwrap()
            ));
        } else {
            assert_eq!(rig.bytes(FIRST), old);
            assert!(!backup.exists(), "{failure}");
        }
        rig.clean();
    }
}

#[test]
fn staged_prefix_or_empty_frame_is_proven_redundant_before_compensation() {
    for prefix in [b"fir".as_slice(), b""] {
        let rig = Rig::new();
        rig.two();
        let public = rig.bytes(FIRST);
        let row = rig.row(FIRST);
        rig.stop(Step::Committed);
        fs::write(rig.paths.staged(FIRST), zstd_frame(prefix)).unwrap();
        let report = rig.apply();
        assert_eq!(report.exit(true), 3);
        assert_eq!(rig.bytes(FIRST), public);
        assert_eq!(rig.row(FIRST), row);
        assert_eq!(report.resumed, 1);
        rig.clean();
    }
}

#[test]
fn unexpected_valid_staged_text_is_never_discarded_on_compensation() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Committed);
    let staged = rig.paths.staged(FIRST);
    let unique = zstd_frame(b"only copy of an unexpected transcript generation\n");
    fs::write(&staged, &unique).unwrap();
    let before = tree(&rig.paths.root);
    for _ in 0..2 {
        let report = rig.apply();
        assert_eq!(report.exit(true), 1);
        assert!(report
            .errors
            .iter()
            .any(|e| e.contains(staged.to_str().unwrap())));
        assert_eq!(fs::read(&staged).unwrap(), unique);
        assert_eq!(tree(&rig.paths.root), before);
        assert!(status_notice(&rig.paths.root).unwrap().contains("paused"));
    }
}

#[test]
fn precommit_reset_after_source_expiry_preserves_last_verified_text() {
    for stop in [Step::Built, Step::Journal, Step::Pending] {
        let rig = Rig::new();
        rig.seed(FIRST, &text("last copy", &payload()));
        fs::remove_file(rig.projects.join(FIRST)).unwrap();
        rig.stop(stop);
        let staged = rig.paths.staged(FIRST);
        let bytes = fs::read(&staged).unwrap();
        assert!(!bytes.is_empty());
        fs::write(rig.paths.original(FIRST), []).unwrap();
        for _ in 0..2 {
            let error = rig.call(&Hooks::default()).0.unwrap_err();
            assert!(format!("{error:#}").contains(staged.to_str().unwrap()));
            assert!(fs::read(&staged).is_ok_and(|found| found == bytes),
        "precommit recovery removed the only verified copy after the source expired and the old writer reset the public file");
            assert_eq!(
                rig.paths.work.join(PENDING).is_file(),
                stop == Step::Pending
            );
            let notice = status_notice(&rig.paths.root);
            if stop == Step::Pending {
                assert!(notice
                    .as_deref()
                    .unwrap()
                    .contains("Mirror capture is paused"));
                assert!(notice.unwrap().contains("mirror strip-images --apply"));
            } else {
                assert!(notice.is_none());
            }
        }
    }
}

#[test]
fn older_writer_reset_preserves_recovery_evidence_before_and_after_link() {
    for stop in [Step::Committed, Step::Linked] {
        let rig = Rig::new();
        rig.seed(FIRST, &text("first", &payload()));
        rig.stop(stop);
        let pending = rig.pending();
        let staged = rig.paths.staged(FIRST);
        let backup = rig.paths.backup(&pending.id, FIRST);
        let new_bytes = fs::read(&staged).unwrap();
        fs::write(rig.paths.original(FIRST), []).unwrap();
        let before = tree(&rig.paths.root);
        let row = rig.row(FIRST);
        let report = rig.apply();
        assert_eq!(report.exit(true), 1);
        assert!(report
            .errors
            .iter()
            .any(|error| error.contains(staged.to_str().unwrap())
                && error.contains(backup.to_str().unwrap())));
        assert_eq!(fs::read(staged).unwrap(), new_bytes);
        assert_eq!(tree(&rig.paths.root), before);
        assert_eq!(rig.pending(), pending);
        assert_eq!(rig.row(FIRST), row);
    }
}

#[test]
fn forged_marker_for_truncated_image_is_rejected_and_invalid_run_survives_apply() {
    let rig = Rig::new();
    let bogus = format!("iVBORw0KGgoAAAANSUhEUgAA{}", "A".repeat(2048));
    let good = payload();
    let mixed = format!("{bogus}\r\n{good}\n");
    rig.seed(FIRST, mixed.as_bytes());
    let report = rig.apply();
    assert_eq!(report.exit(true), 0);
    rig.complete(FIRST, format!("{bogus}\r\n{}\n", marker_text()).as_bytes());

    let digest = Sha256::digest(bogus.as_bytes());
    let short: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let marker = format!(
        "[image omitted by Self-Reflect: png {} base64 chars sha256 {short}]",
        bogus.len()
    );
    let old = rig.data.join("bad-old.zst");
    let new = rig.data.join("forged.zst");
    fs::write(&old, zstd_frame(bogus.as_bytes())).unwrap();
    fs::write(&new, zstd_frame(marker.as_bytes())).unwrap();
    assert!(scan::verify(&old, &new).is_err());
}

#[test]
fn dry_scan_skips_over_cap_and_symlink_before_counting_images() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let public = rig.paths.original(FIRST);
    let link = public.with_file_name("linked.zst");
    symlink(&public, &link).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(
        fs::OpenOptions::new().append(true).open(public).unwrap(),
        1,
    )
    .unwrap();
    let chunk = [b'x'; 65536];
    for _ in 0..=crate::mirror::BATCH_MAX_BYTES / chunk.len() {
        encoder.write_all(&chunk).unwrap();
    }
    encoder.finish().unwrap();
    let mut report = Report::default();
    dry_run(&rig.paths, &mut report);
    assert_eq!(report.untouched[Skip::Symlink.label()], 1);
    assert_eq!(report.untouched[Skip::LineCap.label()], 1);
    assert_eq!(report.reads, 0);
    assert_eq!(report.counts, Counts::default());
}

#[test]
fn dry_scan_non_utf8_archive_is_counted_once_even_when_apfs_cannot_create_it() {
    let path = PathBuf::from(OsString::from_vec(b"\xff.zst".to_vec()));
    let mut report = Report::default();
    dry_archives(vec![Archive { path, len: 20 }], &mut report);
    assert_eq!(report.reads, 0);
    assert_eq!(report.untouched[Skip::NonUtf8.label()], 1);
    assert!(report.errors.is_empty());
}

#[test]
fn direct_checker_decodes_all_four_formats_and_rejects_trailing_bytes() {
    for (format, name) in [
        (image::ImageFormat::Png, "png"),
        (image::ImageFormat::Jpeg, "jpeg"),
        (image::ImageFormat::Gif, "gif"),
        (image::ImageFormat::WebP, "webp"),
    ] {
        let pixels = image::RgbImage::from_fn(48, 48, |x, y| {
            let word = blake3::hash(&[x as u8, y as u8]);
            image::Rgb([word.as_bytes()[0], word.as_bytes()[1], word.as_bytes()[2]])
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut bytes, format).unwrap();
        let mut data = bytes.into_inner();
        assert_eq!(proof::verify_image(&data).unwrap(), name);
        data.extend_from_slice(b"preserve this text");
        assert!(proof::verify_image(&data).is_err());
    }
}

fn closed_run(rig: &Rig) -> (String, PathBuf, String) {
    rig.two();
    assert_eq!(rig.apply().stripped, 2);
    let folder = files::backups(&rig.paths.root).unwrap().remove(0).0;
    let id = folder
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix(BACKUP_PREFIX)
        .unwrap()
        .to_owned();
    let key = format!("mirror_strip_receipt:{id}");
    (key, folder, id)
}

#[test]
fn nightly_memory_export_preserves_only_compact_receipts_for_open_and_closed_runs() {
    let rig = Rig::new();
    let (closed, _, _) = closed_run(&rig);
    rig.seed("p/c.jsonl", &text("third", &payload()));
    rig.stop(Step::Committed);
    let active = format!("mirror_strip_receipt:{}", rig.pending().id);
    crate::nightly_backup::snapshot_for_strip_test(&rig.database).unwrap();
    let exported = rusqlite::Connection::open(rig.data.join("export/csr-memory.db")).unwrap();
    for (key, state) in [(closed, "Closed"), (active, "Active")] {
        let json: String = exported
            .query_row("SELECT value FROM meta WHERE key=?1", [&key], |r| r.get(0))
            .unwrap();
        assert_eq!(Some(&json), rig.storage.get_meta(&key).unwrap().as_ref());
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let keys = value.as_object().unwrap();
        assert_eq!(keys.len(), 5);
        assert_eq!(keys["state"], state);
        assert_eq!(keys["run"].as_object().unwrap().len(), 2);
        assert!(keys["run"]["db"].is_string() && keys["run"]["id"].is_string());
        assert!(
            keys["journal_digest"].is_string()
                && keys["manifest_digest"].is_string()
                && keys["count"].is_number()
        );
        for private in [FIRST, SECOND, "p/c.jsonl", "tail_hash", "source_bytes"] {
            assert!(!json.contains(private));
        }
    }
}

#[test]
fn pre_run_database_with_provisional_link_preserves_pending_and_staged_copies() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Linked);
    let run = rig.pending();
    rig.storage
        .with_transaction(|tx| {
            tx.execute(
                "DELETE FROM meta WHERE key IN (?1, ?2)",
                [META, &format!("mirror_strip_receipt:{}", run.id)],
            )?;
            Ok(())
        })
        .unwrap();
    let before = tree(&rig.paths.root);
    let rows = rig.storage.mirror_rows().unwrap();
    assert!(rig.call(&Hooks::default()).0.is_err());
    assert!(purge_old(&rig.paths, &rig.database, true).is_err());
    assert_eq!(tree(&rig.paths.root), before);
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
}

#[test]
fn database_restored_before_run_has_no_receipt_and_purge_preserves_files() {
    let rig = Rig::new();
    let (key, _, _) = closed_run(&rig);
    rig.storage
        .with_connection(|c| {
            c.execute("DELETE FROM meta WHERE key=?1", [&key])?;
            Ok(())
        })
        .unwrap();
    let before = tree(&rig.paths.root);
    let error = purge_old(&rig.paths, &rig.database, true).unwrap_err();
    assert!(format!("{error:#}").contains("manually"));
    assert_eq!(tree(&rig.paths.root), before);
}

#[test]
fn mismatched_or_missing_closed_manifest_refuses_even_with_matching_archives() {
    let rig = Rig::new();
    let (key, folder, id) = closed_run(&rig);
    let manifest = rig
        .paths
        .root
        .join("strip-receipts")
        .join(format!("{id}.json"));
    let before = tree(&folder);
    fs::write(&manifest, b"{}").unwrap();
    for _ in 0..2 {
        assert!(purge_old(&rig.paths, &rig.database, true).is_err());
        assert_eq!(tree(&folder), before);
        assert!(rig.storage.get_meta(&key).unwrap().is_some());
        if manifest.exists() {
            fs::remove_file(&manifest).unwrap();
        }
    }
}

#[test]
fn purge_rechecks_bytes_at_unlink_after_all_folders_pass_preflight() {
    let rig = Rig::new();
    let (_, folder, _) = closed_run(&rig);
    let hooks = Hooks {
        before_unlink: Some(|path| fs::write(path, zstd_frame(b"intervening text\n")).unwrap()),
        ..Hooks::default()
    };
    assert_eq!(
        purge_with_hooks(&rig.paths, &rig.database, true, &hooks).unwrap(),
        3
    );
    for rel in [FIRST, SECOND] {
        assert!(folder.join(format!("{rel}.zst")).is_file());
    }
    assert!(tree(&folder)
        .values()
        .any(|v| v.as_ref() == Some(&zstd_frame(b"intervening text\n"))));
}

#[test]
fn matching_closed_receipt_is_retired_only_after_durable_purge_and_retry() {
    for stop in [None, Some(Step::PurgeSynced)] {
        let rig = Rig::new();
        let (key, folder, _) = closed_run(&rig);
        let public = tree(&rig.paths.transcripts);
        let result = purge_with_hooks(
            &rig.paths,
            &rig.database,
            true,
            &Hooks {
                stop,
                ..Hooks::default()
            },
        );
        if stop.is_some() {
            assert!(result.is_err());
            assert!(!folder.exists());
            assert!(rig.storage.get_meta(&key).unwrap().is_some());
            purge_old(&rig.paths, &rig.database, true).unwrap();
        } else {
            assert_eq!(result.unwrap(), 0);
        }
        assert!(rig.storage.get_meta(&key).unwrap().is_none());
        assert!(!folder.exists());
        assert_eq!(tree(&rig.paths.transcripts), public);
    }
}

#[test]
fn postcommit_database_with_precommit_mirror_keeps_staging_and_active_receipt() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Committed);
    let id = rig.pending().id;
    fs::remove_dir_all(&rig.paths.work).unwrap(); // simulate restoring the old mirror only
    let before = tree(&rig.paths.root);
    let rows = rig.storage.mirror_rows().unwrap();
    assert!(rig.call(&Hooks::default()).0.is_err());
    assert!(purge_old(&rig.paths, &rig.database, true).is_err());
    assert_eq!(
        rig.storage.get_meta(META).unwrap().as_deref(),
        Some(id.as_str())
    );
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
    assert_eq!(tree(&rig.paths.root), before);
}
fn large_candidate(rig: &Rig) {
    let mut bytes = text("first", &payload());
    let mut random = vec![0; 3 << 20];
    blake3::Hasher::new().finalize_xof().fill(&mut random);
    for chunk in random.chunks(1000) {
        use base64::Engine as _;
        bytes.extend_from_slice(
            base64::engine::general_purpose::STANDARD
                .encode(chunk)
                .as_bytes(),
        );
        bytes.push(b'\n');
    }
    rig.seed(FIRST, &bytes);
    rig.seed(SECOND, &text("second", &payload()));
}

#[test]
fn older_receipt_temp_is_removed_only_if_its_bytes_match_the_manifest() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::ReceiptWrite);
    let scratch = rig.paths.work.join(".tmpabc123");
    fs::rename(rig.paths.work.join("retained.part"), &scratch).unwrap();
    fs::write(&scratch, b"unrelated transcript text").unwrap();
    let before = tree(&rig.paths.root);
    assert!(rig.call(&Hooks::default()).0.is_err());
    assert_eq!(tree(&rig.paths.root), before);
    fs::write(&scratch, b"{").unwrap();
    assert_eq!(rig.apply().resumed, 2);
    rig.clean();
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::CloseTransaction);
    fs::write(rig.paths.work.join(".tmpold123"), b"{").unwrap();
    assert_eq!(rig.apply().exit(true), 0);
    rig.clean();
}

#[test]
fn retry_never_replaces_unrecognized_content_at_the_retained_manifest_name() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Published);
    let dir = rig.paths.root.join("strip-receipts");
    fs::create_dir_all(&dir).unwrap();
    let target = dir.join(format!("{}.json", rig.pending().id));
    fs::write(&target, b"unrelated transcript text").unwrap();
    let err = rig.call(&Hooks::default()).0.unwrap_err();
    assert!(err
        .to_string()
        .contains("existing retained manifest differs"));
    assert_eq!(fs::read(&target).unwrap(), b"unrelated transcript text");
    assert!(pending_exists(&rig.paths.root).unwrap());
    fs::rename(&target, rig.data.join("preserved-text")).unwrap();
    assert_eq!(rig.apply().resumed, 2);
    rig.clean();
}

#[test]
fn legacy_cleanup_without_owner_uses_the_plan_before_removing_staged_text() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Built);
    fs::remove_file(rig.paths.work.join("owner.json")).unwrap();
    assert_eq!(rig.apply().stripped, 2);
    rig.clean();
}

#[test]
fn torn_stage_at_magic_header_and_in_large_payload_recovers_automatically() {
    for cut in [4, 5, (2 << 20) + 491] {
        let rig = Rig::new();
        large_candidate(&rig);
        rig.stop(Step::Built);
        let stage = File::options()
            .write(true)
            .open(rig.paths.staged(FIRST))
            .unwrap();
        assert!(stage.metadata().unwrap().len() > cut);
        stage.set_len(cut).unwrap();
        drop(stage);
        assert_eq!(rig.apply().stripped, 2);
        rig.clean();
    }
}

#[test]
fn failed_large_candidate_cleans_before_marker_and_retry_finishes() {
    for code in [libc::EIO, libc::ENOSPC] {
        let rig = Rig::new();
        large_candidate(&rig);
        let rows = rig.storage.mirror_rows().unwrap();
        let originals = tree(&rig.paths.transcripts);
        let (outcome, report) = rig.call(&Hooks {
            stage_error: Some(code),
            stop: Some(Step::Pending),
            ..Hooks::default()
        });
        assert_eq!(outcome.unwrap(), Outcome::Done);
        assert!(report
            .errors
            .iter()
            .any(|s| s.contains(&io::Error::from_raw_os_error(code).to_string())));
        rig.clean();
        assert_eq!(rows, rig.storage.mirror_rows().unwrap());
        assert_eq!(originals, tree(&rig.paths.transcripts));
        assert_eq!(rig.apply().stripped, 2);
    }
}

#[test]
fn partial_purge_after_append_and_interruption_reconciles_the_retained_manifest() {
    for stop in [
        None,
        Some(Step::PurgeUnlink),
        Some(Step::SubsetPrepared),
        Some(Step::SubsetSelected),
    ] {
        let rig = Rig::new();
        let third = "p/c.jsonl";
        rig.two();
        rig.seed(third, &text("third", &payload()));
        let old = rig.bytes(third);
        assert_eq!(rig.apply().stripped, 3);
        let source = rig.projects.join(third);
        fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap()
            .write_all(b"new text\n")
            .unwrap();
        assert!(matches!(
            rig.mirror().sync_file(&source),
            SyncOutcome::Appended { .. }
        ));
        let folder = files::backups(&rig.paths.root).unwrap().remove(0).0;
        let id = folder
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_prefix(BACKUP_PREFIX)
            .unwrap();
        let key = format!("mirror_strip_receipt:{id}");
        let before = tree(&folder);
        assert_eq!(purge_old(&rig.paths, &rig.database, false).unwrap(), 3);
        assert_eq!(tree(&folder), before);
        let result = purge_with_hooks(
            &rig.paths,
            &rig.database,
            true,
            &Hooks {
                stop,
                ..Hooks::default()
            },
        );
        if let Some(step) = stop {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains(&format!("{step:?}")));
            assert!(!folder.join(format!("{FIRST}.zst")).exists());
            assert_eq!(
                folder.join(format!("{SECOND}.zst")).exists(),
                step == Step::PurgeUnlink
            );
            assert_eq!(purge_old(&rig.paths, &rig.database, true).unwrap(), 3);
        } else {
            assert_eq!(result.unwrap(), 3);
        }
        assert_eq!(fs::read(folder.join(format!("{third}.zst"))).unwrap(), old);
        for rel in [FIRST, SECOND] {
            assert!(!folder.join(format!("{rel}.zst")).exists());
        }
        let receipt: serde_json::Value =
            serde_json::from_str(&rig.storage.get_meta(&key).unwrap().unwrap()).unwrap();
        let bytes = fs::read(
            rig.paths
                .root
                .join("strip-receipts")
                .join(format!("{id}.json")),
        )
        .unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(receipt["state"], "Closed");
        assert_eq!(receipt["count"], 1);
        assert_eq!(
            fs::read_dir(rig.paths.root.join("strip-receipts"))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            receipt["manifest_digest"],
            blake3::hash(&bytes).to_hex().as_str()
        );
        assert_eq!(
            manifest.as_object().unwrap().keys().collect::<Vec<_>>(),
            [third]
        );
    }
}

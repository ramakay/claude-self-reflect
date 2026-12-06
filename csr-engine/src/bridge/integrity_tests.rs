use super::*;

#[test]
fn recovery_unlocks_before_notifying_even_with_a_duplicated_descriptor() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join(DB_FILE);
    let guard = lock_exclusive(&database).unwrap();
    let duplicate = match &guard {
        BridgeFileLock::Descriptor { _lock } => _lock.0.try_clone().unwrap(),
        #[cfg(target_os = "macos")]
        BridgeFileLock::FilePort { .. } => unreachable!(),
    };
    assert!(lock_shared(&database).is_err());
    drop(guard);
    let reader = lock_shared(&database).unwrap();
    drop(duplicate);
    drop(reader);
}

#[cfg(target_os = "macos")]
#[test]
fn fileport_keeps_directory_locked_until_the_last_reader_closes() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join(DB_FILE);
    let first = lock_shared(&database).unwrap();
    let second = lock_shared(&database).unwrap();
    assert!(matches!(second, BridgeFileLock::FilePort { .. }));
    drop(first);
    let probe = File::open(temp.path()).unwrap();
    assert_eq!(
        FileExt::try_lock_exclusive(&probe).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(second);
    lock_exclusive(&database).unwrap();
}

fn create_database(path: &Path) {
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch("CREATE TABLE bridge_items (id TEXT PRIMARY KEY); INSERT INTO bridge_items VALUES ('kept');")
        .unwrap();
}

#[test]
fn startup_recovery_preserves_corrupt_database_and_restores_backup() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let database = keep.join(DB_FILE);
    create_database(&database);

    let backup = backup_if_due(&keep, true).unwrap().unwrap();
    fs::write(&database, b"bad sqlite header").unwrap();

    let preserved = repair_on_start(&keep).unwrap().unwrap();

    assert!(preserved.join(DB_FILE).is_file());
    assert!(!preserved.join("recovery-pending").exists());
    assert!(!keep.join("bridge-integrity-pending").exists());
    assert!(keep.join("bridge-integrity-blocker.json").is_file());
    assert_eq!(
        fs::read(preserved.join(DB_FILE)).unwrap(),
        b"bad sqlite header"
    );
    verify_database(&database).unwrap();
    assert_eq!(newest_verified_backup(&keep).unwrap(), Some(backup));
    let connection = Connection::open(&database).unwrap();
    let value: String = connection
        .query_row("SELECT id FROM bridge_items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "kept");
}

#[test]
fn recovery_posts_a_blocker_to_each_restored_room() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let database = keep.join(DB_FILE);
    let room = crate::bridge::item::room_id("/repo");
    let historical_room = crate::bridge::item::room_id("/archive");
    let store = BridgeStore::open(&database).unwrap();
    super::super::store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Codex,
            session: "restored-peer".into(),
            worktree: "/repo".into(),
        },
        None,
        crate::bridge::store::now_secs(),
    )
    .unwrap();
    store
        .publish(
            PublishRequest {
                room: historical_room.clone(),
                origin: Origin {
                    provider: Provider::Codex,
                    session: "past-peer".into(),
                    worktree: "/archive".into(),
                },
                kind: ItemKind::Decision,
                summary: "Fixture decision".into(),
                data: serde_json::json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "old-note".into(),
                caused_by: None,
                observed_at: crate::bridge::store::now_secs(),
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    drop(store);
    backup_if_due(&keep, true).unwrap().unwrap();
    fs::write(&database, b"damaged bridge").unwrap();

    repair_on_start(&keep).unwrap().unwrap();

    assert!(!keep.join("bridge-integrity-blocker.json").exists());
    let restored = BridgeStore::open(&database).unwrap();
    for id in [room, historical_room] {
        let snapshot = restored
            .room_snapshot(&id, None, 20, crate::bridge::store::now_secs())
            .unwrap();
        assert!(snapshot
            .items
            .iter()
            .any(|item| item.item.kind == ItemKind::Blocker
                && item
                    .item
                    .summary
                    .contains("restored from a verified backup")));
    }
}

#[test]
fn backup_rotation_retains_the_newest_twenty_four_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    let directory = backup_dir(&keep);
    fs::create_dir_all(&directory).unwrap();
    for index in 0..30 {
        let path = directory.join(format!("bridge-{index:020}.db"));
        create_database(&path);
    }

    rotate_backups(&keep).unwrap();

    let retained = backup_files(&keep).unwrap();
    assert_eq!(retained.len(), BACKUP_COUNT);
    assert!(retained[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .contains("00000000000000000006"));
}

#[test]
fn twenty_five_forced_online_backups_rotate_to_the_newest_twenty_four() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    create_database(&keep.join(DB_FILE));

    for _ in 0..25 {
        backup_if_due(&keep, true).unwrap().unwrap();
    }

    let retained = backup_files(&keep).unwrap();
    assert_eq!(retained.len(), 24);
    for path in retained {
        verify_database(&path).unwrap();
    }
}

#[test]
fn missing_backup_keeps_corrupt_family_quarantined_and_leaves_blocker_marker() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let database = keep.join(DB_FILE);
    fs::write(&database, b"broken bridge database").unwrap();

    let error = repair_on_start(&keep).unwrap_err();

    assert!(error.to_string().contains("no good backup exists"));
    assert!(!database.exists());
    assert!(keep.join("bridge-integrity-blocker.json").is_file());
    assert!(keep.join("bridge-integrity-pending").is_file());
    let quarantine = latest_quarantine(&keep).unwrap().unwrap();
    assert_eq!(
        fs::read(quarantine.join(DB_FILE)).unwrap(),
        b"broken bridge database"
    );
}

#[test]
fn missing_main_with_orphan_wal_waits_for_restore_instead_of_creating_an_empty_bridge() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir(&keep).unwrap();
    let database = keep.join(DB_FILE);
    create_database(&database);
    backup_if_due(&keep, true).unwrap().unwrap();
    fs::remove_file(&database).unwrap();
    fs::write(keep.join("bridge.db-wal"), b"orphan journal").unwrap();
    assert!(BridgeStore::open(&database).is_err());
    assert!(!database.exists());
    assert!(backup_if_due(&keep, true).is_err());

    let preserved = repair_on_start(&keep).unwrap().unwrap();
    assert_eq!(
        fs::read(preserved.join("bridge.db-wal")).unwrap(),
        b"orphan journal"
    );
    verify_database(&database).unwrap();
}

#[test]
fn interrupted_family_move_resumes_remaining_sidecars_into_the_same_quarantine() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let database = keep.join(DB_FILE);
    create_database(&database);
    let _backup = backup_if_due(&keep, true).unwrap().unwrap();

    let quarantine = keep.join("bridge-corrupt-interrupted");
    fs::create_dir(&quarantine).unwrap();
    fs::write(quarantine.join("recovery-pending"), b"pending\n").unwrap();
    fs::rename(&database, quarantine.join(DB_FILE)).unwrap();
    fs::write(keep.join("bridge.db-wal"), b"partial family move").unwrap();

    let restored_quarantine = repair_on_start(&keep).unwrap().unwrap();

    assert_eq!(restored_quarantine, quarantine);
    assert_eq!(
        fs::read(quarantine.join("bridge.db-wal")).unwrap(),
        b"partial family move"
    );
    verify_database(&database).unwrap();
}

#[test]
fn valid_restored_database_is_not_quarantined_again_after_interrupted_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let keep = temp.path().join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let database = keep.join(DB_FILE);
    create_database(&database);

    let quarantine = keep.join("bridge-corrupt-restored");
    fs::create_dir(&quarantine).unwrap();
    fs::write(quarantine.join("recovery-pending"), b"pending\n").unwrap();
    fs::write(keep.join("bridge-integrity-pending"), b"pending\n").unwrap();
    fs::write(
        keep.join("bridge-integrity-blocker.json"),
        b"{\"kind\":\"bridge_integrity_recovery\",\"state\":\"pending\"}\n",
    )
    .unwrap();

    assert_eq!(repair_on_start(&keep).unwrap(), None);

    assert!(database.is_file());
    assert!(!quarantine.join("recovery-pending").exists());
    assert!(!keep.join("bridge-integrity-pending").exists());
    assert_eq!(
        fs::read_dir(&keep)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("bridge-corrupt-")
            })
            .count(),
        1
    );
}

#[test]
fn recovery_uses_legacy_nightly_backup_when_no_hourly_copy_exists() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let keep = data.join("csr-companion");
    let backups = data.join("db-backups");
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&backups).unwrap();
    let database = keep.join(DB_FILE);
    let nightly = backups.join("bridge.nightly.db");
    create_database(&nightly);
    fs::write(&database, b"damaged bridge").unwrap();

    repair_on_start(&keep).unwrap().unwrap();

    verify_database(&database).unwrap();
    let restored = Connection::open(&database).unwrap();
    let value: String = restored
        .query_row("SELECT id FROM bridge_items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "kept");
}

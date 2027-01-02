use super::*;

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

#[cfg(feature = "extended-regression")]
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

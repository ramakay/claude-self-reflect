use super::*;
use rusqlite::Connection;

fn at(hhmm: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-11-29T{hhmm}:00-08:00")).unwrap()
}

fn config(dir: &Path, repo: &Path, ship_command: Option<&[&str]>) {
    fs::write(
        dir.join(CONFIG_FILE),
        toml::to_string(&ConfigFile {
            enabled: true,
            local_time: None,
            room_repo: Some(repo.to_path_buf()),
            ship_command: ship_command.map(|args| args.iter().map(|s| (*s).into()).collect()),
        })
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn wakes_after_the_due_time_and_catches_up_across_midnight_once() {
    let time = NaiveTime::from_hms_opt(3, 30, 0).unwrap();
    let yesterday = at("03:29").date_naive().pred_opt().unwrap();
    let today = at("03:29").date_naive();
    assert_eq!(due(at("03:29").naive_local(), time, today, None), None);
    assert_eq!(
        due(at("06:18").naive_local(), time, today, None),
        Some(today)
    );
    assert_eq!(
        due(at("06:18").naive_local(), time, today, Some(today)),
        None
    );
    assert_eq!(
        due(at("02:15").naive_local(), time, yesterday, None),
        Some(yesterday)
    );
    assert_eq!(
        due(at("02:15").naive_local(), time, yesterday, Some(yesterday)),
        None
    );
}

#[test]
fn status_reports_disabled_pending_and_the_last_run() {
    let f = snapshot::tests::Fixture::new();
    let dir = f.dir.path();
    let stop = AtomicBool::new(false);
    assert_eq!(status(&f.db).state, "disabled");
    tick(&f.db, at("06:18"), &stop).unwrap();
    assert!(!dir.join(snapshot::CORPUS_COPY).exists());

    config(dir, dir, None);
    let pending = status(&f.db);
    assert_eq!(pending.state, "pending");
    assert_eq!(pending.local_time.as_deref(), Some("03:30"));
    tick(&f.db, at("03:29"), &stop).unwrap();
    assert!(!dir.join(snapshot::CORPUS_COPY).exists());

    tick(&f.db, at("06:18"), &stop).unwrap();
    let finished = status(&f.db);
    let run = finished.last_run.unwrap();
    assert_eq!(run.scheduled_for, at("06:18").date_naive());
    assert_eq!(
        run.local,
        LocalOutcome::Complete {
            bridge_included: true
        }
    );
    assert_eq!(run.shipping, Shipping::NotConfigured);
    let bytes = fs::read(dir.join(STATE_FILE)).unwrap();
    tick(&f.db, at("12:55"), &stop).unwrap();
    assert_eq!(fs::read(dir.join(STATE_FILE)).unwrap(), bytes);
}

#[test]
fn ship_receives_checked_files_and_uses_argv_as_configured() {
    let f = snapshot::tests::Fixture::new();
    let dir = f.dir.path();
    let script = r#"test -s "$CSR_BACKUP_CORPUS" && test -s "$CSR_BACKUP_EXPORT" &&
        test -s "$CSR_BACKUP_BRIDGE" && printf '%s' "$1" > shipped"#;
    config(
        dir,
        dir,
        Some(&["/bin/sh", "-c", script, "ship", "with spaces"]),
    );
    tick(&f.db, at("06:18"), &AtomicBool::new(false)).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("shipped")).unwrap(),
        "with spaces"
    );
    assert_eq!(status(&f.db).last_run.unwrap().shipping, Shipping::Complete);
}

#[test]
fn failure_retries_blocker_delivery_to_the_configured_room_exactly_once() {
    let _bridge_on = scope::KillSwitchForTest::set(false);
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let db_path = data.join("csr-engine.db");
    let keep = data.join("csr-companion");
    let bridge_path = store::default_path(&keep);
    fs::write(&db_path, "corrupt test corpus").unwrap();
    scope::set_enabled(&keep, true, "backup-test", &[Provider::Codex]).unwrap();
    let repo = data.join("csr-room");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    config(data, &repo, Some(&["/bin/sh", "-c", "touch shipped"]));
    let stop = AtomicBool::new(false);
    let now = at("06:18");
    let err = tick(&db_path, now, &stop).unwrap_err();
    assert!(err.to_string().contains("bridge database unavailable"));
    assert!(!bridge_path.exists());
    assert!(!data.join("shipped").exists());
    assert_eq!(status(&db_path).pending_blockers, 1);
    let before_ack = fs::read(data.join(STATE_FILE)).unwrap();

    let db = store::BridgeStore::open(&bridge_path).unwrap();
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(1)).unwrap();
    tick(&db_path, at("07:00"), &stop).unwrap();
    assert_eq!(status(&db_path).pending_blockers, 0);

    // Replay the state that was on disk immediately before acknowledgement.
    fs::write(data.join(STATE_FILE), before_ack).unwrap();
    tick(&db_path, at("07:00"), &stop).unwrap();
    assert_eq!(status(&db_path).pending_blockers, 0);
    let actual = Connection::open(&bridge_path).unwrap();
    let (count, actual_room, kind): (i64, String, String) = actual
        .query_row("SELECT count(*), room, kind FROM bridge_items", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(
        (count, actual_room.as_str(), kind.as_str()),
        (1, room.as_str(), "blocker")
    );
    assert_eq!(db.room_max_seq(&room).unwrap(), 1);
    assert!(matches!(
        status(&db_path).last_run.unwrap().local,
        LocalOutcome::Failed { .. }
    ));
    println!("One blocker in room {room} after unavailable bridge and durable replay");
}

use super::*;

/// A home whose daemon lock is held by this test process, with a daemon run
/// record for this pid and three recorded starts.
fn running_daemon_home() -> (tempfile::TempDir, std::fs::File) {
    use fs2::FileExt;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join(".claude-self-reflect");
    std::fs::create_dir_all(data.join("run")).unwrap();
    let pid = std::process::id();
    std::fs::write(data.join("daemon.lock"), pid.to_string()).unwrap();
    let held = std::fs::OpenOptions::new()
        .write(true)
        .open(data.join("daemon.lock"))
        .unwrap();
    FileExt::try_lock_exclusive(&held).unwrap();
    std::fs::write(
        data.join("run").join(format!("{pid}.json")),
        serde_json::json!({
            "pid": pid,
            "version": "10.1.0",
            "git_sha": "abc",
            "exe_identity": {"dev": 1, "ino": 2, "len": 3, "mtime_ns": 4, "ctime_ns": 5},
            "role": "daemon",
            "started_at": "2026-11-17T03:31:59+00:00",
            "parent_cmd": "launchd",
        })
        .to_string(),
    )
    .unwrap();
    let history = crate::daemon_history::path_in(home.path());
    for (p, at) in [
        (1, "2026-11-17T03:30:27Z"),
        (2, "2026-11-17T03:31:28Z"),
        (pid, "2026-11-17T03:31:58Z"),
    ] {
        crate::daemon_history::record_start(
            &history,
            p,
            "10.1.0",
            DateTime::parse_from_rfc3339(at)
                .unwrap()
                .with_timezone(&Utc),
        );
    }
    (home, held)
}

#[test]
fn a_running_daemon_reports_its_start_time_uptime_and_restarts() {
    let (home, _held) = running_daemon_home();
    let now = DateTime::parse_from_rfc3339("2026-11-17T03:33:29Z")
        .unwrap()
        .with_timezone(&Utc);
    let status = gather_daemon_at(Some(home.path()), true, now);
    assert!(status.up);
    assert_eq!(
        status.started_at.as_deref(),
        Some("2026-11-17T03:31:59+00:00")
    );
    assert_eq!(status.uptime_secs, Some(90));
    let history = status.history.expect("the history file exists");
    assert_eq!(history.starts_last_10m, 3);
    assert_eq!(history.starts_last_1h, 3);
    assert_eq!(history.starts_last_24h, 3);
    assert_eq!(
        history.previous_run_end.as_deref(),
        Some("unknown (pid 2 ended without an exit line)")
    );
    let json = serde_json::to_value(gather_daemon_at(Some(home.path()), true, now)).unwrap();
    assert_eq!(json["history"]["starts_last_1h"], 3);
    assert_eq!(json["uptime_secs"], 90);
}

use std::sync::Mutex;

use super::super::build::tests::Rig;
use super::super::store::{folder, PartStore};
use super::*;
use crate::provenance::Speaker;

const QUICK: Timing = Timing {
    tick: Duration::from_millis(20),
    first: Duration::ZERO,
    gap: Duration::from_millis(20),
    anyway: Duration::from_secs(3600),
    recount: Duration::from_millis(20),
    longest: Duration::from_secs(1),
};

fn mark(row: i64) -> Mark {
    Mark {
        newest_row: row,
        ..Mark::default()
    }
}

fn ran(busy: bool) -> Option<Outcome> {
    Some(Outcome {
        busy,
        complete: !busy,
        ..Outcome::default()
    })
}

#[test]
fn a_pass_is_due_when_the_store_moved_or_the_index_is_not_done() {
    let start = Instant::now();
    let mut schedule = Schedule::new(TIMING, start);
    let due = |s: &Schedule, at, row, complete| s.due(at, &mark(row), complete, false);
    assert!(!due(&schedule, start, 0, false), "an empty store");
    assert!(due(&schedule, start, 5, true), "the first look");
    schedule.after(start, mark(5), ran(false));
    let soon = start + TIMING.gap;
    assert!(!due(&schedule, start, 6, true), "within the gap");
    assert!(!due(&schedule, soon, 5, true), "nothing moved");
    assert!(due(&schedule, soon, 6, true), "a session grew");
    assert!(due(&schedule, soon, 5, false), "not complete");
    assert!(due(&schedule, start + TIMING.anyway, 5, true));
}

#[test]
fn waiting_for_power_runs_no_builder_until_the_store_moves_or_power_is_back() {
    let start = Instant::now();
    let mut schedule = Schedule::new(TIMING, start);
    let waiting = Outcome {
        waiting_for_power: true,
        ..Outcome::default()
    };
    schedule.after(start, mark(5), Some(waiting));
    let later = start + TIMING.anyway;
    assert!(!schedule.due(later, &mark(5), false, false));
    assert!(schedule.due(later, &mark(6), false, false), "a new session");
    assert!(schedule.due(later, &mark(5), false, true), "plugged in");
    schedule.after(later, mark(5), ran(false));
    assert!(schedule.due(later + TIMING.gap, &mark(5), false, false));
}

/// Keeping up stays under its share of the disk, also while the store moves all
/// the time.
#[test]
fn a_pass_that_used_much_of_the_disk_is_followed_by_a_longer_rest() {
    let start = Instant::now();
    let mut schedule = Schedule::new(TIMING, start);
    let mut rest_after = |disk_mb: u64| {
        let used = Outcome {
            complete: true,
            disk_mb,
            ..Outcome::default()
        };
        schedule.after(start, mark(5), Some(used));
        (0..=3600)
            .find(|&s| schedule.due(start + Duration::from_secs(s), &mark(6), true, false))
            .unwrap()
    };
    assert_eq!(rest_after(2), 30, "a small pass");
    assert_eq!(rest_after(200), 4 * 60);
    assert_eq!(rest_after(1_140), 1_368, "two large live sessions");
    assert_eq!(rest_after(1_000_000), 30 * 60, "never longer");
}

/// Large sources that wait for their next read start no pass after pass.
#[test]
fn large_sources_that_wait_are_looked_at_again_after_two_minutes() {
    let start = Instant::now();
    let mut schedule = Schedule::new(TIMING, start);
    let waiting = Outcome {
        sources_wait: true,
        ..Outcome::default()
    };
    schedule.after(start, mark(5), Some(waiting));
    let due = |after: u64, row| {
        schedule.due(start + Duration::from_secs(after), &mark(row), false, false)
    };
    assert!(!due(119, 5), "nothing else moved");
    assert!(due(120, 5));
    assert!(due(30, 6), "another session grew");
}

#[test]
fn another_builder_is_waited_for_and_failures_back_off() {
    let start = Instant::now();
    let mut schedule = Schedule::new(TIMING, start);
    schedule.after(start, mark(5), ran(true));
    let due = |s: &Schedule, at| s.due(at, &mark(5), false, false);
    assert!(due(&schedule, start + TIMING.gap));
    schedule.after(start, mark(5), None);
    assert!(!due(&schedule, start + TIMING.gap));
    assert!(due(&schedule, start + TIMING.gap * 2));
    for _ in 0..40 {
        schedule.after(start, mark(5), None);
    }
    assert!(!due(&schedule, start + TIMING.longest - TIMING.gap));
    assert!(due(&schedule, start + TIMING.longest));
}

#[test]
fn the_mark_moves_with_a_new_chunk_and_with_a_deletion() {
    let rig = Rig::new();
    let db = rig.dir.path().join("csr-engine.db");
    let mut watch = Watch::open(&db, QUICK).unwrap();
    let empty = watch.look(QUICK).unwrap();
    assert_eq!(empty.newest_row, 0);
    rig.chunk("a", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "one");
    rig.chunk("b", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "two");
    let two = watch.look(QUICK).unwrap();
    assert!(two.newest_row > 0);
    assert_eq!(two.chunks, 2);
    assert_eq!(watch.look(QUICK).unwrap(), two);
    // The older one goes: the newest row stays, the count tells.
    rig.storage.delete_chunks_for_conversation("a").unwrap();
    std::thread::sleep(QUICK.recount);
    let one = watch.look(QUICK).unwrap();
    assert_eq!((one.newest_row, one.chunks), (two.newest_row, 1));
}

/// The daemon counts all chunks a few times a day. A deletion is seen at the next look.
#[test]
fn a_deletion_is_seen_without_counting_all_chunks() {
    let rig = Rig::new();
    let db = rig.dir.path().join("csr-engine.db");
    let mut watch = Watch::open(&db, TIMING).unwrap();
    rig.chunk("a", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "one");
    rig.chunk("b", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "two");
    let two = watch.look(TIMING).unwrap();
    rig.storage.delete_chunks_for_conversation("a").unwrap();
    let one = watch.look(TIMING).unwrap();
    assert_ne!(one, two);
    assert_eq!(watch.look(TIMING).unwrap(), one, "seen once");
}

/// A rename keeps every row, file and count; the filing pass writes the time.
#[test]
fn the_mark_moves_when_sessions_were_filed_elsewhere() {
    let rig = Rig::new();
    let db = rig.dir.path().join("csr-engine.db");
    let mut watch = Watch::open(&db, QUICK).unwrap();
    rig.chunk("a", "lab", "2026-10-01T00:00:00Z", 0, Speaker::User, "one");
    let before = watch.look(QUICK).unwrap();
    rig.storage
        .with_connection(|db| {
            db.execute("UPDATE chunks SET project_name='doors'", [])?;
            Ok(())
        })
        .unwrap();
    rig.storage
        .set_meta("sessions_filed_at", "2026-10-01T00:05:00Z")
        .unwrap();
    let after = watch.look(QUICK).unwrap();
    let start = Instant::now();
    let soon = start + TIMING.gap;
    for waits_for_power in [false, true] {
        let mut schedule = Schedule::new(TIMING, start);
        let last = Outcome {
            complete: !waits_for_power,
            waiting_for_power: waits_for_power,
            ..Outcome::default()
        };
        schedule.after(start, before.clone(), Some(last));
        assert!(
            schedule.due(soon, &after, !waits_for_power, false),
            "on battery: {waits_for_power}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_loop_runs_a_builder_for_each_change_and_none_at_rest() {
    let rig = Rig::new();
    let db = rig.dir.path().join("csr-engine.db");
    let data_dir = rig.dir.path().to_path_buf();
    let runs = Arc::new(Mutex::new(0usize));
    let counted = Arc::clone(&runs);
    // Stands for a builder that leaves a complete index. A real pass names its
    // model before that, and with the name come the word lengths the search
    // needs.
    let launch: Launch = Arc::new(move |_, _| {
        *counted.lock().unwrap() += 1;
        let named = crate::parts::PartSettings {
            embedder: "bge-small-en-v1.5".to_owned(),
            ..Default::default()
        };
        let store = PartStore::open_write(&folder(&data_dir), &named).unwrap();
        store.set_meta("complete", "1").unwrap();
        ran(false)
    });
    let shutdown = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(follow(db, Arc::clone(&shutdown), QUICK, launch, || false));
    let settle = || tokio::time::sleep(Duration::from_millis(300));
    let count = || *runs.lock().unwrap();
    settle().await;
    assert_eq!(count(), 0, "an empty store starts no builder");
    rig.chunk("a", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "one");
    settle().await;
    assert_eq!(count(), 1);
    settle().await;
    assert_eq!(count(), 1, "nothing moved");
    rig.chunk("b", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "two");
    settle().await;
    assert_eq!(count(), 2);
    shutdown.store(true, Ordering::SeqCst);
    task.await.unwrap();
}

/// A server without a daemon builds the index, and leaves it to a daemon that
/// holds its lock, whenever that one started.
#[test]
fn a_server_builds_only_while_no_daemon_holds_the_lock() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("daemon.lock");
    let runs = Arc::new(Mutex::new(0usize));
    let counted = Arc::clone(&runs);
    let inner: Launch = Arc::new(move |_, _| {
        *counted.lock().unwrap() += 1;
        ran(false)
    });
    let launch = unless_daemon(Some(path.clone()), inner);
    let go = || launch(Path::new("/d/csr-engine.db"), &AtomicBool::new(false)).unwrap();
    assert!(!go().busy, "no lock file: no daemon ever ran");
    let daemon = std::fs::File::create(&path).unwrap();
    assert!(!go().busy, "a lock nobody holds");
    fs2::FileExt::lock_exclusive(&daemon).unwrap();
    assert!(go().busy, "the daemon has the work");
    assert_eq!(*runs.lock().unwrap(), 2);
    fs2::FileExt::unlock(&daemon).unwrap();
    assert!(!go().busy, "the daemon is gone");
    assert_eq!(*runs.lock().unwrap(), 3);
}

/// The server aborts its loops when its session closes. A builder that still
/// runs then must end, or the server would wait for it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closing_server_stops_the_builder_it_started() {
    let rig = Rig::new();
    let db = rig.dir.path().join("csr-engine.db");
    rig.chunk("a", "p", "2026-10-01T00:00:00Z", 0, Speaker::User, "one");
    let ended = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&ended);
    let (started, has_started) = std::sync::mpsc::channel();
    let launch: Launch = Arc::new(move |_, shutdown| {
        let mut hangs = Command::new("/bin/sh");
        hangs.args(["-c", "exec sleep 60"]);
        started.send(()).unwrap();
        *seen.lock().unwrap() = Some(run_builder(hangs, shutdown).is_err());
        None
    });
    let task = tokio::spawn(async move {
        let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
        follow(db, Arc::clone(&stop.0), QUICK, launch, || false).await;
    });
    tokio::task::spawn_blocking(move || has_started.recv_timeout(Duration::from_secs(10)))
        .await
        .unwrap()
        .unwrap();
    task.abort();
    let began = Instant::now();
    while ended.lock().unwrap().is_none() && began.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let stopped = *ended.lock().unwrap();
    assert_eq!(stopped, Some(true), "the builder was stopped");
}

#[cfg(unix)]
#[test]
fn a_builder_is_told_it_is_one_and_its_last_line_is_read() {
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "test -n \"$CSR_PARTS_BACKGROUND\" && echo '{\"busy\":false,\"complete\":true}'",
    ]);
    let outcome = run_builder(command, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        outcome,
        Outcome {
            complete: true,
            ..Outcome::default()
        }
    );
}

#[cfg(unix)]
#[test]
fn a_builder_that_fails_or_outlives_the_daemon_is_an_error() {
    let mut fails = Command::new("/bin/sh");
    fails.args(["-c", "exit 3"]);
    assert!(run_builder(fails, &AtomicBool::new(false)).is_err());
    let mut hangs = Command::new("/bin/sh");
    hangs.args(["-c", "exec sleep 60"]);
    let began = Instant::now();
    assert!(run_builder(hangs, &AtomicBool::new(true)).is_err());
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_builder_is_this_program_at_low_priority() {
    let command = builder(Path::new("/d/csr-engine.db")).unwrap();
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let at = args.iter().position(|arg| arg == "--db-path").unwrap();
    assert_eq!(
        args[at + 1..at + 4],
        ["/d/csr-engine.db", "vindex", "parts"]
    );
    assert!(args.windows(2).any(|pair| pair == ["-n", "10"]));
}

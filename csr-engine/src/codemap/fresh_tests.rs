use super::*;
use crate::codemap::query;
use crate::codemap::testutil::{py, write, Fx};
use std::sync::Mutex;

struct Rig {
    fx: Fx,
    _db_dir: tempfile::TempDir,
    db: PathBuf,
    shutdown: Arc<AtomicBool>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            fx: Fx::new(),
            db: dir.path().join("csr-engine.db"),
            _db_dir: dir,
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }
    fn db_path(&self) -> PathBuf {
        self.db.clone()
    }
    fn ctx(&self, opts: LoopOpts) -> Ctx<'_> {
        Ctx::new(
            &self.db,
            &self.fx.home,
            self.shutdown.clone(),
            opts,
            None,
            &quiet,
        )
    }
    fn register(&self, repo: &Path) {
        let storage = Storage::open(&self.db_path()).unwrap();
        let common = repo.join(".git");
        storage
            .with_connection(|c| {
                store::upsert_repo(
                    c,
                    &common.to_string_lossy(),
                    Some(&repo.to_string_lossy()),
                    "cli",
                    true,
                )
            })
            .unwrap();
    }

    fn conn(&self) -> Storage {
        Storage::open(&self.db_path()).unwrap()
    }
    fn hits(&self, name: &str) -> usize {
        self.conn()
            .with_connection(|c| query::query(c, name, 20))
            .unwrap()
            .len()
    }
    fn opts(&self) -> LoopOpts {
        let mut o = LoopOpts::default();
        o.scan.home = Some(self.fx.home.clone());
        o.debounce = Duration::from_millis(150);
        o.max_wait = Duration::from_secs(2);
        o.queue_tick = Duration::from_millis(200);
        o.tick = Duration::from_millis(100);
        o.lock_wait = Duration::from_secs(10);
        o
    }
}

fn quiet(_: &str) {}

fn wait_until(secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    f()
}

#[test]
fn watcher_batch_rescans_an_edited_file_and_ignores_build_output() {
    let rig = Rig::new();
    let repo = rig.fx.init_repo("r");
    write(&repo, "a.py", &py(&["alpha"]));
    rig.fx.commit_all(&repo, "one");
    rig.register(&repo);
    let ctx = rig.ctx(rig.opts());
    let mut p = Poller::new(&ctx).unwrap();
    p.step(Instant::now()).unwrap();
    let mut pump = Pump::new(&ctx).unwrap();
    pump.tick(Instant::now());
    assert_eq!(pump.watched.len(), 1, "the one view root is watched");

    // Build output and dependency trees: never reach a batch.
    for i in 0..50 {
        write(&repo, &format!("target/debug/gen{i}.rs"), "fn gen() {}\n");
        write(
            &repo,
            &format!("node_modules/p/f{i}.js"),
            "function g(){}\n",
        );
    }
    // A real edit.
    write(&repo, "a.py", &py(&["alpha", "gamma_dirty"]));

    // File-event wait (55 s on a long-running build host, 2026-12-06); polls, returns on arrival.
    let ok = wait_until(120, || {
        pump.tick(Instant::now());
        rig.hits("gamma_dirty") == 1
    });
    assert!(ok, "the edited file is rescanned by the watcher batch");
    assert!(pump.flushes >= 1);
    assert_eq!(
        pump.flushed_paths, 1,
        "only a.py reached rescan_paths; target/ and node_modules/ did not"
    );
}

#[test]
fn the_loop_follows_a_dirty_edit_and_a_commit_and_stops_on_shutdown() {
    let rig = Rig::new();
    let repo = rig.fx.init_repo("r");
    write(&repo, "a.py", &py(&["alpha"]));
    rig.fx.commit_all(&repo, "one");
    rig.register(&repo);
    let mut opts = rig.opts();
    opts.poll = Duration::from_secs(1);
    let db = rig.db_path();
    let home = rig.fx.home.clone();
    let shutdown = rig.shutdown.clone();
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = lines.clone();
    let handle = std::thread::spawn(move || {
        run_loop(&db, &home, shutdown, opts, None, move |m| {
            sink.lock().unwrap().push(m.to_string())
        });
    });
    assert!(
        wait_until(20, || rig.hits("alpha") == 1),
        "cold scan on the first pass"
    );
    // The watcher needs a tick to watch a view the cold scan just stored.
    assert!(
        wait_until(20, || lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("watch +"))),
        "the new view's root is watched"
    );
    std::thread::sleep(Duration::from_millis(500));
    // Dirty edit, no commit: the watcher.
    write(&repo, "a.py", &py(&["alpha", "dirty_fn"]));
    // File-event wait (55 s on a long-running build host, 2026-12-06); polls, returns on arrival.
    assert!(wait_until(120, || rig.hits("dirty_fn") == 1), "watcher");
    // Commit a new file: the poll (and the watcher).
    write(&repo, "c.py", &py(&["committed_fn"]));
    rig.fx.commit_all(&repo, "two");
    assert!(wait_until(20, || rig.hits("committed_fn") == 1), "poll");
    let t0 = Instant::now();
    rig.shutdown.store(true, Ordering::SeqCst);
    handle.join().unwrap();
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "stops within a tick or two"
    );
}

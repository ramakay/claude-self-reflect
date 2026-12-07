use super::*;
use std::fs::File;
use std::sync::atomic::AtomicUsize;

#[test]
fn layouts_and_partial_tail_read_only_cold_bytes() {
    let f = tempfile::tempfile().unwrap();
    for page in [4096, 16384] {
        for report in [4096, page] {
            for len in [0, 1, page - 1, page, page + 1, page * 3 + 7] {
                f.set_len(len as u64).unwrap();
                let mut expected = 0;
                let read = io::ranges(&f, len, page, &AtomicBool::new(false), |_, n, flags| {
                    // XNU rounds to the VM page before reporting, even for a one-byte EOF.
                    flags[..n.div_ceil(page) * (page / report)].fill(0);
                    for (i, flag) in flags[..n.div_ceil(report)].iter_mut().enumerate() {
                        *flag = (i % 2) as u8;
                        if *flag == 0 {
                            expected += report.min(n - i * report);
                        }
                    }
                    Ok(())
                })
                .unwrap();
                assert_eq!(
                    read, expected as u64,
                    "page={page} report={report} len={len}"
                );
            }
        }
    }
}

#[test]
fn failed_residency_query_does_no_io() {
    let f = tempfile::tempfile().unwrap();
    let err = io::ranges(&f, 4096, 4096, &AtomicBool::new(false), |_, _, _| {
        Err(std::io::Error::other("residency unavailable"))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "residency unavailable");
}

#[tokio::test]
async fn retirement_and_shrink_during_a_pass() {
    let dir = tempfile::tempdir().unwrap();
    for shrink in [false, true] {
        let path = dir.path().join("chunks-g7.usearch");
        let writer = File::create(&path).unwrap();
        let len = (4 << 20) + 5;
        writer.set_len(len as u64).unwrap();
        let source = Source::loaded(path.clone()).unwrap();
        let (opened, mut inside) = mpsc::unbounded_channel();
        let (resume, resumed) = std::sync::mpsc::sync_channel(1);
        let resumed = std::sync::Mutex::new(resumed);
        let (done, mut completed) = mpsc::unbounded_channel();
        let worker = Worker::with_pass(Duration::from_secs(ACTIVE_FOR), move |files, stop| {
            let file = files[0].open().unwrap();
            let map = io::Mapping::new(&file, len).unwrap();
            let mut offsets = vec![];
            let result = io::ranges(&file, len, 16384, stop, |off, size, flags| {
                offsets.push(off);
                map.resident(off, size, flags)?;
                flags.fill(0); // Exercise cold reads for both OS cache states.
                if off == 0 {
                    opened.send(()).unwrap();
                    resumed
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                }
                Ok(())
            });
            done.send((offsets, result)).unwrap();
        });
        drop(worker.activity.after_bind());
        worker.activity.activate(vec![source]);
        tokio::time::timeout(Duration::from_secs(2), inside.recv())
            .await
            .unwrap()
            .unwrap();
        std::fs::remove_file(path).unwrap();
        if shrink {
            writer.set_len((len - 1) as u64).unwrap();
        }
        resume.send(()).unwrap();
        let (offsets, result) = tokio::time::timeout(Duration::from_secs(2), completed.recv())
            .await
            .unwrap()
            .unwrap();
        worker.finish().await;
        assert_eq!(offsets, [0, 4 << 20]);
        if shrink {
            assert_eq!(
                result.unwrap_err().kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        } else {
            assert_eq!(result.unwrap(), len as u64);
        }
    }
}

#[test]
fn replaced_source_and_symlink_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("reflections-1-2.hnsw.data");
    let retired = dir.path().join("retired");
    File::create(&p).unwrap();
    let source = Source::loaded(p.clone()).unwrap();
    std::fs::rename(&p, &retired).unwrap();
    std::os::unix::fs::symlink(&retired, &p).unwrap();
    assert!(Source::loaded(p.clone()).is_none());
    assert!(source.open().is_err());
    std::fs::remove_file(&p).unwrap();
    File::create(&p).unwrap();
    assert!(source.open().is_err());
}

async fn observe(rx: &mut mpsc::UnboundedReceiver<PathBuf>, expect: bool) -> Option<PathBuf> {
    // Keep fake time fixed while the blocking worker gets a turn.
    let deadline =
        std::time::Instant::now() + Duration::from_millis(if expect { 2000 } else { 30 });
    while std::time::Instant::now() < deadline {
        if let Ok(path) = rx.try_recv() {
            return Some(path);
        }
        tokio::task::yield_now().await;
    }
    None
}

#[tokio::test(start_paused = true)]
async fn activations_survive_contention_and_contacts_share_one_interval() {
    let dir = tempfile::tempdir().unwrap();
    use crate::search::SearchEngine;
    let mut builder = SearchEngine::new(8);
    builder.insert_reflection("fixture".into(), vec![0.1; 384]);
    builder.dump_to_disk(dir.path(), 0, 1).unwrap();
    let fresh = || {
        SearchEngine::load_from_disk(dir.path(), 0, 1)
            .unwrap()
            .unwrap()
    };
    let file = fresh().serving_sources().pop().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let worker = Worker::with_pass(Duration::from_secs(ACTIVE_FOR), move |files, _| {
        tx.send(files[0].path.clone()).unwrap();
    });
    let search = tokio::sync::RwLock::new(crate::search::SearchEngine::new(1));
    let mut locked = search.write().await;
    locked.attach_keepwarm(worker.activity.clone());
    let advance = |s| tokio::time::advance(Duration::from_secs(s));
    advance(3600).await;
    assert!(observe(&mut rx, false).await.is_none());
    // Queue both swaps before bind, while the write guard stays held.
    for _ in 0..2 {
        locked.replace_serving(fresh());
    }
    assert!(observe(&mut rx, false).await.is_none());
    drop(worker.activity.after_bind());
    for _ in 0..2 {
        assert_eq!(observe(&mut rx, true).await.unwrap(), file.path);
    }
    for _ in 0..100 {
        worker.activity.contact();
    }
    tokio::task::yield_now().await;
    advance(59).await;
    tokio::task::yield_now().await;
    assert!(observe(&mut rx, false).await.is_none());
    advance(1).await;
    assert_eq!(observe(&mut rx, true).await.unwrap(), file.path);
    advance(1740).await;
    assert_eq!(observe(&mut rx, true).await.unwrap(), file.path);
    advance(60).await;
    tokio::task::yield_now().await;
    assert!(observe(&mut rx, false).await.is_none(), "expired at 1860 s");
    worker.activity.contact();
    assert_eq!(observe(&mut rx, true).await.unwrap(), file.path);
    advance(3600).await;
    assert!(
        observe(&mut rx, false).await.is_none(),
        "late timer after suspension"
    );
    drop(locked);
    let stopped = Instant::now();
    worker.finish().await;
    assert_eq!(
        stopped.elapsed(),
        Duration::ZERO,
        "idle shutdown waited for a timer"
    );
}

#[tokio::test]
async fn shutdown_interrupts_a_pass_between_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    File::create(&path).unwrap().set_len(12 << 20).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let chunks = Arc::new(AtomicUsize::new(0));
    let observed = chunks.clone();
    let worker = Worker::with_pass(Duration::from_secs(ACTIVE_FOR), move |files, stop| {
        let file = files[0].open().unwrap();
        io::ranges(&file, 12 << 20, 4096, stop, |off, _, flags| {
            observed.fetch_add(1, Ordering::Relaxed);
            flags.fill(0);
            if off == 0 {
                tx.send(()).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while !stop.load(Ordering::Acquire) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "shutdown did not reach the pass"
                    );
                    std::thread::yield_now();
                }
            }
            Ok(())
        })
        .unwrap();
    });
    drop(worker.activity.after_bind());
    worker
        .activity
        .activate(vec![Source::loaded(path).unwrap()]);
    rx.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), worker.finish())
        .await
        .unwrap();
    assert_eq!(chunks.load(Ordering::Relaxed), 1);
}

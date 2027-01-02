use super::*;
use std::fs::File;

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

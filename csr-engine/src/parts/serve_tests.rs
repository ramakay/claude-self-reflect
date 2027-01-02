use std::sync::atomic::AtomicUsize;

use super::super::models::stand_ins::{WordCount, WordVectors};
use super::*;

/// Short enough for a socket path.
fn home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("ps")
        .tempdir_in("/tmp")
        .unwrap()
}

static LOADS: AtomicUsize = AtomicUsize::new(0);
static LET_GO: AtomicUsize = AtomicUsize::new(0);

fn stand_ins(_: &PartSettings) -> Result<Loaded> {
    LOADS.fetch_add(1, Ordering::SeqCst);
    Ok(Loaded {
        embedder: Arc::new(WordVectors),
        first: None,
        reranker: Some(Arc::new(WordCount)),
        ranker: "stand-in".to_owned(),
    })
}

fn release(_: Duration) -> bool {
    LET_GO.fetch_add(1, Ordering::SeqCst);
    true
}

const STAND_INS: Source = Source {
    ready: |_| true,
    loaded: stand_ins,
    release,
};

async fn listening(data_dir: &Path) -> PathBuf {
    let socket = socket_path(data_dir);
    for _ in 0..300 {
        if UnixStream::connect(&socket).is_ok() {
            return socket;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nobody listens at {}", socket.display());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_gets_vectors_and_scores_and_the_models_go_at_the_end() {
    let dir = home();
    let shutdown = Arc::new(AtomicBool::new(false));
    let server = serve(dir.path().into(), Arc::clone(&shutdown), true, STAND_INS);
    let socket = listening(dir.path()).await;
    let data_dir = dir.path().to_path_buf();
    let mine = socket.clone();
    tokio::task::spawn_blocking(move || {
        let loads = LOADS.load(Ordering::SeqCst);
        let held = behind(&data_dir, &PartSettings::default()).unwrap();
        // The hello loads nothing.
        assert_eq!(LOADS.load(Ordering::SeqCst), loads);
        let question = ["the latch side of the door"];
        assert_eq!(
            held.embedder.questions(&question).unwrap(),
            WordVectors.questions(&question).unwrap()
        );
        let texts = ["a latch", "a door latch", "nothing"];
        let reranker = held.reranker.unwrap();
        assert_eq!(
            reranker.score(question[0], &texts).unwrap(),
            WordCount.score(question[0], &texts).unwrap()
        );
        // A caller that sends rubbish harms nobody else.
        let mut stream = UnixStream::connect(&mine).unwrap();
        stream.write_all(&[0, 0, 0, 3, b'{', b'x', b'}']).unwrap();
        drop(stream);
        let huge = u32::MAX.to_be_bytes();
        UnixStream::connect(&mine)
            .unwrap()
            .write_all(&huge)
            .unwrap();
        assert!(held.embedder.questions(&question).is_ok());
        assert!(held.embedder.passages(&question).is_err());
    })
    .await
    .unwrap();
    let let_go = LET_GO.load(Ordering::SeqCst);
    shutdown.store(true, Ordering::SeqCst);
    server.await.unwrap();
    assert!(LET_GO.load(Ordering::SeqCst) > let_go);
}

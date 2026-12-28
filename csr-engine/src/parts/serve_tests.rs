use std::sync::atomic::AtomicUsize;
use std::time::Instant;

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

const NOT_HERE: Source = Source {
    ready: |_| false,
    loaded: |_| bail!("a model was loaded without its files"),
    release: |_| false,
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

#[test]
fn no_daemon_is_told_at_once_and_said_in_the_reply() {
    let dir = home();
    let began = Instant::now();
    for _ in 0..2 {
        let why = behind(dir.path(), &PartSettings::default()).err();
        assert_eq!(why, Some(Some(NO_ANSWER)));
    }
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_daemon_that_never_answers_costs_under_a_second() {
    let dir = home();
    let socket = socket_path(dir.path());
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let _deaf = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let began = Instant::now();
    let why = behind(dir.path(), &PartSettings::default()).err();
    assert_eq!(why, Some(Some(NO_ANSWER)));
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "{:?}",
        began.elapsed()
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_daemon_without_model_files_says_so_and_loads_nothing() {
    let dir = home();
    let shutdown = Arc::new(AtomicBool::new(false));
    let server = serve(dir.path().into(), Arc::clone(&shutdown), true, NOT_HERE);
    listening(dir.path()).await;
    let data_dir = dir.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let settings = PartSettings::default();
        let first = behind(&data_dir, &settings).err();
        let then = behind(&data_dir, &settings).err();
        // Said once in the life of a server process, which other tests share.
        assert!(matches!(first, Some(None | Some(NO_MODELS))), "{first:?}");
        assert_eq!(then, Some(None));
    })
    .await
    .unwrap();
    shutdown.store(true, Ordering::SeqCst);
    server.await.unwrap();
}

#[tokio::test]
async fn with_message_parts_off_there_is_no_socket() {
    let dir = home();
    let shutdown = Arc::new(AtomicBool::new(false));
    serve(dir.path().into(), shutdown, false, NOT_HERE)
        .await
        .unwrap();
    assert!(!socket_path(dir.path()).exists());
}

#[test]
fn messages_survive_the_trip() {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    let ask = Ask::Scores {
        question: "为什么 \"why\"".to_owned(),
        texts: vec!["a\nb".to_owned(), String::new()],
        first: true,
    };
    write_frame(&mut a, &ask).unwrap();
    let back: Ask = read_frame(&mut b).unwrap();
    assert_eq!(format!("{ask:?}"), format!("{back:?}"));
    write_frame(&mut b, &Answer::Scores(vec![1.5, -0.25])).unwrap();
    let Answer::Scores(scores) = read_frame(&mut a).unwrap() else {
        panic!("not scores");
    };
    assert_eq!(scores, [1.5, -0.25]);
}

use std::cell::Cell;
use std::sync::Mutex;

use super::super::build::tests::Rig;
use super::super::models::stand_ins::WordVectors;
use super::*;
use crate::provenance::Speaker;

const NO_WAIT: [Duration; 2] = [Duration::ZERO, Duration::ZERO];

fn settings() -> PartSettings {
    PartSettings {
        embedder: "bge-small-en-v1.5".to_owned(),
        ..PartSettings::default()
    }
}

fn words(_: &PartSettings) -> Result<Box<dyn Embedder>> {
    Ok(Box::new(WordVectors))
}

fn here(_: &PartSettings) -> Result<()> {
    Ok(())
}

fn mains() -> bool {
    false
}

fn battery() -> bool {
    true
}

const PLENTY: Models<'static> = Models {
    fetch: &here,
    embedder: &words,
    on_battery: &mains,
};

fn go(rig: &Rig, models: &Models<'_>) -> Result<Outcome> {
    pass(
        &rig.storage,
        rig.dir.path(),
        &settings(),
        models,
        &AtomicBool::new(false),
        &NO_WAIT,
    )
}

const DONE: Outcome = Outcome {
    busy: false,
    complete: true,
    waiting_for_power: false,
    sources_wait: false,
    disk_mb: 0,
};

fn texts(rig: &Rig) -> Vec<String> {
    let store = rig.store();
    let pieces = store.next_waiting(0, 10_000).unwrap();
    pieces.iter().map(|p| p.text().to_owned()).collect()
}

/// The texts of the pieces that have their vector.
fn embedded(rig: &Rig) -> Vec<String> {
    let store = rig.store();
    let heads = store.vectors.heads().unwrap();
    let pieces = store.next_waiting(0, 10_000).unwrap();
    pieces
        .iter()
        .filter(|piece| heads.get(piece.id).is_some_and(|head| head.is_embedded()))
        .map(|piece| piece.text().to_owned())
        .collect()
}

fn state_of(rig: &Rig) -> String {
    state(rig.dir.path()).unwrap()["state"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Keeps the order in which it was asked for vectors.
struct Recording(Arc<Mutex<Vec<String>>>);

impl Embedder for Recording {
    fn passages(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.0
            .lock()
            .unwrap()
            .extend(texts.iter().map(|text| (*text).to_owned()));
        WordVectors.passages(texts)
    }

    fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        WordVectors.questions(texts)
    }
}

/// A conversation whose newest chunk is of day `day`.
fn talk(rig: &Rig, conversation: &str, day: u32, said: &str) {
    rig.transcript(conversation, "doors", &[said]);
    rig.chunk(
        conversation,
        "doors",
        &format!("2026-10-{day:02}T00:00:00Z"),
        1,
        Speaker::User,
        said,
    );
}

#[test]
fn every_word_is_in_before_the_first_vector_and_vectors_go_newest_first() {
    let rig = Rig::new();
    // Stored in another order than their days.
    talk(&rig, "middle", 5, "sand the middle door");
    talk(&rig, "newest", 9, "sand the newest door");
    talk(&rig, "oldest", 2, "sand the oldest door");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let watching = |_: &PartSettings| -> Result<Box<dyn Embedder>> {
        let store = rig.store();
        assert!(store.words_complete().unwrap(), "words first");
        assert_eq!(store.counts().unwrap()["conversations"], 3);
        assert!(rig.serves(&settings()), "the search answers on the words");
        Ok(Box::new(Recording(Arc::clone(&asked))))
    };
    let models = Models {
        embedder: &watching,
        ..PLENTY
    };
    assert_eq!(go(&rig, &models).unwrap(), DONE);
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "sand the newest door",
            "sand the middle door",
            "sand the oldest door"
        ]
    );
}

#[test]
fn a_first_build_on_battery_makes_words_and_no_vectors() {
    let rig = Rig::new();
    talk(&rig, "a", 2, "sand the latch side");
    let never = |_: &PartSettings| -> Result<Box<dyn Embedder>> {
        panic!("a model was loaded on battery with nothing new")
    };
    let waiting = Outcome {
        waiting_for_power: true,
        ..Outcome::default()
    };
    let unplugged = Models {
        embedder: &never,
        on_battery: &battery,
        ..PLENTY
    };
    assert_eq!(go(&rig, &unplugged).unwrap(), waiting);
    assert!(rig.serves(&settings()), "the words answer");
    assert!(embedded(&rig).is_empty());
    assert_eq!(state_of(&rig), "waiting for power");
    let detail = state(rig.dir.path()).unwrap()["detail"].to_string();
    assert!(detail.contains("vectors 0 of 1"), "{detail}");

    // A session that is new gets its words and its vectors all the same.
    talk(&rig, "b", 3, "paint the new door");
    let unplugged = Models {
        on_battery: &battery,
        ..PLENTY
    };
    assert_eq!(go(&rig, &unplugged).unwrap(), waiting);
    assert_eq!(texts(&rig).len(), 2);
    assert_eq!(embedded(&rig), ["paint the new door"]);

    // Plugged in again the build goes to its end.
    assert_eq!(go(&rig, &PLENTY).unwrap(), DONE);
    assert_eq!(embedded(&rig).len(), 2);
    assert!(!folder(rig.dir.path()).join(BACKLOG).exists());
}

#[test]
fn a_finished_index_follows_new_sessions_on_battery() {
    let rig = Rig::new();
    talk(&rig, "a", 2, "sand the latch side");
    assert_eq!(go(&rig, &PLENTY).unwrap(), DONE);
    talk(&rig, "b", 3, "paint the new door");
    let unplugged = Models {
        on_battery: &battery,
        ..PLENTY
    };
    assert_eq!(go(&rig, &unplugged).unwrap(), DONE);
    assert_eq!(embedded(&rig).len(), 2);
}

/// A first build starts again for sessions that were filed, as for new ones.
#[test]
fn filed_sessions_count_as_a_store_that_moved_on() {
    let rig = Rig::new();
    talk(&rig, "a", 2, "sand the latch side");
    let seen = newest_import(&rig.storage);
    assert_eq!(newest_import(&rig.storage), seen);
    rig.storage
        .set_meta("sessions_filed_at", "2026-10-02T00:05:00Z")
        .unwrap();
    assert_ne!(newest_import(&rig.storage), seen);
}

#[test]
fn a_pass_fills_the_index_and_says_it_is_idle() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["sand the latch side", "planed it"]);
    let fetched = Cell::new(0);
    let fetch = |_: &PartSettings| {
        fetched.set(fetched.get() + 1);
        Ok(())
    };
    let models = Models {
        fetch: &fetch,
        ..PLENTY
    };
    assert_eq!(go(&rig, &models).unwrap(), DONE);
    assert!(fetched.get() >= 1);
    assert_eq!(texts(&rig).len(), 2);
    assert_eq!(state_of(&rig), "idle");
}

#[test]
fn a_machine_that_is_offline_keeps_the_words_and_is_not_finished() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["sand the latch side", "planed it"]);
    let tries = Cell::new(0);
    let offline = |_: &PartSettings| {
        tries.set(tries.get() + 1);
        anyhow::bail!("no network")
    };
    let never = |_: &PartSettings| -> Result<Box<dyn Embedder>> {
        panic!("a model was loaded without its files")
    };
    let models = Models {
        fetch: &offline,
        embedder: &never,
        ..PLENTY
    };
    assert!(go(&rig, &models).is_err());
    assert_eq!(tries.get(), 1 + NO_WAIT.len());
    assert_eq!(state_of(&rig), "download failed");
    assert!(!finished(rig.dir.path()));
    assert_eq!(texts(&rig).len(), 2);

    // The network is back: the same pass goes on from there.
    assert!(go(&rig, &PLENTY).unwrap().complete);
    assert!(finished(rig.dir.path()));
}

#[test]
fn a_download_that_fails_once_is_tried_again() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["sand the latch side", "planed it"]);
    let tries = Cell::new(0);
    let flaky = |_: &PartSettings| {
        tries.set(tries.get() + 1);
        anyhow::ensure!(tries.get() > 1, "cut off");
        Ok(())
    };
    let models = Models {
        fetch: &flaky,
        ..PLENTY
    };
    assert!(go(&rig, &models).unwrap().complete);
}

#[test]
fn a_session_that_changes_during_a_build_is_in_the_next_pass() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["sand the latch side", "planed it"]);
    // While the first pass holds the lock the session grows, and a second
    // builder finds it taken.
    let meanwhile = |_: &PartSettings| -> Result<Box<dyn Embedder>> {
        rig.transcript(
            "a",
            "doors",
            &["sand the latch side", "planed it", "now paint it"],
        );
        assert!(go(&rig, &PLENTY).unwrap().busy);
        Ok(Box::new(WordVectors))
    };
    let models = Models {
        embedder: &meanwhile,
        ..PLENTY
    };
    // `Rig::transcript` writes its chunk again, so only the file differs.
    assert!(go(&rig, &models).unwrap().complete);
    assert!(!texts(&rig).iter().any(|t| t.contains("paint")));
    assert!(go(&rig, &PLENTY).unwrap().complete);
    assert!(texts(&rig).iter().any(|t| t.contains("paint")));
}

#[test]
fn an_index_of_an_older_stamp_is_built_again() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["sand the latch side", "planed it"]);
    assert!(go(&rig, &PLENTY).unwrap().complete);
    assert!(finished(rig.dir.path()));
    // As an engine with another format would have left it, finished.
    let db = rusqlite::Connection::open(folder(rig.dir.path()).join("parts.db")).unwrap();
    db.execute(
        "UPDATE meta SET value = replace(value, 'format ', 'format 0') WHERE key = 'stamp'",
        [],
    )
    .unwrap();
    drop(db);
    assert!(!finished(rig.dir.path()), "the old search answers");
    assert!(go(&rig, &PLENTY).unwrap().complete);
    assert!(finished(rig.dir.path()));
    assert_eq!(texts(&rig).len(), 2);
}

/// What p3 and p4 left: the same index stamp, and sources stamped without the
/// extractor's number. Every source is read again; a part whose words did not
/// change keeps its piece and its vector, and the index goes on serving.
#[test]
fn a_store_of_an_earlier_build_is_updated_not_emptied() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["sand the latch side", "planed it"]);
    assert!(go(&rig, &PLENTY).unwrap().complete);
    let ids = |rig: &Rig| -> Vec<i64> {
        let pieces = rig.store().next_waiting(0, 10_000).unwrap();
        pieces.iter().map(|piece| piece.id).collect()
    };
    let before = ids(&rig);
    let db = rusqlite::Connection::open(folder(rig.dir.path()).join("parts.db")).unwrap();
    let changed = db
        .execute(
            "UPDATE sources SET stamp = substr(stamp, instr(stamp, ':') + 1)",
            [],
        )
        .unwrap();
    drop(db);
    assert_eq!(changed, 1);
    assert!(finished(rig.dir.path()), "it answers meanwhile");
    let never = |_: &PartSettings| -> Result<Box<dyn Embedder>> {
        panic!("an unchanged part was embedded again")
    };
    let models = Models {
        embedder: &never,
        ..PLENTY
    };
    assert!(go(&rig, &models).unwrap().complete);
    assert_eq!(ids(&rig), before);
}

/// The next rest is made from this number, so it has to move with the disk. On
/// Linux a temporary folder can be in memory, where nothing is counted.
#[cfg(target_os = "macos")]
#[test]
fn a_builder_knows_what_it_wrote() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let before = disk_mb();
    let mut file = std::fs::File::create(dir.path().join("a")).unwrap();
    file.write_all(&vec![7; 40_000_000]).unwrap();
    file.sync_all().unwrap();
    assert!(disk_mb() >= before + 39, "{before} to {}", disk_mb());
}

#[test]
fn a_builder_that_is_gone_reads_as_stopped() {
    let rig = Rig::new();
    assert!(state(rig.dir.path()).is_none());
    note(rig.dir.path(), "building", "read 3 of 9 conversations");
    assert_eq!(state_of(&rig), "building");
    let file = folder(rig.dir.path()).join(STATE);
    let gone = std::fs::read_to_string(&file)
        .unwrap()
        .replace(&format!("\"pid\":{}", std::process::id()), "\"pid\":0");
    std::fs::write(&file, gone).unwrap();
    assert!(state_of(&rig).starts_with("stopped"));
}

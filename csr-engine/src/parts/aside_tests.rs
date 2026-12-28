//! An index built again for other settings, seen from outside: which files stand
//! in its folder afterwards, and what is in them.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use serde_json::json;

use super::build::tests::Rig;
use super::build::{self, Pace, Report};
use super::mirrored::tests::{mirrored, row};
use super::models::stand_ins::WordVectors;
use super::models::Embedder;
use super::store::{folder, PartStore};
use super::{language, PartSettings};

const ENGLISH: &str = "bge-small-en-v1.5";
const FIRST: &str = "parts-kept.db";
const SECOND: &str = "parts-kept-2.db";

fn cut(piece_chars: usize) -> PartSettings {
    PartSettings {
        piece_chars,
        overlap_chars: 30,
        embedder: ENGLISH.to_owned(),
        ..PartSettings::default()
    }
}
fn run(rig: &Rig, settings: &PartSettings, stop: bool) -> Result<Option<Report>> {
    let stop = AtomicBool::new(stop);
    let pace = Pace {
        rest: 0.0,
        stop: &stop,
        say: &|_| {},
    };
    let words = |_: &PartSettings| Ok(Box::new(WordVectors) as Box<dyn Embedder>);
    build::run(&rig.storage, rig.dir.path(), settings, &words, &pace)
}
fn dir(rig: &Rig) -> PathBuf {
    folder(rig.dir.path())
}
/// Every index in the folder but the one in use.
fn kept(rig: &Rig) -> Vec<String> {
    let files = std::fs::read_dir(dir(rig)).unwrap();
    let mut names: Vec<String> = files
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("parts-"))
        .collect();
    names.sort();
    names
}
/// The part rows of an index file, whole: conversation, place, kind, role,
/// turn, time and text.
fn rows(file: &Path) -> Vec<String> {
    let copy = tempfile::tempdir().unwrap();
    std::fs::copy(file, copy.path().join("parts.db")).unwrap();
    let wal = file.with_extension("db-wal");
    if wal.exists() {
        std::fs::copy(wal, copy.path().join("parts.db-wal")).unwrap();
    }
    super::vectors::VectorFile::open(copy.path(), true).unwrap();
    let store = PartStore::open_read(copy.path()).unwrap().unwrap();
    let names: std::collections::HashMap<i64, String> = store
        .conversations()
        .unwrap()
        .into_iter()
        .map(|(number, id, project)| (number, format!("{id} {project}")))
        .collect();
    let pieces = store.next_waiting(0, 100_000).unwrap();
    let mut out: Vec<String> = pieces
        .iter()
        .map(|p| {
            let b = &p.body;
            let (kind, role, turn) = (b.kind as u8, b.role as u8, b.turn as u8);
            format!(
                "{} {}.{} {kind}{role}{turn} {} {}..{} {}",
                names[&b.conv], b.seq, b.block, b.at, p.start, p.stop, b.text
            )
        })
        .collect();
    out.sort();
    out
}
fn stamp(rig: &Rig) -> String {
    rig.store().meta("stamp").unwrap().unwrap()
}
#[cfg(unix)]
fn number_of(file: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(file).unwrap().ino()
}

/// Two sessions in the index; the transcript of the first is gone since.
fn one_gone() -> Rig {
    let rig = Rig::new();
    let path = rig.transcript(
        "a",
        "doors",
        &["the walnut door sticks", "plane the latch side"],
    );
    rig.transcript("b", "locks", &["the lock is stiff", "oil it"]);
    assert!(run(&rig, &cut(1200), false).unwrap().unwrap().complete);
    std::fs::remove_file(path).unwrap();
    rig
}

#[test]
fn what_only_the_old_index_holds_is_kept_when_the_settings_change() {
    let rig = one_gone();
    let before = rows(&dir(&rig).join("parts.db"));
    assert!(before
        .iter()
        .any(|row| row.contains("plane the latch side")));
    assert!(run(&rig, &cut(300), false).unwrap().unwrap().complete);
    // Every row is in the new index as it was, and the old file is gone.
    assert_eq!(kept(&rig), [""; 0]);
    assert!(rig.serves(&cut(300)));
    assert_eq!(rows(&dir(&rig).join("parts.db")), before);
    // The next pass leaves it alone, and so does the next change.
    assert_eq!(run(&rig, &cut(300), false).unwrap().unwrap().read, 0);
    run(&rig, &cut(400), false).unwrap();
    assert_eq!(rows(&dir(&rig).join("parts.db")), before);
    assert_eq!(kept(&rig), [""; 0]);
}

/// Long rows are cut anew: text, role, turn, time and order stay.
#[test]
fn rows_that_come_over_are_cut_as_the_new_settings_say() {
    let rig = Rig::new();
    let long = "a sentence about the walnut door. ".repeat(60);
    // Said twice in a row by the same person: both were stored, both stay.
    let path = rig.transcript("a", "doors", &["plane it", &long, "plane it"]);
    run(&rig, &cut(1200), false).unwrap();
    let whole = |rows: Vec<String>| -> std::collections::BTreeSet<String> {
        rows.into_iter()
            .map(|row| {
                let (place, text) = row.split_once("..").unwrap();
                let place = place.rsplit_once(' ').unwrap().0;
                format!("{place} {}", text.split_once(' ').unwrap().1)
            })
            .collect()
    };
    let before = rows(&dir(&rig).join("parts.db"));
    // What a build from the transcript gives with the new cut.
    let other = PartSettings {
        overlap_chars: 60,
        ..cut(300)
    };
    std::fs::rename(dir(&rig), rig.dir.path().join("first")).unwrap();
    run(&rig, &other, false).unwrap();
    let fresh = rows(&dir(&rig).join("parts.db"));
    std::fs::remove_dir_all(dir(&rig)).unwrap();
    std::fs::rename(rig.dir.path().join("first"), dir(&rig)).unwrap();
    std::fs::remove_file(path).unwrap();
    run(&rig, &other, false).unwrap();
    let after = rows(&dir(&rig).join("parts.db"));
    assert_eq!(after, fresh, "the same pieces as from the transcript");
    assert!(after.len() > before.len());
    assert_eq!(whole(after), whole(before));
}

/// The index as it is, set aside for the sessions of `list`, in a file outside
/// the folder; the folder is empty then.
fn set_aside(rig: &Rig, list: &str) -> PathBuf {
    let old = rig.dir.path().join(format!("old-{list}.db"));
    let db = rusqlite::Connection::open(dir(rig).join("parts.db")).unwrap();
    db.execute(
        "INSERT INTO meta(key, value) VALUES('stamp', 'format 1, set aside'), ('only_here', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [list],
    )
    .unwrap();
    db.execute("VACUUM INTO ?1", [old.to_str().unwrap()])
        .unwrap();
    drop(db);
    std::fs::remove_dir_all(dir(rig)).unwrap();
    std::fs::create_dir(dir(rig)).unwrap();
    old
}
fn put(rig: &Rig, old: &Path, name: &str) {
    std::fs::rename(old, dir(rig).join(name)).unwrap();
}
fn now(rig: &Rig) -> Vec<String> {
    rows(&dir(rig).join("parts.db"))
}
fn says(rows: &[String], text: &str) -> bool {
    rows.iter().any(|row| row.contains(text))
}

/// An index that was set aside before comes over at the next pass, although the
/// settings are the same and the new index has the session from its chunks.
#[test]
fn an_index_set_aside_before_comes_over() {
    let rig = one_gone();
    let before = now(&rig);
    let old = set_aside(&rig, "[\"a\"]");
    run(&rig, &cut(300), false).unwrap();
    assert_ne!(now(&rig), before);
    put(&rig, &old, SECOND);
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(now(&rig), before);
    assert_eq!(kept(&rig), [""; 0]);
}

/// Its list was made when the second transcript was still there.
#[test]
fn a_transcript_that_goes_after_the_list_was_made_comes_over_too() {
    let rig = one_gone();
    let before = now(&rig);
    let old = set_aside(&rig, "[\"a\"]");
    put(&rig, &old, FIRST);
    std::fs::remove_file(rig.dir.path().join("b.jsonl")).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(now(&rig), before);
    assert_eq!(kept(&rig), [""; 0]);
}

#[test]
fn a_session_that_came_back_is_read_from_its_transcript() {
    let rig = Rig::new();
    let path = rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    run(&rig, &cut(1200), false).unwrap();
    let whole = std::fs::read_to_string(&path).unwrap();
    let first = whole.lines().next().unwrap();
    let old = set_aside(&rig, "[\"a\"]");
    put(&rig, &old, FIRST);
    // Back with less than the old index has: that one is still needed.
    std::fs::write(&path, format!("{first}\n")).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert!(!says(&now(&rig), "plane it"), "the transcript comes first");
    assert_eq!(kept(&rig), [FIRST]);
    assert!(says(&rows(&dir(&rig).join(FIRST)), "plane it"));
    // Back whole, and it went on.
    let more = first.replace("the walnut door sticks", "it closes now");
    std::fs::write(&path, format!("{whole}{more}\n")).unwrap();
    run(&rig, &cut(300), false).unwrap();
    for text in ["the walnut door sticks", "plane it", "it closes now"] {
        assert!(says(&now(&rig), text), "{text}");
    }
    assert_eq!(kept(&rig), [""; 0]);
}

#[test]
fn a_session_deleted_after_its_index_was_set_aside_does_not_come_back() {
    let rig = one_gone();
    let old = set_aside(&rig, "[\"a\"]");
    put(&rig, &old, FIRST);
    rig.storage.delete_chunks_for_conversation("a").unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert!(!says(&now(&rig), "walnut"));
    assert!(says(&now(&rig), "the lock is stiff"));
    assert_eq!(kept(&rig), [""; 0]);
}

#[test]
fn two_old_indexes_come_over_and_neither_writes_over_the_other() {
    let rig = Rig::new();
    let mut paths = Vec::new();
    let mut index = |id: &str, said: &str| {
        let path = rig.transcript(id, "doors", &["the door sticks", said]);
        run(&rig, &cut(1200), false).unwrap();
        paths.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
        std::fs::remove_file(path).unwrap();
        set_aside(&rig, &format!("[\"{id}\"]"))
    };
    let (a, b) = (index("a", "plane it"), index("b", "oil it"));
    put(&rig, &a, FIRST);
    put(&rig, &b, SECOND);
    run(&rig, &cut(300), false).unwrap();
    assert!(says(&now(&rig), "plane it") && says(&now(&rig), "oil it"));
    assert_eq!(kept(&rig), [""; 0]);

    // The same session twice: once shorter, once as it went on, once otherwise.
    let (path, text) = &paths[0];
    let as_read = |text: &str, name: &str| {
        std::fs::remove_dir_all(dir(&rig)).unwrap();
        std::fs::write(path, text).unwrap();
        run(&rig, &cut(1200), false).unwrap();
        std::fs::remove_file(path).unwrap();
        let old = set_aside(&rig, "[\"a\"]");
        std::fs::rename(old, rig.dir.path().join(name)).unwrap();
        rig.dir.path().join(name)
    };
    let last = text.lines().last().unwrap();
    let more = format!("{text}{}\n", last.replace("plane it", "it closes now"));
    let other = text.replace("plane it", "hang it anew");
    for names in [[FIRST, SECOND], [SECOND, FIRST]] {
        let olds = [as_read(text, "short"), as_read(&more, "long")];
        for (old, name) in olds.iter().zip(names) {
            put(&rig, old, name);
        }
        run(&rig, &cut(300), false).unwrap();
        assert!(says(&now(&rig), "it closes now"), "{names:?}");
        assert_eq!(kept(&rig), [""; 0]);
    }
    let olds = [as_read(text, "one"), as_read(&other, "two")];
    for (old, name) in olds.iter().zip([FIRST, SECOND]) {
        put(&rig, old, name);
    }
    for _ in 0..2 {
        run(&rig, &cut(300), false).unwrap();
        assert!(says(&now(&rig), "plane it"));
        assert_eq!(kept(&rig), [SECOND], "it alone has the other answer");
        assert!(says(&rows(&dir(&rig).join(SECOND)), "hang it anew"));
    }
}

/// A search that began before the rows came over reads on; until it ends the
/// new rows are not all in the file itself, and the old index stays.
#[test]
fn a_search_that_reads_meanwhile_keeps_the_old_index_for_a_pass() {
    let rig = one_gone();
    let before = now(&rig);
    let old = set_aside(&rig, "[\"a\"]");
    run(&rig, &cut(300), false).unwrap();
    let reader = rig.store();
    let seen = reader.next_waiting(0, 100).unwrap().len();
    put(&rig, &old, FIRST);
    assert!(run(&rig, &cut(300), false).unwrap().unwrap().complete);
    assert_eq!(kept(&rig), [FIRST]);
    assert_eq!(reader.next_waiting(0, 100).unwrap().len(), seen);
    drop(reader);
    assert_eq!(now(&rig), before);
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(kept(&rig), [""; 0]);
    assert_eq!(now(&rig), before);
}

#[test]
fn an_old_index_that_cannot_be_read_holds_up_no_pass() {
    let rig = one_gone();
    let old = set_aside(&rig, "[\"a\"]");
    let db = rusqlite::Connection::open(&old).unwrap();
    db.execute("DROP TABLE convs", []).unwrap();
    drop(db);
    put(&rig, &old, FIRST);
    assert!(run(&rig, &cut(300), false).unwrap().unwrap().complete);
    assert!(says(&now(&rig), "the lock is stiff"));
    assert_eq!(kept(&rig), [FIRST]);
}

#[test]
fn with_nothing_to_keep_the_old_index_goes_and_the_new_one_is_as_if_first_built() {
    let rig = Rig::new();
    let long = "a sentence about the walnut door. ".repeat(60);
    rig.transcript("a", "doors", &[&long, "plane it"]);
    rig.transcript("b", "locks", &["the lock is stiff", "oil it"]);
    run(&rig, &cut(1200), false).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(kept(&rig), [""; 0]);
    let again = rows(&dir(&rig).join("parts.db"));
    std::fs::remove_dir_all(dir(&rig)).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(rows(&dir(&rig).join("parts.db")), again);
}

#[test]
fn an_index_kept_before_is_never_written_over() {
    let rig = one_gone();
    let before = rows(&dir(&rig).join("parts.db"));
    // One that this version cannot read has the first name.
    std::fs::write(dir(&rig).join(FIRST), b"rows of another form").unwrap();
    std::fs::remove_file(rig.dir.path().join("b.jsonl")).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(kept(&rig), [FIRST]);
    let first = std::fs::read(dir(&rig).join(FIRST)).unwrap();
    assert_eq!(first, b"rows of another form");
    assert_eq!(rows(&dir(&rig).join("parts.db")), before);
}

#[test]
fn a_session_the_mirror_has_whole_is_read_from_there_and_nothing_is_kept() {
    let rig = Rig::new();
    let talk = [
        row(
            "user",
            0,
            json!([{"type": "text", "text": "sand the latch side"}]),
        ),
        row(
            "assistant",
            1,
            json!([{"type": "text", "text": "it is sanded"}]),
        ),
    ];
    let (path, copy) = mirrored(&rig, "talk", &talk);
    run(&rig, &cut(1200), false).unwrap();
    let before = rows(&dir(&rig).join("parts.db"));
    std::fs::remove_file(path).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(kept(&rig), [""; 0]);
    let texts = |rows: &[String]| rows.iter().filter(|r| r.contains("sanded")).count();
    assert_eq!(texts(&rows(&dir(&rig).join("parts.db"))), texts(&before));
    // Without the mirror it is the index that has it.
    let before = rows(&dir(&rig).join("parts.db"));
    std::fs::remove_file(copy).unwrap();
    run(&rig, &cut(400), false).unwrap();
    assert_eq!(rows(&dir(&rig).join("parts.db")), before);
}

/// An agy session's own file is a database no pass reads, so it is no copy: when
/// the mirror is purged the index alone has the session.
#[test]
fn an_agy_session_whose_mirror_is_purged_comes_over() {
    let rig = Rig::new();
    let (home, at) = (rig.dir.path(), "2026-10-01T08:00:00Z");
    let who = crate::provenance::Speaker::User;
    rig.chunk("agy:talk", "doors", at, 0, who, "a chunk of the talk");
    let original = home.join("talk.db");
    std::fs::write(&original, "a database").unwrap();
    rig.storage
        .upsert_import_state_explicit(&original.to_string_lossy(), "agy:talk", 1, "m")
        .unwrap();
    let copy = super::mirrored::mirror_file(home, "agy:talk", None).unwrap();
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    let said = json!([{"type": "text", "text": "sand the latch side"}]);
    let line = format!("{}\n", row("user", 0, said));
    let packed = zstd::stream::encode_all(line.as_bytes(), 3).unwrap();
    std::fs::write(&copy, packed).unwrap();
    run(&rig, &cut(1200), false).unwrap();
    let before = now(&rig);
    assert!(says(&before, "sand the latch side"));
    std::fs::remove_file(copy).unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(now(&rig), before);
    assert_eq!(kept(&rig), [""; 0]);
}

#[test]
fn a_session_that_left_the_main_database_is_no_reason_to_keep() {
    let rig = one_gone();
    rig.storage.delete_chunks_for_conversation("a").unwrap();
    run(&rig, &cut(300), false).unwrap();
    assert_eq!(kept(&rig), [""; 0]);
}

#[test]
fn a_stop_or_a_reader_in_the_middle_loses_nothing() {
    let rig = one_gone();
    let before = rows(&dir(&rig).join("parts.db"));
    // Told to stop: nothing was touched.
    run(&rig, &cut(300), true).unwrap();
    assert_eq!(
        (kept(&rig).len(), stamp(&rig)),
        (0, cut(1200).index_stamp("1"))
    );
    // A search that reads it now: the pass gives up, and the next one goes on.
    let reader = rig.store();
    assert_eq!(reader.conversations().unwrap().len(), 2);
    assert!(run(&rig, &cut(300), false).is_err());
    assert_eq!(reader.conversations().unwrap().len(), 2);
    drop(reader);
    assert!(!rig.serves(&cut(1200)), "it is no index to ask any more");
    assert_eq!(rows(&dir(&rig).join("parts.db")), before);
    // A crash after the vectors went and before the new name was given.
    for name in ["heads.bin", "vectors.bin"] {
        std::fs::remove_file(dir(&rig).join(name)).unwrap();
        std::fs::File::create(dir(&rig).join(name)).unwrap();
    }
    assert!(run(&rig, &cut(300), false).unwrap().unwrap().complete);
    assert_eq!(rows(&dir(&rig).join("parts.db")), before);
    assert!(rig.serves(&cut(300)));
    assert_eq!(kept(&rig), [""; 0]);
}

#[test]
fn rows_of_another_form_are_kept_unread() {
    let rig = Rig::new();
    rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    run(&rig, &cut(1200), false).unwrap();
    let old = "format 0, piece 1200, overlap 30, vectors none";
    let db = rusqlite::Connection::open(dir(&rig).join("parts.db")).unwrap();
    db.execute("UPDATE meta SET value=?1 WHERE key='stamp'", [old])
        .unwrap();
    drop(db);
    assert!(run(&rig, &cut(1200), false).unwrap().unwrap().complete);
    assert_eq!(kept(&rig), [FIRST]);
    assert!(rig.serves(&cut(1200)));
}

/// What a rebuild takes on the disk while it runs: 400 sessions, half of them
/// without a transcript.
#[test]
#[ignore = "a measurement, run by hand"]
fn room_and_time_of_a_rebuild() {
    let rig = Rig::new();
    let mut seed = 7_u64;
    let mut word = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        format!("w{}", (seed >> 40) % 9000)
    };
    for n in 0..400 {
        let mut text = || (0..350).map(|_| word()).collect::<Vec<_>>().join(" ");
        let said: Vec<String> = (0..40).map(|_| text()).collect();
        let said: Vec<&str> = said.iter().map(String::as_str).collect();
        rig.transcript(&format!("s{n}"), "doors", &said);
    }
    let sizes = || -> Vec<(String, u64)> {
        let files = std::fs::read_dir(dir(&rig)).into_iter().flatten().flatten();
        let mut all: Vec<_> = files
            // A file may go between the two calls.
            .filter_map(|f| {
                let name = f.file_name().into_string().ok()?;
                Some((name, f.metadata().ok()?.len() >> 20))
            })
            .collect();
        all.sort();
        all
    };
    let began = std::time::Instant::now();
    run(&rig, &cut(1200), false).unwrap();
    println!("built in {:?}: {:?} MB", began.elapsed(), sizes());
    for n in (0..400).step_by(2) {
        std::fs::remove_file(rig.dir.path().join(format!("s{n}.jsonl"))).unwrap();
    }
    let most = std::sync::atomic::AtomicU64::new(0);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let now: u64 = sizes().iter().map(|(_, mb)| mb).sum();
                most.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        let began = std::time::Instant::now();
        run(&rig, &cut(900), false).unwrap();
        println!("again in {:?}: {:?} MB", began.elapsed(), sizes());
        done.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    println!("at most {:?} MB while it ran", most);
}

/// Thirty prompts of one language, each a session's.
fn prompts(rig: &Rig, name: &str, minute: &str, text: &str) {
    let said: Vec<String> = (0..30).map(|i| format!("{text} {i}?")).collect();
    let both: Vec<&str> = said.iter().flat_map(|s| [s.as_str(), "Done."]).collect();
    let path = rig.transcript(name, "doors", &both);
    let lines = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, lines.replace("2026-10-01T08", minute)).unwrap();
}

/// The model is chosen once, when the words are in, and named in the stamp in
/// place: that is no other setting and deletes nothing.
#[test]
fn the_choice_of_a_model_deletes_nothing() {
    let rig = Rig::new();
    let asks = PartSettings::default();
    let english = "Why does the walnut door stick in summer, and what about window number";
    prompts(&rig, "a", "2026-10-01T08", english);
    // Stopped before the choice: the stamp names no model yet.
    run(&rig, &asks, true).unwrap();
    assert!(stamp(&rig).ends_with("vectors auto"), "{}", stamp(&rig));
    let file = dir(&rig).join("parts.db");
    let number = number_of(&file);
    assert!(run(&rig, &asks, false).unwrap().unwrap().complete);
    assert!(stamp(&rig).ends_with(ENGLISH), "{}", stamp(&rig));
    assert_eq!(number_of(&file), number, "the same file");
    assert_eq!(kept(&rig), [""; 0]);
}

/// A store that would get the other model today keeps the one it has.
#[test]
fn a_store_whose_languages_change_keeps_its_model() {
    let rig = Rig::new();
    let asks = PartSettings::default();
    let english = "Why does the walnut door stick in summer, and what about window number";
    prompts(&rig, "a", "2026-10-01T08", english);
    run(&rig, &asks, false).unwrap();
    let file = dir(&rig).join("parts.db");
    let (number, held) = (number_of(&file), rows(&file));
    let other = "Por que a porta de nogueira emperra no verão e o que fazemos com a janela número";
    prompts(&rig, "b", "2026-10-02T08", other);
    prompts(&rig, "c", "2026-10-03T08", other);
    assert!(run(&rig, &asks, false).unwrap().unwrap().complete);
    // By the rule alone it would flip now.
    let now = language::choose(&dir(&rig), &rig.store()).unwrap();
    assert_eq!(
        (now.embedder.as_str(), now.not_english),
        (language::MANY, 60)
    );
    assert!(stamp(&rig).ends_with(ENGLISH), "{}", stamp(&rig));
    assert_eq!(number_of(&file), number, "the same file");
    let after = rows(&file);
    assert!(held.iter().all(|row| after.contains(row)));
    assert_eq!(kept(&rig), [""; 0]);
}

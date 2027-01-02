//! An index built again for other settings, seen from outside: which files stand
//! in its folder afterwards, and what is in them.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::Result;

use super::build::tests::Rig;
use super::build::{self, Pace, Report};
use super::models::stand_ins::WordVectors;
use super::models::Embedder;
use super::store::{folder, PartStore};
use super::PartSettings;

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

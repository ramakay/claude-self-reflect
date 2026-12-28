//! Passes that look only at what changed. None of them takes conversations in their
//! turn unless the test says so: what a pass finds, the marks told it.
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use serde_json::json;

use super::super::build::tests::Rig;
use super::super::build::{run_at, run_at_mode, Pace, Report};
use super::super::mirrored::tests::{mirrored, row};
use super::super::models::stand_ins::WordVectors;
use super::super::models::Embedder;
use super::super::store::folder;
use super::super::PartSettings;
use super::*;
use crate::provenance::Speaker;

const LONG_AGO: &str = "2026-10-01T08:00:00Z";

fn pass_with(rig: &Rig, now: DateTime<Utc>, least: usize, stop: bool) -> Report {
    let stop = AtomicBool::new(stop);
    let pace = Pace {
        rest: 0.0,
        stop: &stop,
        say: &|_| {},
    };
    let words = |_: &PartSettings| Ok(Box::new(WordVectors) as Box<dyn Embedder>);
    let settings = PartSettings {
        embedder: "bge-small-en-v1.5".to_owned(),
        ..PartSettings::default()
    };
    let (dir, at) = (rig.dir.path(), (now, least));
    let ran = run_at(&rig.storage, dir, &settings, &words, &pace, at);
    let report = ran.unwrap().expect("no other builder");
    let counted = rig.store().counts().unwrap()["pieces"].as_i64();
    assert_eq!(rig.store().kept_pieces(), counted, "the number of pieces");
    report
}

fn paced_pass(rig: &Rig, now: DateTime<Utc>, paced: bool) -> Report {
    let stop = AtomicBool::new(false);
    let pace = Pace {
        rest: 0.,
        stop: &stop,
        say: &|_| {},
    };
    let words = |_: &PartSettings| Ok(Box::new(WordVectors) as Box<dyn Embedder>);
    let settings = PartSettings {
        embedder: "bge-small-en-v1.5".into(),
        ..PartSettings::default()
    };
    run_at_mode(
        &rig.storage,
        rig.dir.path(),
        &settings,
        &words,
        &pace,
        (now, 0, paced),
    )
    .unwrap()
    .unwrap()
}

fn grow_rollout(path: &Path, now: DateTime<Utc>, n: usize) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    let message = json!({"timestamp":LONG_AGO,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":format!("Synthetic warehouse request {n}.")}]}});
    writeln!(file, "{message}").unwrap();
    file.set_modified(now.into()).unwrap();
}

fn pad(path: &Path, mib: usize) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    let mut line = vec![b' '; 1 << 16];
    *line.last_mut().unwrap() = b'\n';
    for _ in 0..mib * 16 {
        file.write_all(&line).unwrap();
    }
}

fn register(rig: &Rig, id: &str, path: &Path) {
    say(rig, id, 0, "Synthetic warehouse request.");
    imported(rig, id, path);
}

fn equivalent_rows_and_vectors(a: &Rig, b: &Rig) {
    use std::os::unix::fs::FileExt;
    let records = |rig: &Rig| {
        let store = rig.store();
        let convs: HashMap<_, _> = store
            .conversations()
            .unwrap()
            .into_iter()
            .map(|(n, id, _)| (n, id))
            .collect();
        let file = std::fs::File::open(folder(rig.dir.path()).join("vectors.bin")).unwrap();
        let mut rows = Vec::new();
        for piece in store.next_waiting(0, 10000).unwrap() {
            let mut vector = vec![0; 388];
            file.read_exact_at(&mut vector, piece.id as u64 * 388)
                .unwrap();
            rows.push((
                convs[&piece.body.conv].clone(),
                piece.body.seq,
                piece.body.block,
                piece.start,
                piece.stop,
                piece.text().to_owned(),
                vector,
            ));
        }
        rows.sort();
        rows
    };
    assert_eq!(records(a), records(b));
    for (n, id, _) in a.store().conversations().unwrap() {
        let other = b
            .store()
            .conversations()
            .unwrap()
            .into_iter()
            .find(|(_, candidate, _)| candidate == &id)
            .unwrap()
            .0;
        assert_eq!(
            a.store().rows_of(n).unwrap(),
            b.store().rows_of(other).unwrap()
        );
    }
}

#[test]
fn large_active_sources_wait_but_quiet_and_manual_passes_catch_up() {
    let manual = Rig::new();
    let paced = Rig::new();
    let large = rollout(&manual, &["Synthetic start."]);
    pad(&large, 40);
    let small = large.with_file_name("rollout-small.jsonl");
    std::fs::write(&small, "").unwrap();
    let start = Utc::now();
    grow_rollout(&small, start, 0);
    for rig in [&manual, &paced] {
        register(rig, "codex:abc", &large);
        register(rig, "codex:small", &small);
    }
    assert!(
        paced_pass(&paced, start, true).complete,
        "first build bypasses pacing"
    );
    assert!(paced_pass(&manual, start, false).complete);
    let mut large_reads = 0;
    for minute in 1..=20 {
        let now = start + Duration::minutes(minute);
        grow_rollout(&large, now, minute as usize);
        grow_rollout(&small, now, minute as usize);
        let report = paced_pass(&paced, now, true);
        let small_id = paced
            .store()
            .conversations()
            .unwrap()
            .into_iter()
            .find(|(_, id, _)| id == "codex:small")
            .unwrap()
            .0;
        assert!(
            paced
                .store()
                .rows_of(small_id)
                .unwrap()
                .iter()
                .any(|row| row
                    .text
                    .contains(&format!("Synthetic warehouse request {minute}."))),
            "small source should be current"
        );
        assert!(report.read >= 1);
        large_reads += report.read - 1;
        assert_eq!(report.complete, report.deferred == 0);
        assert_eq!(paced.store().counts().unwrap()["complete"], report.complete);
        assert_eq!(
            super::super::background::finished(paced.dir.path()),
            report.complete
        );
        assert!(paced_pass(&manual, now, false).complete);
    }
    assert!(large_reads <= 10, "large read {large_reads} times");
    let now = start + Duration::minutes(21);
    grow_rollout(&large, now, 21);
    let manual_pass = paced_pass(&paced, now, false);
    assert!(
        manual_pass.complete && manual_pass.read > 0,
        "manual pass bypasses pacing"
    );
    let now = now + Duration::minutes(1);
    grow_rollout(&large, now, 22);
    assert!(!paced_pass(&paced, now, true).complete);
    assert!(paced_pass(&paced, now + Duration::minutes(2), true).complete);
    assert!(paced_pass(&manual, now + Duration::minutes(2), false).complete);
    equivalent_rows_and_vectors(&paced, &manual);
    let now = now + Duration::minutes(3);
    grow_rollout(&large, now, 23);
    let manual_pass = paced_pass(&paced, now, false);
    assert!(
        manual_pass.complete && manual_pass.read > 0,
        "manual pass bypasses pacing"
    );
}

/// The daemon must not start the next pass at once for a source that waits.
#[test]
fn a_pass_says_when_nothing_but_a_large_source_waits() {
    use super::super::background::{pass, Models};
    let rig = Rig::new();
    let large = rollout(&rig, &["Synthetic start."]);
    pad(&large, 40);
    register(&rig, "codex:abc", &large);
    let settings = PartSettings {
        embedder: "bge-small-en-v1.5".into(),
        ..PartSettings::default()
    };
    let models = Models {
        fetch: &|_| Ok(()),
        embedder: &|_| Ok(Box::new(WordVectors) as Box<dyn Embedder>),
        on_battery: &|| false,
    };
    let go = || {
        let stop = AtomicBool::new(false);
        pass(&rig.storage, rig.dir.path(), &settings, &models, &stop, &[]).unwrap()
    };
    let first = go();
    assert!(first.complete && !first.sources_wait);
    grow_rollout(&large, Utc::now(), 1);
    let waits = go();
    assert!(!waits.complete && waits.sources_wait, "{waits:?}");
}

fn read_usage() -> (f64, u64) {
    unsafe {
        let mut time = std::mem::zeroed::<libc::rusage>();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut time), 0);
        let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        #[cfg(target_os = "macos")]
        let read = {
            let mut io = std::mem::zeroed::<libc::rusage_info_v3>();
            assert_eq!(
                libc::proc_pid_rusage(
                    libc::getpid(),
                    libc::RUSAGE_INFO_V3,
                    (&mut io as *mut libc::rusage_info_v3).cast()
                ),
                0
            );
            io.ri_diskio_bytesread
        };
        #[cfg(target_os = "linux")]
        let read = std::fs::read_to_string("/proc/self/io")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("read_bytes: "))
            .unwrap()
            .parse()
            .unwrap();
        (secs(time.ru_utime) + secs(time.ru_stime), read)
    }
}

#[test]
#[ignore = "isolated ten-minute synthetic parts I/O measurement"]
fn large_rollouts_ten_minute_read_receipt() {
    for paced in [false, true] {
        let rig = Rig::new();
        let big = rollout(&rig, &["Synthetic start."]);
        let medium = big.with_file_name("rollout-medium.jsonl");
        std::fs::write(&medium, "").unwrap();
        pad(&big, 500);
        pad(&medium, 170);
        let start = Utc::now();
        grow_rollout(&medium, start, 0);
        register(&rig, "codex:abc", &big);
        register(&rig, "codex:medium", &medium);
        assert!(paced_pass(&rig, start, paced).complete);
        let before = read_usage();
        let mut logical = 0;
        let mut reads = 0;
        for minute in 1..=10 {
            let now = start + Duration::minutes(minute);
            let paths = [&big, &medium];
            let stamps: Vec<_> = paths
                .iter()
                .map(|p| rig.store().source_stamp(&p.to_string_lossy()).unwrap())
                .collect();
            for path in paths {
                grow_rollout(path, now, minute as usize);
            }
            let report = paced_pass(&rig, now, paced);
            for (path, stamp) in paths.into_iter().zip(stamps) {
                if rig.store().source_stamp(&path.to_string_lossy()).unwrap() != stamp {
                    logical += path.metadata().unwrap().len();
                    reads += 1;
                }
            }
            assert_eq!(report.complete, report.deferred == 0);
        }
        let after = read_usage();
        println!("PARTS_IO paced={paced} reads={reads} logical_bytes={logical} disk_read_bytes={} cpu_seconds={:.4}", after.1 - before.1, after.0 - before.0);
        assert_eq!(reads, if paced { 1 } else { 20 });
    }
}

fn parts(rig: &Rig) -> Connection {
    Connection::open(folder(rig.dir.path()).join("parts.db")).unwrap()
}

fn set_mark(rig: &Rig, json: &str) {
    let set = "UPDATE meta SET value = ?2 WHERE key = ?1";
    assert_eq!(parts(rig).execute(set, [SEEN, json]).unwrap(), 1);
}

fn pass(rig: &Rig) -> Report {
    pass_with(rig, Utc::now(), 0, false)
}

/// Whether the index has these words in some piece.
fn has(rig: &Rig, words: &str) -> bool {
    let pieces = rig.store().next_waiting(0, 10_000).unwrap();
    pieces.iter().any(|piece| piece.text().contains(words))
}

fn say(rig: &Rig, conversation: &str, seq: usize, words: &str) {
    rig.chunk(conversation, "doors", LONG_AGO, seq, Speaker::User, words);
}

fn mark(rig: &Rig) -> Option<String> {
    rig.store().meta(SEEN).unwrap()
}

/// Sessions nothing happens to.
fn others(rig: &Rig) {
    for n in 0..20 {
        rig.transcript(&format!("s{n:02}"), "doors", &["nothing", "happens here"]);
    }
}

fn rollout(rig: &Rig, texts: &[&str]) -> PathBuf {
    let path = rig.dir.path().join("rollout-2026-10-01T08-00-00-abc.jsonl");
    let lines: String = texts
        .iter()
        .map(|text| {
            let content = [json!({"type": "input_text", "text": text})];
            let payload = json!({"type": "message", "role": "user", "content": content});
            let row = json!({"timestamp": LONG_AGO, "type": "response_item", "payload": payload});
            format!("{row}\n")
        })
        .collect();
    std::fs::write(&path, lines).unwrap();
    path
}

fn imported(rig: &Rig, conversation: &str, file: &Path) {
    let file = file.to_string_lossy();
    rig.storage
        .upsert_import_state_explicit(&file, conversation, 1, "m")
        .unwrap();
}

/// An import that writes the last passage of a session again: the same chunk in its old
/// place, so no higher chunk number.
#[test]
fn a_last_passage_written_again_in_its_place_is_found_by_the_next_pass() {
    let rig = Rig::new();
    others(&rig);
    let claude = ["the walnut door", "sticks at the"];
    rig.transcript("claude", "doors", &claude);
    say(&rig, "codex:abc", 0, "plane the");
    imported(&rig, "codex:abc", &rollout(&rig, &["plane the"]));
    say(&rig, "agy:xyz", 0, "oil the");
    imported(&rig, "agy:xyz", &rig.dir.path().join("xyz.db"));
    assert!(pass(&rig).complete);
    let rows = |rig: &Rig| {
        let newest = "SELECT max(rowid) FROM chunks";
        let run = |db: &Connection| Ok(db.query_row(newest, [], |r| r.get::<_, i64>(0))?);
        rig.storage.with_connection(run).unwrap()
    };
    let before = rows(&rig);

    let claude = ["the walnut door", "sticks at the latch"];
    rig.transcript("claude", "doors", &claude);
    // What changed within the hour is looked at too: three of 23 at most.
    let next = |of: &str| {
        let looked = pass(&rig);
        assert!(looked.conversations <= 3, "{of}: {}", looked.conversations);
        assert_eq!(looked.read, 1, "{of}");
    };
    next("claude");
    assert!(has(&rig, "sticks at the latch"));

    say(&rig, "codex:abc", 0, "plane the latch side");
    imported(&rig, "codex:abc", &rollout(&rig, &["plane the latch side"]));
    next("codex");
    assert!(has(&rig, "plane the latch side"));

    say(&rig, "agy:xyz", 0, "oil the hinge");
    next("agy");
    assert!(has(&rig, "oil the hinge"));
    assert_eq!(rows(&rig), before, "every chunk kept its number");
    assert_eq!(pass(&rig).read, 0);
}

/// A transcript that grew is read by the next pass, also before its own import.
#[test]
fn a_transcript_that_grew_is_found_before_it_is_imported() {
    let rig = Rig::new();
    others(&rig);
    let path = rig.transcript("a", "doors", &["the walnut door sticks"]);
    pass(&rig);
    let mut text = std::fs::read_to_string(&path).unwrap();
    text += &format!("{}\n", row("assistant", 5, json!("plane it")));
    std::fs::write(&path, text).unwrap();
    let looked = pass(&rig);
    assert_eq!((looked.conversations, looked.read), (1, 1));
    assert!(has(&rig, "plane it") && has(&rig, "the walnut door sticks"));
}

/// The whole session is read in again and cut in another way.
#[test]
fn a_session_that_is_cut_differently_loses_its_old_pieces_and_gets_the_new_ones() {
    let rig = Rig::new();
    others(&rig);
    for (seq, words) in ["one two", "three four", "five six"].iter().enumerate() {
        say(&rig, "agy:cut", seq, words);
    }
    pass(&rig);
    assert!(has(&rig, "three four"));
    let store = &rig.storage;
    store.delete_chunks_for_conversation("agy:cut").unwrap();
    for (seq, words) in ["one two three", "four five six"].iter().enumerate() {
        say(&rig, "agy:cut", seq, words);
    }
    let looked = pass(&rig);
    assert_eq!((looked.read, looked.removed), (1, 0));
    assert!(has(&rig, "one two three") && has(&rig, "four five six"));
    assert!(!has(&rig, "three four"));
    // The same with the ids of the old chunks, two of three.
    say(&rig, "agy:cut", 0, "one two three four");
    say(&rig, "agy:cut", 1, "five six");
    pass(&rig);
    assert!(has(&rig, "one two three four") && !has(&rig, "four five six"));
}

/// A pass that ends before it kept its mark: the next one begins where it did.
#[test]
fn a_pass_that_is_stopped_or_killed_skips_nothing() {
    let rig = Rig::new();
    others(&rig);
    say(&rig, "agy:xyz", 0, "oil the");
    pass(&rig);
    let before = mark(&rig).unwrap();
    say(&rig, "agy:xyz", 0, "oil the hinge");
    // Stopped when it knows what changed and has read nothing.
    assert_eq!(pass_with(&rig, Utc::now(), 0, true).read, 0);
    assert_eq!(mark(&rig).unwrap(), before);
    assert!(!has(&rig, "oil the hinge"));
    assert_eq!(pass(&rig).read, 1);
    assert!(has(&rig, "oil the hinge"));
    assert_ne!(mark(&rig).unwrap(), before);
    // Killed when it had read all and not kept the mark: read twice, held once.
    say(&rig, "agy:new", 0, "sand the frame");
    pass(&rig);
    set_mark(&rig, &before);
    let again = pass(&rig);
    assert_eq!((again.read, again.written.added), (2, 0));
    assert!(has(&rig, "sand the frame") && has(&rig, "oil the hinge"));
}

/// The mirror of a session is written a little later than its chunks.
#[test]
fn a_mirror_that_comes_later_is_read_within_the_hour() {
    let rig = Rig::new();
    others(&rig);
    pass(&rig);
    let first = row("user", 0, json!("sand the frame"));
    let second = row("assistant", 1, json!("with the grain"));
    let (path, _) = mirrored(&rig, "gone", std::slice::from_ref(&first));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(pass(&rig).read, 1);
    assert!(has(&rig, "sand the frame"));
    let projects = rig.dir.path().join("projects");
    std::fs::write(&path, format!("{first}\n{second}\n")).unwrap();
    crate::mirror::Mirror::new(&rig.storage, rig.dir.path(), &projects).sync_file(&path);
    std::fs::remove_file(&path).unwrap();
    let looked = pass(&rig);
    assert_eq!(looked.read, 1, "of {}", looked.conversations);
    assert!(has(&rig, "with the grain"));
}

#[test]
fn a_note_is_found_when_it_is_written_changed_and_deleted() {
    let rig = Rig::new();
    others(&rig);
    pass(&rig);
    let note = |text: &str, tags: &[&str]| {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
        rig.storage
            .insert_reflection("kept", text, &tags, &[0.1; 384])
            .unwrap();
    };
    note("oil it every spring", &["csr:memory"]);
    assert_eq!(pass(&rig).conversations, 1);
    note("oil it every autumn", &["csr:memory"]);
    pass(&rig);
    assert!(has(&rig, "autumn") && !has(&rig, "spring"));
    rig.storage.delete_reflection("kept").unwrap();
    assert_eq!(pass(&rig).removed, 1);
    assert!(!has(&rig, "autumn"));
}

/// Changed by hand, with no trace in the log: all conversations have their turn
/// within the round, a few in each pass.
#[test]
fn every_conversation_has_its_turn_within_the_round() {
    let rig = Rig::new();
    others(&rig);
    let start = Utc::now() + Duration::hours(2);
    pass_with(&rig, start, 0, false);
    let by_hand = "UPDATE chunks SET project_name = 'frames'";
    let run = |db: &Connection| Ok(db.execute(by_hand, [])?);
    rig.storage.with_connection(run).unwrap();
    let renamed = || {
        let held = rig.store().conversations().unwrap();
        held.iter().filter(|(_, _, name)| name == "frames").count()
    };
    let mut most = 0;
    for half_hours in 1..=2 * ROUND_HOURS as i32 {
        let now = start + Duration::minutes(30) * half_hours;
        let looked = pass_with(&rig, now, 0, false).conversations;
        most = most.max(looked);
        assert!(renamed() >= looked, "pass {half_hours}");
    }
    assert_eq!(renamed(), 20);
    assert!(most <= 2, "{most} in one pass");
}

/// A mark that is ahead of the store, as after a backup was put back, is not believed.
#[test]
fn a_mark_of_another_store_makes_the_pass_look_at_everything() {
    let rig = Rig::new();
    others(&rig);
    pass(&rig);
    let mut seen: Seen = serde_json::from_str(&mark(&rig).unwrap()).unwrap();
    assert_eq!(pass(&rig).conversations, 0);
    seen.seq += 1_000;
    set_mark(&rig, &serde_json::to_string(&seen).unwrap());
    assert_eq!(pass(&rig).conversations, 20);
    assert_eq!(pass(&rig).conversations, 0);
    rig.storage
        .set_meta(SESSIONS_FILED_AT, "2026-10-02T00:05:00Z")
        .unwrap();
    assert_eq!(pass(&rig).conversations, 20);
}

/// An older version writes pieces without the kept number: it is counted again.
#[test]
fn a_kept_number_of_other_pieces_is_counted_again() {
    let rig = Rig::new();
    others(&rig);
    pass(&rig);
    let all = rig.store().kept_pieces();
    assert_eq!(all, Some(40));
    // As it was kept when piece 7 was the newest.
    let then = "UPDATE meta SET value = '7 7' WHERE key = 'pieces_held'";
    assert_eq!(parts(&rig).execute(then, []).unwrap(), 1);
    assert_eq!(rig.store().kept_pieces(), None);
    pass(&rig);
}

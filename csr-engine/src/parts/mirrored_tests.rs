use std::io::Read;
use std::sync::atomic::AtomicBool;

use serde_json::{json, Value};

use super::super::build::tests::Rig;
use super::super::build::{self, Pace};
use super::super::models::stand_ins::WordVectors;
use super::super::models::Embedder;
use super::super::store::folder;
use super::super::PartSettings;
use super::*;
use crate::mirror::Mirror;
use crate::provenance::Speaker;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

pub(crate) fn row(role: &str, minute: usize, content: Value) -> Value {
    json!({
        "type": role, "timestamp": format!("2026-10-01T08:{minute:02}:00.000Z"),
        "message": {"role": role, "content": content},
    })
}

fn said(text: &str) -> Value {
    json!([{"type": "text", "text": text}])
}

fn lines(rows: &[Value]) -> String {
    rows.iter().map(|row| format!("{row}\n")).collect()
}

/// A talk with what the mirror takes out of it: a credential, an image, and
/// rows of types no message number counts.
fn talk() -> Vec<Value> {
    let key = format!("AIza{}", "b".repeat(35));
    let image = json!({"type": "image", "source":
        {"type": "base64", "media_type": "image/png", "data": PNG}});
    vec![
        row("user", 0, said("please sand the latch side of the door")),
        json!({"type": "summary", "summary": "not a message"}),
        row(
            "assistant",
            1,
            json!([
                {"type": "thinking", "thinking": "the hinge is fine"},
                {"type": "tool_use", "id": "t1", "name": "Bash",
                 "input": {"command": format!("export GOOGLE_API_KEY={key}")}},
            ]),
        ),
        row(
            "user",
            2,
            json!([
                {"type": "tool_result", "tool_use_id": "t1",
                 "content": "a long output about the frame. ".repeat(80)},
            ]),
        ),
        row(
            "user",
            3,
            json!([image, {"type": "text", "text": "see the gap"}]),
        ),
        row(
            "assistant",
            4,
            said("planed two millimetres off the latch side"),
        ),
    ]
}

/// The transcript under `projects`, imported as far as the index cares, and
/// mirrored by the engine's own mirror.
pub(crate) fn mirrored(rig: &Rig, conversation: &str, rows: &[Value]) -> (PathBuf, PathBuf) {
    let projects = rig.dir.path().join("projects");
    std::fs::create_dir_all(projects.join("-doors")).unwrap();
    let path = projects.join(format!("-doors/{conversation}.jsonl"));
    std::fs::write(&path, lines(rows)).unwrap();
    rig.chunk(
        conversation,
        "doors",
        "2026-10-01T08:00:00Z",
        0,
        Speaker::User,
        "a chunk that stands for the whole talk",
    );
    rig.storage
        .upsert_import_state_explicit(&path.to_string_lossy(), conversation, 1, "m")
        .unwrap();
    Mirror::new(&rig.storage, rig.dir.path(), &projects).sync_file(&path);
    let copy = mirror_file(rig.dir.path(), conversation, Some(&path)).unwrap();
    assert!(copy.is_file(), "nothing was mirrored at {}", copy.display());
    (path, copy)
}

fn pass(rig: &Rig) -> build::Report {
    let stop = AtomicBool::new(false);
    let pace = Pace {
        rest: 0.0,
        stop: &stop,
        say: &|_| {},
    };
    let embedder = |_: &PartSettings| Ok(Box::new(WordVectors) as Box<dyn Embedder>);
    let settings = PartSettings {
        embedder: "bge-small-en-v1.5".to_owned(),
        ..PartSettings::default()
    };
    build::run(&rig.storage, rig.dir.path(), &settings, &embedder, &pace)
        .unwrap()
        .expect("no other builder")
}

fn held(rig: &Rig) -> Vec<super::super::store::Piece> {
    rig.store().next_waiting(0, 10_000).unwrap()
}

fn numbering(rows: &[PartRow]) -> Vec<(u32, u32, u8, u8, String)> {
    rows.iter()
        .map(|r| (r.seq, r.block, r.kind as u8, r.role as u8, r.at.clone()))
        .collect()
}

fn from_mirror(rig: &Rig, conversation: &str, original: &Path) -> Option<Vec<PartRow>> {
    let dir = folder(rig.dir.path());
    std::fs::create_dir_all(&dir).unwrap();
    let store = PartStore::open_write(&dir, &PartSettings::default()).unwrap();
    let Instead::Mirror(source) =
        instead(&rig.storage, &store, conversation, Some(original)).unwrap()
    else {
        panic!("no mirror");
    };
    let mut rows = Vec::new();
    let whole = source
        .read(&rig.storage, &mut |row| {
            rows.push(row);
            Ok(())
        })
        .unwrap();
    assert!(whole || rows.is_empty());
    // A live session is read at every pass: no copy of it may be written.
    let written: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains("mirror") || name.ends_with(".jsonl"))
        .collect();
    assert!(written.is_empty(), "{written:?}");
    whole.then_some(rows)
}

#[test]
fn a_scrubbed_mirror_numbers_every_part_as_the_original_does() {
    let rig = Rig::new();
    let (path, copy) = mirrored(&rig, "talk", &talk());
    let mut unpacked = Vec::new();
    crate::mirror::open_transcript(&copy)
        .unwrap()
        .read_to_end(&mut unpacked)
        .unwrap();
    let unpacked = String::from_utf8(unpacked).unwrap();
    // The mirror did change the lines: the proof is not about equal files.
    assert!(!unpacked.contains(PNG), "the image stayed");
    assert!(!unpacked.contains("AIzabbbb"), "the key stayed");

    let mut original = Vec::new();
    message_parts::claude(&path, &mut |row| {
        original.push(row);
        Ok(())
    })
    .unwrap();
    // Receipts as the importer writes them, from the original.
    imported(&rig, "talk", &path);
    std::fs::remove_file(&path).unwrap();
    let read = from_mirror(&rig, "talk", &path).expect("a whole mirror");
    let numbered: Vec<PartRow> = read
        .iter()
        .cloned()
        .map(|mut row| {
            row.block &= !UNPROVEN;
            row
        })
        .collect();
    assert_eq!(numbering(&numbered), numbering(&original));
    let unproven: Vec<u32> = read
        .iter()
        .filter(|r| unproven(r.block))
        .map(|r| r.seq)
        .collect();
    assert!(unproven.is_empty(), "no receipt for messages {unproven:?}");
    assert!(read.iter().any(|r| r.text.len() > 2_000), "a whole output");
}

#[test]
fn without_receipts_no_part_of_a_mirror_leads_to_a_message() {
    let rig = Rig::new();
    let (path, _) = mirrored(&rig, "talk", &talk());
    std::fs::remove_file(&path).unwrap();
    let read = from_mirror(&rig, "talk", &path).unwrap();
    assert!(!read.is_empty());
    assert!(read.iter().all(|r| unproven(r.block)));
}

/// The chunks and receipts of the transcript, written by the importer itself.
fn imported(rig: &Rig, conversation: &str, path: &Path) {
    rig.storage
        .delete_chunks_for_conversation(conversation)
        .unwrap();
    let parsed = crate::import::parse_jsonl_file_with_stats(path, "doors").unwrap();
    for chunk in &parsed.chunks {
        rig.storage
            .insert_chunk_with_source(chunk, &[0.1; 384], "conversation")
            .unwrap();
        rig.storage
            .replace_chunk_evidence(&parsed.evidence[&chunk.id])
            .unwrap();
    }
}

#[test]
fn a_file_that_is_gone_is_read_from_the_mirror_not_from_chunks() {
    let rig = Rig::new();
    let (path, _) = mirrored(&rig, "talk", &talk());
    std::fs::remove_file(&path).unwrap();
    pass(&rig);
    let texts: Vec<String> = held(&rig).iter().map(|p| p.text().to_owned()).collect();
    assert!(texts.iter().any(|t| t.contains("planed two millimetres")));
    assert!(!texts
        .iter()
        .any(|t| t.contains("stands for the whole talk")));
}

#[test]
fn what_was_read_from_the_original_stays_when_the_file_goes() {
    let rig = Rig::new();
    let (path, copy) = mirrored(&rig, "talk", &talk());
    pass(&rig);
    let before: Vec<i64> = held(&rig).iter().map(|p| p.id).collect();
    std::fs::remove_file(&path).unwrap();
    let report = pass(&rig);
    assert_eq!(
        (report.read, report.written.added, report.written.removed),
        (0, 0, 0)
    );
    let after: Vec<i64> = held(&rig).iter().map(|p| p.id).collect();
    assert_eq!(before, after, "the pieces were built again");
    // And the same once the mirror is purged.
    std::fs::remove_file(&copy).unwrap();
    pass(&rig);
    assert_eq!(held(&rig).len(), before.len());
}

#[test]
fn what_was_read_from_the_mirror_stays_when_the_mirror_is_purged() {
    let rig = Rig::new();
    let (path, copy) = mirrored(&rig, "talk", &talk());
    std::fs::remove_file(&path).unwrap();
    pass(&rig);
    let before: Vec<i64> = held(&rig).iter().map(|p| p.id).collect();
    std::fs::remove_file(&copy).unwrap();
    pass(&rig);
    let after: Vec<i64> = held(&rig).iter().map(|p| p.id).collect();
    assert_eq!(before, after);
}

#[test]
fn without_a_file_or_a_mirror_the_chunks_answer() {
    let rig = Rig::new();
    let (path, copy) = mirrored(&rig, "talk", &talk());
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&copy).unwrap();
    pass(&rig);
    let texts: Vec<String> = held(&rig).iter().map(|p| p.text().to_owned()).collect();
    assert_eq!(texts, ["a chunk that stands for the whole talk"]);
}

#[test]
fn a_cut_off_mirror_hands_over_nothing_and_the_chunks_answer() {
    let rig = Rig::new();
    let (path, copy) = mirrored(&rig, "talk", &talk());
    std::fs::remove_file(&path).unwrap();
    let whole = std::fs::read(&copy).unwrap();
    std::fs::write(&copy, &whole[..whole.len() * 2 / 3]).unwrap();
    assert!(from_mirror(&rig, "talk", &path).is_none());
    pass(&rig);
    let texts: Vec<String> = held(&rig).iter().map(|p| p.text().to_owned()).collect();
    assert_eq!(texts, ["a chunk that stands for the whole talk"]);
}

/// A receipt as a Codex import leaves it: number, time, the hash of the words.
fn receipt(rig: &Rig, conversation: &str, seq: u32, minute: usize, words: &str, channel: &str) {
    rig.storage
        .with_connection(|db| {
            db.execute(
                "INSERT INTO provenance_events(event_id, conversation_id, message_key, seq,
                    channel, trust_tier, receipt_kind, observed_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, 0, 'transcript_line', ?6)",
                rusqlite::params![
                    format!("e{seq}"),
                    conversation,
                    crate::provenance::content_hash(words),
                    seq,
                    channel,
                    format!("2026-10-01T08:{minute:02}:00.003Z")
                ],
            )?;
            db.execute(
                "INSERT INTO chunk_spans(chunk_id, event_id, start_char, end_char, content_hash)
                 VALUES(?1, ?2, 0, 1, 'x')",
                rusqlite::params![format!("{conversation}-0"), format!("e{seq}")],
            )?;
            Ok(())
        })
        .unwrap();
}

/// A receipt an earlier import left, on no chunk, numbered another way.
fn stale_receipt(rig: &Rig, conversation: &str, words: &str) {
    rig.storage
        .with_connection(|db| {
            db.execute(
                "INSERT INTO provenance_events(event_id, conversation_id, message_key, seq,
                    channel, trust_tier, receipt_kind, observed_at)
                 VALUES('old', ?1, ?2, 1, 'codex_user', 0, 'transcript_line',
                        '2026-10-01T08:00:00.000Z')",
                rusqlite::params![conversation, crate::provenance::content_hash(words)],
            )?;
            Ok(())
        })
        .unwrap();
}

/// A Codex snapshot: normalized rows, without the messages it dropped.
fn snapshot(rig: &Rig, id: &str, rows: &[Value]) {
    let folder = crate::mirror::transcripts_dir(rig.dir.path()).join("agent-codex");
    std::fs::create_dir_all(&folder).unwrap();
    let packed = zstd::stream::encode_all(lines(rows).as_bytes(), 3).unwrap();
    std::fs::write(folder.join(format!("{id}.jsonl.zst")), packed).unwrap();
}

#[test]
fn a_codex_snapshot_takes_the_numbers_of_the_receipts() {
    let rig = Rig::new();
    let conversation = "codex:abc";
    rig.chunk(
        conversation,
        "doors",
        "2026-10-01T08:00:00Z",
        0,
        Speaker::User,
        "a chunk of a rollout",
    );
    // Messages 1 and 4 of the rollout are not in the snapshot: one is the
    // harness's, which a snapshot leaves out.
    for (seq, minute, words) in [
        (0, 0, "first words"),
        (2, 2, "second words"),
        (5, 5, "third words"),
    ] {
        receipt(&rig, conversation, seq, minute, words, "codex_user");
    }
    receipt(
        &rig,
        conversation,
        1,
        1,
        "the harness speaks",
        "unclassified",
    );
    stale_receipt(&rig, conversation, "first words");
    // Codex's second copy of message 2: same words, same moment.
    receipt(&rig, conversation, 3, 2, "second words", "codex_assistant");
    let three = [
        row("user", 0, said("first words")),
        row("assistant", 2, said("second words")),
        row("assistant", 5, said("third words")),
    ];
    snapshot(&rig, "abc", &three);
    let gone = Path::new("/gone/rollout-abc.jsonl");
    let rows = from_mirror(&rig, conversation, gone).unwrap();
    let numbers: Vec<(u32, bool)> = rows.iter().map(|r| (r.seq, unproven(r.block))).collect();
    assert_eq!(numbers, [(0, false), (2, false), (5, false)]);

    // A row without a receipt leads to none, and so do the words of a
    // receipt written at another moment.
    let mut five = three.to_vec();
    five.insert(2, row("assistant", 4, said("a row no receipt names")));
    five.insert(3, row("assistant", 9, said("third words")));
    snapshot(&rig, "abc", &five);
    let rows = from_mirror(&rig, conversation, gone).unwrap();
    let numbers: Vec<(u32, bool)> = rows.iter().map(|r| (r.seq, unproven(r.block))).collect();
    assert_eq!(
        numbers,
        [(0, false), (2, false), (3, true), (4, true), (5, false)]
    );

    // A snapshot that holds a third of what the database knows stands for
    // nothing.
    snapshot(&rig, "abc", &[row("user", 0, said("first words"))]);
    assert!(from_mirror(&rig, conversation, gone).is_none());
}

#[test]
fn only_a_file_below_projects_or_a_vendor_session_has_a_mirror() {
    let data = Path::new("/d");
    let file = |id: &str, path: &str| mirror_file(data, id, Some(Path::new(path)));
    assert_eq!(
        file("s", "/h/.claude/projects/-a/s/subagents/agent-1.jsonl"),
        Some(PathBuf::from(
            "/d/mirror/transcripts/-a/s/subagents/agent-1.jsonl.zst"
        ))
    );
    assert_eq!(
        mirror_file(data, "agy:7", None),
        Some(PathBuf::from("/d/mirror/transcripts/agent-agy/7.jsonl.zst"))
    );
    assert_eq!(file("codex:../x", "/h/x"), None);
    assert_eq!(file("s", "/h/elsewhere/s.jsonl"), None);
    assert_eq!(file("s", "/h/projects/../../etc"), None);
}

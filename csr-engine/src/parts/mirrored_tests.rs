use serde_json::{json, Value};

use super::super::build::tests::Rig;
use super::super::store::folder;
use super::super::PartSettings;
use super::*;
use crate::mirror::Mirror;
use crate::provenance::Speaker;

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

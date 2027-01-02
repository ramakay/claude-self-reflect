//! MODEL1: every bridge node shows the model its session runs now, read from the session's own
//! files each time (usage file, then transcript), never from a table of sessions to models.
use super::*;
use csr_engine::companion::bridge_view::{load_snapshot, BridgeNode};
use std::io::Write;

fn join_claude(room: &Room, sid: &str, at: f64) {
    let origin = Origin {
        provider: Provider::Claude,
        session: sid.into(),
        worktree: room.peer.worktree.clone(),
    };
    store::explicit_join(&room.store, &room.room, &origin, None, at).unwrap();
}

fn transcript(room: &Room, sid: &str) -> PathBuf {
    let dir = room.paths.home.join(".claude/projects/fixture");
    fs::create_dir_all(&dir).unwrap();
    dir.join(format!("{sid}.jsonl"))
}

fn append(path: &Path, lines: &[String]) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for line in lines {
        file.write_all(line.as_bytes()).unwrap();
    }
}

fn label_of(room: &Room, sid: &str) -> String {
    let bridge = load_snapshot(&room.paths.keep, &room.repo, "sess-now", NOW).with_card(
        &room.paths,
        &room.repo,
        "sess-now",
        &Value::Null,
        &Value::Null,
        NOW,
    );
    let node = bridge
        .card
        .nodes
        .iter()
        .find(|n| n.sessions.iter().any(|s| s == sid))
        .unwrap_or_else(|| panic!("no node for {sid}: {:?}", bridge.card.nodes));
    words(node)
}

/// The words a node's name row draws: its harness and model, then its role.
fn words(node: &BridgeNode) -> String {
    match node.role.as_deref() {
        Some(role) => format!("{} · {role}", node.name),
        None => node.name.clone(),
    }
}

#[test]
fn the_usage_files_model_and_the_transcript_beat_a_stale_stored_row() {
    let room = Room::new(true);
    let sid = "33333333-cccc-4ccc-8ccc-stale0000001";
    join_claude(&room, sid, NOW - 10.);
    let db = rusqlite::Connection::open(store::default_path(&room.paths.keep)).unwrap();
    db.execute(
        "INSERT INTO bridge_session_models(session,model) VALUES (?1,'claude-fable-5-2')",
        [sid],
    )
    .unwrap();
    assert_eq!(label_of(&room, sid), "Claude Code (Fable)", "the row alone");
    let ts_older = chrono::DateTime::from_timestamp((NOW - 10.) as i64, 0)
        .unwrap()
        .to_rfc3339();
    append(
        &transcript(&room, sid),
        &[json!({"type":"assistant","timestamp":ts_older,"message":{"role":"assistant","model":"claude-opus-5-5","content":[]}}).to_string() + "\n"],
    );
    assert_eq!(
        label_of(&room, sid),
        "Claude Code (Opus)",
        "transcript > row"
    );
    write_json(
        &room.paths.keep.join("usage").join(format!("{sid}.json")),
        &json!({"at": NOW - 5., "model": {"id": "claude-sonnet-5-5"}}),
    );
    assert_eq!(
        label_of(&room, sid),
        "Claude Code (Sonnet)",
        "usage > transcript"
    );
}

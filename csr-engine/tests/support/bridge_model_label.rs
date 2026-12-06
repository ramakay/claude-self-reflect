//! MODEL1: every bridge node shows the model its session runs now, read from the session's own
//! files each time (usage file, then transcript), never from a table of sessions to models.
use super::*;
use csr_engine::companion::{
    bridge_view::{load_snapshot, BridgeNode},
    png,
};
use std::io::Write;

fn assistant(model: &str) -> String {
    json!({"type":"assistant","message":{"role":"assistant","model":model,"content":[]}})
        .to_string()
        + "\n"
}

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

/// A room of six: this session, a Codex peer, a Claude peer on Fable, one on Opus, one with no
/// model source, and the Neon reader. One peer folds; the reader and every model word stay drawn.
fn crowded_model_room(now: f64) -> Room {
    let room = Room::with_node_times(true, now - 12., now - 360.);
    for (sid, model) in [
        (
            "11111111-aaaa-4aaa-8aaa-fable0000001",
            Some("claude-fable-5-2"),
        ),
        (
            "11111111-aaaa-4aaa-8aaa-opus00000001",
            Some("claude-opus-5-5"),
        ),
        ("11111111-aaaa-4aaa-8aaa-nomodel00001", None),
    ] {
        join_claude(&room, sid, now - 10.);
        if let Some(model) = model {
            append(
                &transcript(&room, sid),
                &[assistant(model), assistant("<synthetic>")],
            );
        }
    }
    room
}

/// Home and Bridge pages, both themes, 35 x 30: the model words and the Neon reader are drawn.
/// With `CSR_MODEL1_SHOTS=<dir>` the PNGs and frame text are written there. With
/// `CSR_MODEL1_KEEP=1` the throwaway home is kept and its path printed, so the built binary can
/// render it too (`HOME=<path> csr-engine companion pane --png ...`).
#[test]
fn model_words_and_the_neon_reader_are_drawn_on_home_and_bridge_pages() {
    let room = crowded_model_room(NOW);
    let bridge = load_snapshot(&room.paths.keep, &room.repo, "sess-now", NOW).with_card(
        &room.paths,
        &room.repo,
        "sess-now",
        &Value::Null,
        &Value::Null,
        NOW,
    );
    let labels: Vec<_> = bridge.card.nodes.iter().map(words).collect();
    assert_eq!(bridge.card.agent_count, 6, "{labels:?}");
    assert!(
        labels.iter().any(|l| l == "AGY (Neon) · dreamer"),
        "{labels:?}"
    );
    for want in ["Claude Code (Fable)", "Claude Code (Opus)", "Claude Code"] {
        assert!(
            labels.iter().any(|l| l.starts_with(want)),
            "{want}: {labels:?}"
        );
    }
    set_cell_override(Some((26, 58)));
    let shots = std::env::var_os("CSR_MODEL1_SHOTS").map(PathBuf::from);
    for (theme, palette) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        for page in ["main", "bridge"] {
            let mut a = args(page, "sess-now", 35, 30);
            a.repo = room.repo.clone();
            let mut pane = Pane::new(room.paths.clone(), &a);
            pane.theme = theme;
            pane.pixels = true;
            pane.enable_cards();
            let frame = pane.frame(35, 30, NOW);
            assert_eq!(frame.len(), 30);
            let metrics = pane.instrument_metrics.as_ref().unwrap();
            let drawn = |word: &str| metrics.text_runs.iter().any(|r| r.4.contains(word));
            assert!(drawn("Neon"), "{page}/{palette}: no Neon reader drawn");
            if page == "bridge" {
                assert!(drawn("Fable"), "{page}/{palette}: no Fable word");
                assert!(drawn("Opus"), "{page}/{palette}: no Opus word");
            }
            if let Some(dir) = &shots {
                fs::create_dir_all(dir).unwrap();
                let stem = format!("model1-{page}-{palette}-35x30");
                let image = png::compose(&frame, &pane.placed, 35, 30, (26, 58), theme).unwrap();
                image.save(dir.join(format!("{stem}.png"))).unwrap();
                let mut text_pane = Pane::new(room.paths.clone(), &a);
                text_pane.theme = theme;
                text_pane.pixels = false;
                let lines: Vec<_> = text_pane
                    .frame(35, 30, NOW)
                    .iter()
                    .map(|line| text::plain(line))
                    .collect();
                fs::write(
                    dir.join(format!("{stem}.frame.txt")),
                    lines.join("\n") + "\n",
                )
                .unwrap();
            }
        }
    }
    set_cell_override(None);
}

/// With `CSR_MODEL1_KEEP=1`, builds the same room on the real clock and keeps its throwaway home,
/// printing the path, so the built binary can render it (`HOME=<path> csr-engine companion pane
/// --repo <path>/work --sid sess-now --png <dir> --cols 35 --rows 30 --page bridge`). Does
/// nothing otherwise.
#[test]
fn keep_a_model_room_for_the_binary_when_asked() {
    if std::env::var_os("CSR_MODEL1_KEEP").is_none() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let room = crowded_model_room(now);
    println!("MODEL1_HOME={}", room.paths.home.display());
    std::mem::forget(room);
}

#[test]
fn a_claude_peer_with_only_a_transcript_shows_its_newest_model() {
    let room = Room::new(true);
    let sid = "11111111-aaaa-4aaa-8aaa-fable0000001";
    join_claude(&room, sid, NOW - 10.);
    let path = transcript(&room, sid);
    // The newest real entry is Fable. A `<synthetic>` line after it is not a model.
    append(
        &path,
        &[
            assistant("claude-opus-5-5"),
            assistant("claude-fable-5-2"),
            assistant("<synthetic>"),
        ],
    );
    assert_eq!(label_of(&room, sid), "Claude Code (Fable)");
    // The session switches model: newer lines win on the next read, no stored copy.
    append(
        &path,
        &[assistant("claude-opus-5-5"), assistant("claude-opus-5-5")],
    );
    assert_eq!(label_of(&room, sid), "Claude Code (Opus)");
}

#[test]
fn a_claude_peer_with_no_model_source_shows_no_model() {
    let room = Room::new(true);
    let sid = "22222222-bbbb-4bbb-8bbb-nomodel00001";
    join_claude(&room, sid, NOW - 10.);
    assert_eq!(label_of(&room, sid), "Claude Code");
    // A transcript with no assistant entry is still no source.
    append(
        &transcript(&room, sid),
        &[json!({"type":"user","message":{"content":"hi"}}).to_string() + "\n"],
    );
    assert_eq!(label_of(&room, sid), "Claude Code");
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

use super::*;
use crate::bridge::item::{ItemKind, Origin, Provider, Trust};
use crate::bridge::store::{self, BridgeStore, PublishRequest};
use crate::bridge::{scope, team};

const RECALL_OFF_CHILD: &str = "CSR_TEST_PROMPT_RECALL_OFF_CHILD";
const RECALL_OFF_TEST: &str =
    "hooks::prompt_transport::dispatch_tests::prompt_submit_recall_off_gives_no_block_and_keeps_bridge_notes";

fn ask(cwd: &Path) -> HookInput {
    HookInput {
        prompt: Some("fix the queue serialization race".into()),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        session_id: Some("current".into()),
        ..Default::default()
    }
}

/// A daemon that answers one prompt with a block of past work.
async fn answer_once(bound: BoundSocket) {
    use tokio::io::AsyncReadExt;
    let (mut stream, _) = bound.listener.accept().await.unwrap();
    read_frame(&mut stream).await.unwrap();
    let response = Response {
        version: VERSION,
        injection: "PAST WORK".into(),
        reason: Some(DecisionReason::OnTopic),
    };
    write_frame(&mut stream, &serde_json::to_vec(&response).unwrap())
        .await
        .unwrap();
    let _ = stream.read_u8().await;
}

/// A prompt's answer from `dir`, with a daemon there that has past work to give.
async fn recall(dir: &Path) -> (Option<String>, Transport) {
    let daemon = tokio::spawn(answer_once(BoundSocket::bind(dir).unwrap()));
    let db = dir.join("csr-engine.db");
    let answer = resolve(&db, dir, ask(dir), Instant::now(), |_| true).await;
    daemon.abort();
    answer
}

#[tokio::test]
async fn prompt_submit_recall_left_on_gives_the_daemon_block() {
    if std::env::var_os("CSR_NO_PROMPT_RECALL").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (block, transport) = recall(dir.path()).await;
    assert_eq!(block.as_deref(), Some("PAST WORK"));
    assert_eq!(transport, Transport::Socket);
}

/// The switch is read from the process environment, so it is tested in a
/// process of its own: setting it here would reach the tests beside this one.
#[tokio::test]
async fn prompt_submit_recall_off_gives_no_block_and_keeps_bridge_notes() {
    if std::env::var_os(RECALL_OFF_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", RECALL_OFF_TEST, "--nocapture"])
            .env(RECALL_OFF_CHILD, "1")
            .env("CSR_NO_PROMPT_RECALL", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }

    // With a daemon that has a block, and with no daemon (the fallback path).
    let dir = tempfile::tempdir().unwrap();
    let (block, transport) = recall(dir.path()).await;
    assert_eq!(block, None);
    assert_eq!(transport.label(), "skipped", "not counted as a timeout");
    let alone = tempfile::tempdir().unwrap();
    let db = alone.path().join("csr-engine.db");
    let (block, transport) = resolve(&db, alone.path(), ask(alone.path()), Instant::now(), |_| {
        true
    })
    .await;
    assert_eq!(block, None);
    assert_eq!(transport.label(), "skipped");

    // A peer's Bridge note still arrives with the prompt.
    let repo = alone.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let keep = alone.path().join("csr-companion");
    scope::set_enabled(&keep, true, "fixture", &[Provider::Claude, Provider::Codex]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let (room, worktree) = scope::resolve_room_in(&keep, &repo, deadline).unwrap();
    let notes = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: worktree.clone(),
    };
    let peer = origin(Provider::Codex, "peer");
    for member in [&origin(Provider::Claude, "current"), &peer] {
        store::explicit_join(&notes, &room, member, None, now).unwrap();
    }
    let note = PublishRequest {
        room,
        origin: peer,
        // A blocker is pushed with a prompt; a routine decision waits to be pulled.
        kind: ItemKind::Blocker,
        summary: "The export moved to a new file.".into(),
        data: serde_json::json!({}),
        to: None,
        body: None,
        enforce_body_cap: true,
        trust: Trust::Observed,
        event_key: "recall-off-note".into(),
        caused_by: None,
        observed_at: now,
        ttl_secs: None,
    };
    let prompt = |at: f64| {
        let mut out = Vec::new();
        crate::bridge::claude::deliver_on_prompt_at(&keep, &ask(&repo), &mut out, at);
        String::from_utf8(out).unwrap()
    };
    // The session's first prompt carries the room brief; a note goes with a later one.
    let brief = prompt(now);
    assert!(brief.contains("CSR BRIDGE room brief"), "{brief}");
    notes.publish(note, None).unwrap();
    let out = prompt(now + 1.0);
    assert!(out.contains("The export moved to a new file."), "{out}");
}

#[test]
fn slash_prompt_outside_a_room_reads_zero_transcript_bytes() {
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join(".claude-self-reflect/csr-engine.db");
    let keep = crate::bridge::claude::keep_for_db(&db);
    scope::set_enabled(&keep, true, "fixture", &[Provider::Claude]).unwrap();
    let project = home.path().join(".claude/projects/solo");
    std::fs::create_dir_all(&project).unwrap();
    let path = project.join("session.jsonl");
    std::fs::write(&path, vec![b' '; 300 * 1024]).unwrap();
    let input = HookInput {
        prompt: Some("/help".into()),
        session_id: Some("session".into()),
        cwd: Some(home.path().display().to_string()),
        transcript_path: Some(path.display().to_string()),
        ..Default::default()
    };
    team::reset_transcript_counters();
    assert!(dispatched_names(&db, &keep, &input).is_none());
    assert_eq!(team::transcript_counters(), (0, 0, 0));
    // The same fixture counts the bounded read when the viewer's name is requested.
    crate::bridge::claude::prompt_names(&keep, &input).claude("session", Default::default());
    assert!(team::transcript_counters().2 >= 256 * 1024);
}

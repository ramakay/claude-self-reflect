use super::*;

struct CompactIdentityHerdr {
    socket: PathBuf,
    inherited_pane: String,
    agents: Vec<Value>,
}

impl crate::bridge::pane_seat::Herdr for CompactIdentityHerdr {
    fn env(&self, name: &str) -> Option<String> {
        match name {
            "HERDR_PANE_ID" => Some(self.inherited_pane.clone()),
            "HERDR_SOCKET_PATH" => Some(self.socket.display().to_string()),
            _ => None,
        }
    }

    fn sockets(&self) -> Vec<PathBuf> {
        vec![self.socket.clone()]
    }

    fn run(&self, _socket: &Path, args: &[&str]) -> Option<String> {
        (args == ["agent", "list"])
            .then(|| json!({"result":{"agents":self.agents.clone()}}).to_string())
    }
}

#[test]
fn main_rollout_turn_aborted_ends_the_open_turn_without_a_new_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let origin = Origin {
        provider: Provider::Codex,
        session: uuid::Uuid::new_v4().to_string(),
        worktree,
    };
    let now = store::now_secs().floor();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(&db, &room, &origin, None, now).unwrap();
    let codex_home = tmp.path().join("codex");
    let sessions = codex_home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-aborted.jsonl");
    let append = |record: Value| {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&rollout)
            .unwrap();
        writeln!(file, "{record}").unwrap();
    };
    append(
        json!({"type":"session_meta","payload":{"id":origin.session,"cwd":repo,"source":"cli"}}),
    );
    append(
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"interrupted","started_at":now}}),
    );
    tail_once_with_writer(&keep, &codex_home, now, |_, _, _| false).unwrap();
    assert_eq!(
        db.open_turn_key(&room, &origin.session).unwrap().as_deref(),
        Some("interrupted")
    );
    append(json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"interrupted"}}));
    tail_once_with_writer(&keep, &codex_home, now + 1., |_, _, _| false).unwrap();
    assert_eq!(db.open_turn_key(&room, &origin.session).unwrap(), None);
    let ended: Option<f64> = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT ended_at FROM bridge_turns WHERE session = ?1 AND key = 'interrupted'",
                [&origin.session],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(ended, Some(now + 1.));
}

#[test]
fn post_compact_refresh_binds_current_thread_despite_other_inherited_pane() {
    use crate::bridge::{
        item::{Origin, Provider},
        pane_binding,
        store::{self, explicit_join, BridgeStore},
    };

    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let caller_sid = "01a2be52";
    let other_sid = "01a2c9be";
    for sid in [caller_sid, other_sid] {
        explicit_join(
            &db,
            &room,
            &Origin {
                provider: Provider::Codex,
                session: sid.into(),
                worktree: worktree.clone(),
            },
            None,
            100.,
        )
        .unwrap();
    }
    let rollout = repo.join("rollout-current.jsonl");
    fs::write(
        &rollout,
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":{
                "id": caller_sid, "cwd": repo, "originator": "codex-tui"
            }})
        ),
    )
    .unwrap();
    let herdr = CompactIdentityHerdr {
        socket: tmp.path().join("herdr.sock"),
        inherited_pane: "w1D:p1".into(),
        agents: vec![
            json!({
                "agent":"codex", "pane_id":"w13:p1", "terminal_id":"term-w13",
                "cwd":repo, "agent_session":{"agent":"codex","kind":"id",
                    "source":"herdr:codex","value":caller_sid}
            }),
            json!({
                "agent":"codex", "pane_id":"w1D:p1", "terminal_id":"term-w1D",
                "cwd":repo, "agent_session":{"agent":"codex","kind":"id",
                    "source":"herdr:codex","value":other_sid}
            }),
        ],
    };
    let input = CodexHookInput {
        session_id: Some(caller_sid.into()),
        transcript_path: Some(rollout.display().to_string()),
        cwd: Some(repo.display().to_string()),
        ..Default::default()
    };

    refresh_codex_binding_after_compact(&keep, "post-compact", &input, Some(&herdr), 101.);

    let binding = pane_binding::get(&db, caller_sid).unwrap().unwrap();
    assert_eq!(binding.pane_id, "w13:p1");
    assert!(pane_binding::get(&db, other_sid).unwrap().is_none());
    refresh_codex_binding_after_compact(&keep, "pre-compact", &input, Some(&herdr), 102.);
    assert_eq!(
        pane_binding::get(&db, caller_sid).unwrap().unwrap(),
        binding
    );
}

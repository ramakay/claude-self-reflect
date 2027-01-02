//! Release bar T1.6: the room's team, and the names it is told by.
use super::*;
use crate::bridge::item::Origin;
use crate::companion::render::observation::{self, ObsCard, PopupAt};
use serde_json::json;

const CLAUDE: &str = "4c1d2b7e-0000-4000-8000-00000000a1b2";
const CODEX: &str = "01a22d07-d1f6-76e2-bf7d-2da41682925c";
const AGY: &str = "ad14f22b-1111-4000-8000-000000000003";

/// A temp home with the bridge on: `(dir, keep)`.
fn home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join(".claude-self-reflect/csr-companion");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(
        keep.join("bridge.json"),
        r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
    )
    .unwrap();
    (dir, keep)
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// An agy summaries database with the real table's name columns.
fn agy_db(home: &Path, rows: &[(&str, &str, &str)]) {
    let path = home.join(".gemini/antigravity-cli/conversation_summaries.db");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS conversation_summaries (
            conversation_id text, title text NOT NULL DEFAULT '', agent_name text NOT NULL
            DEFAULT '', status text NOT NULL DEFAULT '', PRIMARY KEY (conversation_id))",
    )
    .unwrap();
    for (id, title, agent) in rows {
        conn.execute(
            "INSERT OR REPLACE INTO conversation_summaries (conversation_id, title, agent_name)
             VALUES (?1, ?2, ?3)",
            [id, title, agent],
        )
        .unwrap();
    }
}

fn origin(provider: Provider, session: &str) -> Origin {
    Origin {
        provider,
        session: session.into(),
        worktree: "/repo/claude-self-reflect".into(),
    }
}

#[test]
fn milestone_t1_6_team_sheet_lists_room_and_copies_ids() {
    let (dir, keep) = home();
    let home = dir.path();
    write(
        &home.join(".claude/sessions/4242.json"),
        &json!({"pid": 4242, "sessionId": CLAUDE, "name": "anukriti-campaigns-88"}).to_string(),
    );
    write(
        &home.join(".codex/session_index.jsonl"),
        &format!(
            "{}\n{}\n",
            json!({"id": CODEX, "thread_name": "Explain CSR bridge", "updated_at": "x"}),
            json!({"id": CODEX, "thread_name": "astra-01a2", "updated_at": "y"})
        ),
    );
    agy_db(home, &[(AGY, "oner-kf", "")]);
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    for (provider, sid) in [
        (Provider::Agy, AGY),
        (Provider::Claude, CLAUDE),
        (Provider::Codex, CODEX),
    ] {
        store::explicit_join(&db, "room", &origin(provider, sid), None, now).unwrap();
    }
    let lead = origin(Provider::Codex, CODEX);
    write(
        &keep
            .join("bridge-leads")
            .join(blake3::hash(b"room").to_hex().as_str()),
        &json!({
            "lead": lead, "since": now - 60., "ended": false, "closing_note": "",
            "info": {"origin": lead, "harness": "Codex", "model": "gpt-6-astra",
                     "role": "lead", "label": "Codex (Astra)"},
            "handoff": "", "pending": false, "launchers": {}
        })
        .to_string(),
    );
    write(
        &keep.join("usage").join(format!("{CLAUDE}.json")),
        &json!({"at": now, "context": {"tokens": 124000, "window": 200000}}).to_string(),
    );
    // The agy session is a bridge run: the sheet calls it a worker and names the run.
    let run = "c1fe198e-0000-5000-8000-000000000001";
    write(
        &keep.join("bridge-control").join(run).join("state.json"),
        &json!({
            "id": run, "lane": "neon", "worktree": "/repo/claude-self-reflect",
            "directory": keep.join("bridge-control").join(run), "label": "oner-s1",
            "room": "room", "lead": lead, "task_key": "stage-1", "conversation": AGY,
            "provider": "agy", "model": "gemini-4-neon-high", "created": now - 300.,
            "pid": 0, "start": 0, "argv": "", "state": "starting", "detail": "",
            "last_item": "", "grants": [], "before": [], "after": [], "attempt": 1
        })
        .to_string(),
    );
    let viewer = Viewer {
        session: CLAUDE,
        ..Viewer::default()
    };
    let team = roster(&keep, &db, "room", viewer, now).unwrap();
    let names: Vec<(&str, &str, &str, bool)> = team
        .iter()
        .map(|m| (m.name.as_str(), m.provider.as_str(), m.role.as_str(), m.you))
        .collect();
    assert_eq!(
        names,
        [
            ("astra-01a2", "codex", "lead", false),
            ("anukriti-campaigns-88", "claude", "peer", true),
            ("oner-kf", "agy", "worker", false),
        ],
        "lead first, then you, then the rest"
    );
    let worker_run = team[2]
        .run
        .as_ref()
        .expect("a bridge run carries its RunRef");
    assert_eq!(
        (worker_run.id.as_str(), worker_run.label.as_str()),
        (run, "oner-s1")
    );
    assert_eq!(team[2].state, "running");
    assert_eq!(team[0].model, "Astra");
    assert_eq!(team[1].ctx_label(), "ctx 62%");
    assert_eq!(team[2].ctx_label(), "ctx --");
    assert_eq!(team[1].role_word(), "you");

    // `c` on the sheet copies a header line, then one line per session, with the full id and
    // the address that reaches it: the SendMessage name for Claude, the bridge id otherwise.
    let copy = copy_text(&team);
    let lines: Vec<&str> = copy.lines().collect();
    assert_eq!(
        lines,
        [
            "name\tvendor\trole\tsession-id\taddress (use this column to reach the session)\treach-with".to_owned(),
            format!("astra-01a2\tCodex\tlead\t{CODEX}\t{CODEX}\tcsr_bridge_publish to=<address>"),
            format!("anukriti-campaigns-88\tClaude\tyou\t{CLAUDE}\tanukriti-campaigns-88\tSendMessage"),
            format!("oner-kf\tagy\tworker\t{AGY}\t{AGY}\tcsr_bridge_publish to=<address>"),
        ]
    );
    assert!(
        lines.iter().all(|l| l.split('\t').count() == 6),
        "every row has six tab-separated columns: {lines:?}"
    );
    // The pane's sheet is the Bridge popup's team item: its title, rows and `c` text.
    let item = crate::companion::bridge_view::team_item(&team);
    let at = PopupAt {
        card: ObsCard::Bridge,
        index: 0,
        copied: false,
        note: None,
        scroll: 0,
    };
    let detail = observation::detail(std::slice::from_ref(&item), at).unwrap();
    assert_eq!(detail.heading, "Team");
    assert_eq!(detail.copy, copy);
    let view = crate::companion::bridge_view::team_view(&item);
    let headings: Vec<&str> = view.sections.iter().map(|s| s.heading.as_str()).collect();
    assert_eq!(headings, ["astra-01a2", "anukriti-campaigns-88", "oner-kf"]);
    assert_eq!(view.sections[1].meta, "you");
    assert_eq!(view.sections[2].meta, "worker");
    for (section, sid) in view.sections.iter().zip([CODEX, CLAUDE, AGY]) {
        assert!(
            section
                .rows
                .iter()
                .any(|r| r.text.starts_with(&format!("id {sid}"))),
            "{sid}: {:?}",
            section.rows
        );
    }
    assert!(
        view.sections[2]
            .rows
            .iter()
            .any(|r| r.text == format!("id {AGY} · run oner-s1 {run}")),
        "the worker row names its run: {:?}",
        view.sections[2].rows
    );

    // The brief's data names the same team.
    let brief = crate::bridge::brief::view(
        &keep,
        &db,
        "room",
        &origin(Provider::Claude, CLAUDE),
        store::Mode::Interactive,
        now,
    )
    .unwrap()
    .expect("a room with peers gets a brief");
    assert_eq!(brief.team, team);

    let title_receipt = codex_lead_title(&keep, "room").unwrap();
    assert_eq!(title_receipt, (CODEX.into(), Some("astra-01a2".into())));
    let renamed = "Review the completed handoff";
    write(
        &home.join(".codex/session_index.jsonl"),
        &format!(
            "{}\n{}\n",
            json!({"id": CODEX, "thread_name": renamed}),
            json!({"id": "old-lead", "thread_name": "Stale handoff title"})
        ),
    );
    assert_eq!(
        codex_lead_title(&keep, "room"),
        Some((CODEX.into(), Some(renamed.into())))
    );
    let team = roster(&keep, &db, "room", viewer, now).unwrap();
    assert_eq!(team[0].name, renamed);
    assert_eq!(team.iter().find(|m| m.you).unwrap().session, CLAUDE);
}

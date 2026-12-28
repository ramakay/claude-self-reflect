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

/// `build` needs no disk: a run's worker carries its `RunRef`, a lead outside the peers is
/// still the lead, and an ended run stays marked ended.
#[test]
fn roster_build_is_pure_and_marks_workers() {
    let run = |id: &str, session: &str, live: bool| RunRow {
        run: RunRef {
            id: id.into(),
            label: format!("Worker {id}"),
            lane: "sol".into(),
            task_item: Some(format!("b1_{id}")),
        },
        provider: Provider::Codex,
        session: session.into(),
        worktree: "/repo/wt".into(),
        model: "gpt-6-sol".into(),
        live,
    };
    let input = RosterInput {
        peers: vec![],
        lead: Some((origin(Provider::Codex, CODEX), Some("gpt-6-astra".into()))),
        runs: vec![run("r1", "w1", true), run("r2", "w2", false)],
        busy: HashSet::from(["w1".to_owned()]),
    };
    let facts = |p: Provider, s: &str, _: Titles<'_>| Facts {
        name: fallback_name(p, s),
        name_source: "fallback",
        ..Facts::default()
    };
    let viewer = Viewer {
        session: CLAUDE,
        ..Viewer::default()
    };
    let team = build(&input, viewer, &facts);
    let rows: Vec<(&str, &str, &str, bool)> = team
        .iter()
        .map(|m| (m.name.as_str(), m.role.as_str(), m.state.as_str(), m.you))
        .collect();
    assert_eq!(
        rows,
        [
            ("codex-925c", "lead", "idle", false),
            ("claude-4c1d", "peer", "idle", true),
            ("Worker r1", "worker", "running", false),
            ("Worker r2", "worker", "ended", false),
        ]
    );
    assert_eq!(team[2].model, "Sol");
    assert_eq!(
        team[2].run.as_ref().unwrap().task_item.as_deref(),
        Some("b1_r1")
    );
}

#[test]
fn milestone_t1_6_names_fall_back_when_registry_missing() {
    let (dir, _keep) = home();
    let home = dir.path();
    let none = Titles::default();
    // Nothing on disk: every vendor falls back to its short id name.
    assert_eq!(
        name_of(home, Provider::Claude, CLAUDE, none),
        ("claude-4c1d".to_owned(), "fallback")
    );
    assert_eq!(
        name_of(home, Provider::Codex, CODEX, none),
        ("codex-925c".to_owned(), "fallback")
    );
    // Codex ids are UUIDv7: two sessions of the same days share their first characters, so the
    // name takes the random tail. Claude and agy keep the first four.
    assert_eq!(
        fallback_name(Provider::Codex, "01a225b0-aaaa-76e2-bf7d-2da41682d1c3"),
        "codex-d1c3"
    );
    assert_eq!(
        fallback_name(Provider::Codex, "01a21dce-bbbb-7f01-9a44-0123456789ab"),
        "codex-89ab"
    );
    assert_eq!(fallback_name(Provider::Codex, "w1"), "codex-w1");
    assert_eq!(
        name_of(home, Provider::Agy, AGY, none),
        ("agy-ad14".to_owned(), "fallback")
    );
    // Claude: the `/rename` title, then the ai-title, before the short id.
    let titles = Titles {
        rename: Some("my-renamed"),
        ai_title: Some("Fix the header"),
    };
    assert_eq!(
        name_of(home, Provider::Claude, CLAUDE, titles),
        ("my-renamed".to_owned(), "rename")
    );
    let ai = Titles {
        rename: Some("  "),
        ai_title: Some("Fix the header"),
    };
    assert_eq!(
        name_of(home, Provider::Claude, CLAUDE, ai),
        ("Fix the header".to_owned(), "ai_title")
    );
    // A registry file in a shape we do not know is a miss, counted once, and falls back.
    write(
        &home.join(".claude/sessions/77.json"),
        &json!({"pid": 77, "session": CLAUDE, "title": "renamed field"}).to_string(),
    );
    write(&home.join(".claude/sessions/78.json"), "not json");
    write(&home.join(".claude/sessions/79.key"), "ignored");
    assert_eq!(name_of(home, Provider::Claude, CLAUDE, ai).1, "ai_title");
    let claude_dir = home.join(".claude");
    assert_eq!(new_claude_name_misses(&claude_dir), 2);
    assert_eq!(new_claude_name_misses(&claude_dir), 0, "a miss counts once");
    // Codex: an index without this thread; agy: a row with empty names (as real rows often are).
    write(
        &home.join(".codex/session_index.jsonl"),
        &format!("{}\nnot json\n", json!({"id": "other", "thread_name": "x"})),
    );
    assert_eq!(name_of(home, Provider::Codex, CODEX, none).1, "fallback");
    agy_db(home, &[(AGY, "", ""), ("other-agy", "", "neon-worker")]);
    assert_eq!(name_of(home, Provider::Agy, AGY, none).1, "fallback");
    assert_eq!(
        name_of(home, Provider::Agy, "other-agy", none),
        ("neon-worker".to_owned(), "agent_name")
    );
    // The pane's own session with the bridge off is still named, from its titles.
    let me = solo(
        home,
        Viewer {
            session: CLAUDE,
            titles: ai,
            ctx_percent: None,
            provider: None,
        },
    );
    assert_eq!((me.name.as_str(), me.you), ("Fix the header", true));
    assert_eq!(me.ctx_label(), "ctx --");
}

/// The copied roster names the address per session: a registry name for Claude, else the exact
/// session id `csr_bridge_publish` takes as `to`. A Claude session with no registry name (a
/// `/rename` or ai-title name is display-only) falls back to the bridge address.
#[test]
fn copy_text_gives_every_row_an_address() {
    let member = |name: &str, provider: &str, session: &str, send: Option<&str>| TeamMember {
        name: name.into(),
        provider: provider.into(),
        session: session.into(),
        role: ROLE_PEER.into(),
        send_name: send.map(str::to_owned),
        ..TeamMember::default()
    };
    let team = [
        member("csr-engine-3b", "claude", CLAUDE, Some("csr-engine-3b")),
        member(
            "Fix the header",
            "claude",
            "5e5e0000-1111-4000-8000-000000000009",
            None,
        ),
        member("codex-925c", "codex", CODEX, None),
        member("neon-ad14", "agy", AGY, None),
        TeamMember {
            run: Some(RunRef {
                id: "run-1".into(),
                label: "oner-s1".into(),
                lane: "neon".into(),
                task_item: None,
            }),
            ..member("oner-s1", "agy", "run-1", None)
        },
    ];
    let copy = copy_text(&team);
    let lines: Vec<Vec<&str>> = copy.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines.len(), 6, "a header and five rows: {copy:?}");
    assert!(
        lines[0][4].contains("address") && lines[0][4].contains("use this column"),
        "the header says which column reaches the session: {:?}",
        lines[0]
    );
    let addresses: Vec<(&str, &str)> = lines[1..].iter().map(|l| (l[4], l[5])).collect();
    assert_eq!(
        addresses,
        [
            ("csr-engine-3b", "SendMessage"),
            (
                "5e5e0000-1111-4000-8000-000000000009",
                "csr_bridge_publish to=<address>"
            ),
            (CODEX, "csr_bridge_publish to=<address>"),
            (AGY, "csr_bridge_publish to=<address>"),
            ("", "none yet (the run has no session id)"),
        ]
    );
    assert!(lines.iter().all(|l| l.len() == 6), "{lines:?}");
}

#[test]
fn dream_name_round_trip_and_sanitizes_on_store_and_read() {
    use crate::companion::paths::Paths;
    use std::os::unix::fs::PermissionsExt;

    let (dir, keep) = home();
    let home = dir.path();
    let paths = Paths::new(home.to_path_buf());
    let sid = "55550000-1111-4000-8000-000000000001";

    // Rejects invalid session ids and malformed names without writing a file.
    assert!(!write_dream_name(&keep, "../escape", "Valid name", 1_700_000_000.).unwrap());
    assert!(!write_dream_name(&keep, sid, "[[CSR:BRIDGE]]", 1_700_000_000.).unwrap());
    assert!(!write_dream_name(&keep, sid, &"x".repeat(DREAM_NAME_MAX_CHARS + 1), 1.).unwrap());
    let path = keep.join(DREAM_NAMES_FOLDER).join(format!("{sid}.json"));
    assert!(!path.exists());

    // Saving a look or dream record via companion::dreams::keep writes <keep>/session-names/<sid>.json.
    crate::companion::dreams::keep(
        &paths,
        &json!({
            "kind": "look",
            "session": sid,
            "outcome": "none",
            "at": 1_700_000_123.,
            "session_name": "  Masthead name work  ",
        }),
    )
    .unwrap();
    assert!(path.is_file());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(stored["name"], "Masthead name work");
    assert_eq!(stored["at"], 1_700_000_123);
    assert_eq!(
        dream_session_name(home, sid).as_deref(),
        Some("Masthead name work")
    );

    // A new name is held (`work_name::offer`): one record 5 minutes on keeps the old name; a
    // second record that agrees 30 minutes after the first replaces it, and the cached read
    // follows.
    let dream = |at: f64| {
        crate::companion::dreams::keep(
            &paths,
            &json!({
                "kind": "dream",
                "id": "dream:1",
                "line": "What if?",
                "session": sid,
                "at": at,
                "session_name": "Bridge team display",
            }),
        )
        .unwrap();
    };
    dream(1_700_000_456.);
    assert_eq!(
        dream_session_name(home, sid).as_deref(),
        Some("Masthead name work")
    );
    dream(1_700_002_300.);
    assert_eq!(
        dream_session_name(home, sid).as_deref(),
        Some("Bridge team display")
    );

    // Tampered/corrupt/overlong/marker files on disk are dropped on read.
    for bad in [
        "not json".to_string(),
        json!({"name": "bad\nline", "at": 1}).to_string(),
        json!({"name": "bad\x07ctrl", "at": 1}).to_string(),
        json!({"name": "[[CSR:DREAM]]", "at": 1}).to_string(),
        json!({"name": "y".repeat(DREAM_NAME_MAX_CHARS + 1), "at": 1}).to_string(),
    ] {
        std::fs::write(&path, bad).unwrap();
        assert_eq!(dream_session_name(home, sid), None);
    }
}

#[test]
fn name_of_order_registry_and_rename_beat_dream_and_dream_beats_fallback() {
    use crate::companion::paths::Paths;

    let (dir, keep) = home();
    let home = dir.path();
    let paths = Paths::new(home.to_path_buf());
    let none = Titles::default();
    let claude_sid = "66660000-1111-4000-8000-000000000001";
    let codex_sid = "01a29999-d1f6-76e2-bf7d-2da41682abcd";
    let agy_sid = "77770000-1111-4000-8000-000000000001";

    for (sid, name) in [
        (claude_sid, "Claude dream title"),
        (codex_sid, "Codex dream title"),
        (agy_sid, "Agy dream title"),
    ] {
        assert!(write_dream_name(&keep, sid, name, 1_700_000_000.).unwrap());
    }

    // Dream beats fallback for all three providers when no higher source is present.
    assert_eq!(
        name_of(home, Provider::Claude, claude_sid, none),
        ("Claude dream title".to_owned(), "dream")
    );
    assert_eq!(
        name_of(home, Provider::Codex, codex_sid, none),
        ("Codex dream title".to_owned(), "dream")
    );
    assert_eq!(
        name_of(home, Provider::Agy, agy_sid, none),
        ("Agy dream title".to_owned(), "dream")
    );

    // Claude ai_title and /rename beat dream; registry beats everything.
    let ai_only = Titles {
        rename: None,
        ai_title: Some("AI title"),
    };
    assert_eq!(
        name_of(home, Provider::Claude, claude_sid, ai_only),
        ("AI title".to_owned(), "ai_title")
    );
    let renamed = Titles {
        rename: Some("Manual rename"),
        ai_title: Some("AI title"),
    };
    assert_eq!(
        name_of(home, Provider::Claude, claude_sid, renamed),
        ("Manual rename".to_owned(), "rename")
    );
    write(
        &home.join(".claude/sessions/9001.json"),
        &json!({"pid": 9001, "sessionId": claude_sid, "name": "csr-engine-9b"}).to_string(),
    );
    assert_eq!(
        name_of(home, Provider::Claude, claude_sid, renamed),
        ("csr-engine-9b".to_owned(), "registry")
    );

    // Codex thread_name beats dream; agy title / agent_name beat dream.
    // Use a distinct agy session id because `agy_title` caches misses for `AGY_KEEP` (30s).
    write(
        &home.join(".codex/session_index.jsonl"),
        &format!(
            "{}\n",
            json!({"id": codex_sid, "thread_name": "Codex thread"})
        ),
    );
    assert_eq!(
        name_of(home, Provider::Codex, codex_sid, none),
        ("Codex thread".to_owned(), "thread_name")
    );
    let agy_titled_sid = "77770000-1111-4000-8000-000000000002";
    assert!(write_dream_name(&keep, agy_titled_sid, "Agy dream title 2", 1_700_000_000.).unwrap());
    agy_db(home, &[(agy_titled_sid, "Agy explicit title", "")]);
    assert_eq!(
        name_of(home, Provider::Agy, agy_titled_sid, none),
        ("Agy explicit title".to_owned(), "title")
    );

    // attach_team upgrades "dream" to "rename" when the pane's own transcript carries /rename.
    let claude_dream_only = "66660000-1111-4000-8000-000000000002";
    assert!(write_dream_name(&keep, claude_dream_only, "Dream pane name", 1_700_000_000.).unwrap());
    let mut comp = crate::companion::render::instrument::Composition::build(
        &json!({}),
        &json!({"id": claude_dream_only}),
        1_800_000_000.,
    );
    comp.bridge.team = vec![TeamMember {
        name: "Dream pane name".into(),
        name_source: "dream".into(),
        provider: "claude".into(),
        session: claude_dream_only.into(),
        role: ROLE_PEER.into(),
        you: true,
        state: "busy".into(),
        ..TeamMember::default()
    }];
    crate::companion::bridge_view::attach_team(
        &mut comp,
        &paths,
        claude_dream_only,
        &json!({"id": claude_dream_only, "custom_title": "User renamed session"}),
    );
    let me = comp.bridge.team.iter().find(|m| m.you).unwrap();
    assert_eq!(me.name, "User renamed session");
    assert_eq!(me.name_source, "rename");
}

#[test]
fn dream_name_is_display_only_and_copy_tsv_address_is_unchanged() {
    let (dir, keep) = home();
    let home = dir.path();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let claude_reg = "88880000-1111-4000-8000-000000000001";
    let claude_dream = "88880000-1111-4000-8000-000000000002";
    let codex_dream = "01a28888-d1f6-76e2-bf7d-2da41682ef01";
    let agy_dream = "88880000-1111-4000-8000-000000000003";

    write(
        &home.join(".claude/sessions/8181.json"),
        &json!({"pid": 8181, "sessionId": claude_reg, "name": "csr-engine-3b"}).to_string(),
    );
    for (provider, sid) in [
        (Provider::Claude, claude_reg),
        (Provider::Claude, claude_dream),
        (Provider::Codex, codex_dream),
        (Provider::Agy, agy_dream),
    ] {
        store::explicit_join(&db, "room", &origin(provider, sid), None, now).unwrap();
    }

    let viewer = Viewer {
        session: claude_reg,
        ..Viewer::default()
    };
    let before = roster(&keep, &db, "room", viewer, now).unwrap();
    let copy_before = copy_text(&before);

    // Writing a dream name on a registry-named Claude session does not change its name or TSV.
    assert!(write_dream_name(&keep, claude_reg, "Ignored dream label", now).unwrap());
    assert_eq!(
        copy_text(&roster(&keep, &db, "room", viewer, now).unwrap()),
        copy_before
    );

    // Writing dream names on the remaining sessions changes display name only, never address/send_name.
    assert!(write_dream_name(&keep, claude_dream, "Dream Claude peer", now).unwrap());
    assert!(write_dream_name(&keep, codex_dream, "Dream Codex peer", now).unwrap());
    assert!(write_dream_name(&keep, agy_dream, "Dream Agy peer", now).unwrap());

    let team = roster(&keep, &db, "room", viewer, now).unwrap();
    for m in &team {
        if m.session == claude_reg {
            assert_eq!(m.name, "csr-engine-3b");
            assert_eq!(m.name_source, "registry");
            assert_eq!(m.send_name.as_deref(), Some("csr-engine-3b"));
            assert_eq!(m.address(), ("csr-engine-3b", REACH_SEND_MESSAGE));
        } else {
            assert_eq!(m.name_source, "dream");
            assert_eq!(m.send_name, None);
            assert_eq!(m.address(), (m.session.as_str(), REACH_BRIDGE));
        }
    }

    let copy = copy_text(&team);
    let rows: Vec<Vec<&str>> = copy.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|cols| cols.len() == 6));
    assert_eq!(
        rows[0],
        [
            "name",
            "vendor",
            "role",
            "session-id",
            "address (use this column to reach the session)",
            "reach-with",
        ]
    );
    let mut cols_3_4_5: Vec<(&str, &str, &str)> =
        rows[1..].iter().map(|c| (c[3], c[4], c[5])).collect();
    cols_3_4_5.sort();
    let mut expected = [
        (claude_reg, "csr-engine-3b", "SendMessage"),
        (
            claude_dream,
            claude_dream,
            "csr_bridge_publish to=<address>",
        ),
        (codex_dream, codex_dream, "csr_bridge_publish to=<address>"),
        (agy_dream, agy_dream, "csr_bridge_publish to=<address>"),
    ];
    expected.sort();
    assert_eq!(cols_3_4_5, expected);

    // Team sheet still shows the full UUID under every dream-named heading.
    let item = crate::companion::bridge_view::team_item(&team);
    let view = crate::companion::bridge_view::team_view(&item);
    assert!(view.sections.iter().any(|s| s.heading == "Dream Codex peer"
        && s.rows.iter().any(|r| r.text == format!("id {codex_dream}"))));
}

#[test]
fn team_sheet_draws_claude_address_under_dream_name() {
    let claude_dream_with_send = TeamMember {
        name: "Masthead name research".into(),
        name_source: "dream".into(),
        provider: "claude".into(),
        model: "Opus".into(),
        session: CLAUDE.into(),
        role: ROLE_PEER.into(),
        you: true,
        ctx_percent: Some(62),
        state: "busy".into(),
        send_name: Some("csr-engine-3b".into()),
        ..TeamMember::default()
    };
    let claude_dream_no_send = TeamMember {
        send_name: None,
        you: false,
        ..claude_dream_with_send.clone()
    };
    let claude_reg = TeamMember {
        name: "csr-engine-3b".into(),
        name_source: "registry".into(),
        ..claude_dream_with_send.clone()
    };
    let codex_dream = TeamMember {
        name: "Release 10.1.4 lead".into(),
        name_source: "dream".into(),
        provider: "codex".into(),
        model: "Astra".into(),
        session: CODEX.into(),
        role: ROLE_LEAD.into(),
        ctx_percent: None,
        state: "idle".into(),
        send_name: None,
        ..TeamMember::default()
    };
    let agy_dream = TeamMember {
        name: "Agy dream worker".into(),
        name_source: "dream".into(),
        provider: "agy".into(),
        model: "Neon".into(),
        session: AGY.into(),
        role: ROLE_WORKER.into(),
        ctx_percent: None,
        state: "running".into(),
        send_name: None,
        ..TeamMember::default()
    };

    let members = [
        claude_dream_with_send,
        claude_dream_no_send,
        claude_reg,
        codex_dream,
        agy_dream,
    ];
    let item = crate::companion::bridge_view::team_item(&members);
    assert_eq!(item["copy"], copy_text(&members));
    let view = crate::companion::bridge_view::team_view(&item);

    assert_eq!(
        view.sections[0].rows[0].text,
        "Claude · Opus · csr-engine-3b · ctx 62% · busy"
    );
    assert_eq!(
        view.sections[1].rows[0].text,
        "Claude · Opus · claude-4c1d · ctx 62% · busy"
    );
    assert_eq!(
        view.sections[2].rows[0].text,
        "Claude · Opus · ctx 62% · busy"
    );
    assert_eq!(
        view.sections[3].rows[0].text,
        "Codex · Astra · ctx -- · idle"
    );
    assert_eq!(view.sections[3].rows[1].text, format!("id {CODEX}"));
    assert_eq!(
        view.sections[4].rows[0].text,
        "agy · Neon · ctx -- · running"
    );
    assert_eq!(view.sections[4].rows[1].text, format!("id {AGY}"));
}

#[test]
fn claude_transcript_titles_cache_hits_and_tail_reads_appends() {
    use std::io::Write;

    let (_dir, keep) = home();
    let sid = "b1b20000-1111-4000-8000-000000000042";
    let proj = _dir.path().join(".claude/projects/repo");
    std::fs::create_dir_all(&proj).unwrap();
    let path = proj.join(format!("{sid}.jsonl"));

    let filler = format!("{}\n", json!({"type": "user", "text": "x".repeat(120)}));
    let mut initial = format!("{}\n", json!({"type": "custom-title", "customTitle": "v1"}));
    for _ in 0..64 {
        initial.push_str(&filler);
    }
    std::fs::write(&path, &initial).unwrap();

    // Cold read walks once and reads initial contents.
    reset_transcript_counters();
    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("v1".into()), None)
    );
    let (w1, r1, _) = transcript_counters();
    assert_eq!(w1, 1);
    assert_eq!(r1, 1);

    // Unchanged cache hit does zero directory walks and zero file reads.
    reset_transcript_counters();
    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("v1".into()), None)
    );
    let (w2, r2, b2) = transcript_counters();
    assert_eq!((w2, r2, b2), (0, 0, 0));

    // Appending a small custom-title reads only the new tail (no dir walk, <512 B).
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(
        f,
        "{}",
        json!({"type": "custom-title", "customTitle": "v2"})
    )
    .unwrap();
    f.flush().unwrap();
    drop(f);

    reset_transcript_counters();
    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("v2".into()), None)
    );
    let (w3, r3, b3) = transcript_counters();
    assert_eq!(w3, 0, "append hit must check cache before walking dir");
    assert_eq!(r3, 1);
    assert!(
        b3 > 0 && b3 < 512,
        "expected small tail read on append, got {b3} bytes"
    );

    // Appending >256 KiB caps the read to the trailing 256 KiB window.
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    for _ in 0..2300 {
        f.write_all(filler.as_bytes()).unwrap();
    }
    writeln!(
        f,
        "{}",
        json!({"type": "custom-title", "customTitle": "v3"})
    )
    .unwrap();
    f.flush().unwrap();
    drop(f);

    reset_transcript_counters();
    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("v3".into()), None)
    );
    let (w4, r4, b4) = transcript_counters();
    assert_eq!(w4, 0);
    assert_eq!(r4, 1);
    assert!(
        b4 <= 256 * 1024,
        "large append read must stay capped at 256 KiB, read {b4} bytes"
    );

    // Truncate/rewrite invalidates the offset cleanly.
    std::fs::write(
        &path,
        format!("{}\n", json!({"type": "custom-title", "customTitle": "v4"})),
    )
    .unwrap();
    reset_transcript_counters();
    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("v4".into()), None)
    );
    let (w5, r5, _) = transcript_counters();
    assert_eq!(w5, 0);
    assert_eq!(r5, 1);
}

#[test]
fn claude_transcript_tail_keeps_rename_at_exact_256kib_boundary() {
    let (dir, keep) = home();
    let proj = dir.path().join(".claude/projects/repo");
    std::fs::create_dir_all(&proj).unwrap();

    // The rename starts immediately after a newline at the start of the last 256 KiB.
    let sid = "c1c20000-1111-4000-8000-0000000000a1";
    let path = proj.join(format!("{sid}.jsonl"));
    let prefix_line = format!("{}\n", json!({"type": "user", "text": "p".repeat(100)}));
    let prefix = prefix_line.repeat(32);
    let rename_line = format!(
        "{}\n",
        json!({"type": "custom-title", "customTitle": "exact-boundary"})
    );
    let empty_pad_len = format!("{}\n", json!({"type": "user", "text": ""})).len();
    let pad_chunk = format!("{}\n", json!({"type": "user", "text": "z".repeat(100)}));
    let tail_rem = 256 * 1024 - rename_line.len();
    let full_chunks = (tail_rem - empty_pad_len) / pad_chunk.len();
    let last_z = tail_rem - full_chunks * pad_chunk.len() - empty_pad_len;
    let last_pad = format!("{}\n", json!({"type": "user", "text": "z".repeat(last_z)}));
    let mut content = String::with_capacity(prefix.len() + 256 * 1024);
    content.push_str(&prefix);
    content.push_str(&rename_line);
    for _ in 0..full_chunks {
        content.push_str(&pad_chunk);
    }
    content.push_str(&last_pad);
    assert_eq!(content.len(), prefix.len() + 256 * 1024);
    assert_eq!(content.as_bytes()[prefix.len() - 1], b'\n');
    std::fs::write(&path, &content).unwrap();

    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("exact-boundary".into()), None)
    );
}

#[test]
fn claude_transcript_tail_drops_cached_titles_on_file_replacement() {
    let (dir, keep) = home();
    let proj = dir.path().join(".claude/projects/repo");
    std::fs::create_dir_all(&proj).unwrap();
    let sid = "c1c20000-1111-4000-8000-0000000000b2";
    let path = proj.join(format!("{sid}.jsonl"));
    let initial = format!(
        "{}\n",
        json!({"type": "custom-title", "customTitle": "old-inode-title"})
    );
    std::fs::write(&path, &initial).unwrap();
    assert_eq!(
        claude_transcript_titles(&keep, sid),
        (Some("old-inode-title".into()), None)
    );

    let replacement = format!(
        "{}{}",
        format_args!(
            "{}\n",
            json!({"type": "user", "text": "fresh-1".repeat(20)})
        ),
        format_args!(
            "{}\n",
            json!({"type": "user", "text": "fresh-2".repeat(20)})
        ),
    );
    assert!(replacement.len() > initial.len());
    let tmp = proj.join(format!("{sid}.jsonl.tmp"));
    std::fs::write(&tmp, &replacement).unwrap();
    std::fs::rename(&tmp, &path).unwrap();

    assert_eq!(claude_transcript_titles(&keep, sid), (None, None));
}

#[test]
fn s4_model_label_claude_peer_follows_newer_transcript() {
    let (dir, keep) = home();
    let home = dir.path();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let t0 = 1_792_000_000.0; // 2026-10-14T17:46:40Z
    let now = t0 + 90.0;
    store::explicit_join(&db, "room", &origin(Provider::Claude, CLAUDE), None, now).unwrap();
    write(
        &keep.join("usage").join(format!("{CLAUDE}.json")),
        &json!({"at": t0, "model": {"id": "claude-opus-5-5"}}).to_string(),
    );
    write(
        &home.join(format!(".claude/projects/fixture/{CLAUDE}.jsonl")),
        &(json!({
            "type": "assistant",
            "timestamp": "2026-10-14T17:47:40Z",
            "message": { "role": "assistant", "model": "claude-fable-5-2", "content": [] }
        })
        .to_string()
            + "\n"),
    );
    let viewer = Viewer {
        session: CLAUDE,
        ..Viewer::default()
    };
    let team = roster(&keep, &db, "room", viewer, now).unwrap();
    assert_eq!(team.len(), 1);
    assert_eq!(team[0].model, "Fable");
}

#[test]
fn s4_review3_run_only_team_row_prefers_fresh_transcript_model() {
    let input = RosterInput {
        peers: vec![],
        lead: None,
        runs: vec![
            RunRow {
                run: RunRef {
                    id: "run-1".into(),
                    label: "worker one".into(),
                    lane: "fable".into(),
                    task_item: None,
                },
                provider: Provider::Claude,
                session: CLAUDE.into(),
                worktree: "/repo".into(),
                model: "claude-opus-5-5".into(),
                live: true,
            },
            RunRow {
                run: RunRef {
                    id: "run-2".into(),
                    label: "worker two".into(),
                    lane: "opus".into(),
                    task_item: None,
                },
                provider: Provider::Claude,
                session: "run-2".into(),
                worktree: "/repo".into(),
                model: "claude-opus-5-5".into(),
                live: false,
            },
        ],
        busy: HashSet::new(),
    };
    let facts = |p: Provider, s: &str, _: Titles<'_>| Facts {
        name: fallback_name(p, s),
        name_source: "fallback",
        model: (s == CLAUDE).then(|| "claude-fable-5-2".to_owned()),
        ..Facts::default()
    };
    let team = build(&input, Viewer::default(), &facts);
    let fresh = team.iter().find(|m| m.session == CLAUDE).unwrap();
    assert_eq!(
        fresh.model, "Fable",
        "run-only team row must prefer fresh transcript model over stale row.model"
    );
    let fallback = team.iter().find(|m| m.session == "run-2").unwrap();
    assert_eq!(fallback.model, "Opus");
}

#[test]
fn worktree_comparisons_are_shared_only_within_one_roster() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let other = temp.path().join("other");
    let alias = temp.path().join("alias");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&other).unwrap();
    symlink(&root, &alias).unwrap();
    let root = root.to_str().unwrap();
    let other = other.to_str().unwrap();
    let alias = alias.to_str().unwrap();
    let mut frame = WorktreeMatches::new(root);
    assert!(frame.same_dir(root));
    assert!(
        frame.canonical_root.is_none(),
        "literal equality does no IO"
    );
    for _ in 0..410 {
        assert!(frame.same_dir(alias));
        assert!(!frame.same_dir(other));
    }
    assert_eq!(
        frame.compared.len(),
        2,
        "only distinct non-root paths are resolved"
    );
    std::fs::remove_file(alias).unwrap();
    symlink(other, alias).unwrap();
    assert!(
        frame.same_dir(alias),
        "one frame sees a consistent comparison"
    );
    assert!(
        !WorktreeMatches::new(root).same_dir(alias),
        "next frame sees changed link"
    );
}

#[test]
fn roster_indexes_duplicate_sessions_without_changing_first_name_or_latest_run() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().to_string_lossy().into_owned();
    let run = |id: &str, session: &str, live| RunRow {
        run: RunRef {
            id: id.into(),
            label: format!("Worker {id}"),
            lane: "sol".into(),
            task_item: None,
        },
        provider: Provider::Codex,
        session: session.into(),
        worktree: path.clone(),
        model: "gpt-6-sol".into(),
        live,
    };
    let mut input = RosterInput::default();
    for n in 0..410 {
        input
            .runs
            .push(run(&format!("{n}-first"), &format!("s{n}"), true));
    }
    input.runs.push(run("latest", "s0", false));
    let calls = std::cell::Cell::new(0);
    let facts = |provider, session: &str, _: Titles<'_>| {
        calls.set(calls.get() + 1);
        Facts {
            name: fallback_name(provider, session),
            name_source: "fallback",
            ..Default::default()
        }
    };
    let team = build(&input, Viewer::default(), &facts);
    assert_eq!(team.len(), 410);
    assert_eq!(calls.get(), 410, "one lookup per session");
    assert_eq!(team[0].session, "s0");
    assert_eq!(team[0].name, "Worker 0-first");
    assert_eq!(team[0].run.as_ref().unwrap().id, "latest");
    assert_eq!(team[0].state, "ended");
    assert_eq!(team[409].session, "s409");
}

#[test]
fn codex_title_snapshot_keeps_one_file_version_and_refreshes_on_next_read() {
    let (dir, _) = home();
    let path = dir.path().join(".codex/session_index.jsonl");
    write(
        &path,
        &json!({"id": CODEX, "thread_name": "Before"}).to_string(),
    );
    let names = codex_thread_names(dir.path()).unwrap();
    write(
        &path,
        &json!({"id": CODEX, "thread_name": "After rename"}).to_string(),
    );
    let current = codex_thread_names(dir.path()).unwrap();
    assert_eq!(names[CODEX], "Before");
    assert_eq!(current[CODEX], "After rename");
}

#[test]
fn ended_worker_freshness_uses_this_frames_registry_mtime() {
    let (dir, keep) = home();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let id = "c1fe198e-0000-5000-8000-000000000002";
    let run_dir = keep.join("bridge-control").join(id);
    let state = run_dir.join("state.json");
    write(
        &state,
        &json!({
            "id": id, "lane": "sol", "worktree": dir.path(), "directory": run_dir,
            "label": "historical worker", "room": "room", "lead": origin(Provider::Codex, CODEX),
            "task_key": "task", "conversation": "historical-worker", "provider": "codex",
            "model": "gpt-6-sol", "created": now - 4. * 3600., "pid": 0, "start": 0,
            "argv": "", "state": "done", "detail": "", "last_item": "", "grants": [],
            "before": [], "after": [], "attempt": 1
        })
        .to_string(),
    );
    let mut cache = run_state::ViewCache::default();
    let frame = cache.list(&keep).unwrap();
    let roster = |runs: &run_state::ViewRuns| {
        roster_for_view_with_runs(&keep, &db, "room", Viewer::default(), now, false, runs).unwrap()
    };
    assert_eq!(roster(&frame).len(), 1);
    std::fs::File::open(&state)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(4 * 3600))
        .unwrap();
    assert_eq!(roster(&frame).len(), 1, "no second stat within this frame");
    let next = cache.list(&keep).unwrap();
    assert!(
        roster(&next).is_empty(),
        "a new frame ages out an ended worker"
    );
    assert_eq!(
        next.len(),
        1,
        "history remains in the registry for other readers"
    );
}

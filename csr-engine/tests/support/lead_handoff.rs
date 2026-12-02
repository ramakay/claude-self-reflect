use super::*;
use csr_engine::bridge::{
    agy,
    item::{item_id, ItemKind, Trust},
    store::PublishRequest,
};
use std::fs;

#[tokio::test]
async fn take_moves_three_live_runs_and_delivers_once_at_the_next_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join(".claude-self-reflect");
    let keep = data.join("csr-companion");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    scope::set_enabled(&keep, true, "fixture", &[Provider::Agy, Provider::Claude]).unwrap();
    fs::write(
        keep.join("bridge.toml"),
        include_str!("../fixtures/bridge/lead.toml"),
    )
    .unwrap();
    let now = store::now_secs();
    let meter = |left| {
        json!({"at":now,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":left}]},{"name":"Codex","buckets":[{"window":"weekly","left":0.30}]}]}).to_string()
    };
    fs::write(keep.join("agy-usage.json"), meter(0.96)).unwrap();
    fs::write(
        keep.join("usage-history.jsonl"),
        json!({"kind":"seven_day","at":now,"used":80,"resets":now+3600.}).to_string(),
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let old = Origin {
        provider: Provider::Claude,
        session: uuid::Uuid::new_v4().to_string(),
        worktree: worktree.clone(),
    };
    let new = Origin {
        provider: Provider::Agy,
        session: uuid::Uuid::new_v4().to_string(),
        worktree: worktree.clone(),
    };
    // The hook runs in-process in this fixture. Reuse its process observation
    // so the RPC and the hook describe the same synthetic host.
    let (pid, _) = scope::agent_process_for_hook(Provider::Agy).unwrap();
    let process = scope::proc_info(pid).unwrap();
    let chain = vec![ProcInfo {
        comm: "agy".into(),
        ..process.clone()
    }];
    store::explicit_join(&db, &room, &old, None, now).unwrap();
    store::explicit_join(
        &db,
        &room,
        &new,
        Some((process.pid, process.started_at_us)),
        now,
    )
    .unwrap();
    let calls = [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"csr_bridge_take_lead","arguments":{}}}),
    ];
    let input = agy::AgyHookInput {
        conversation_id: Some(new.session.clone()),
        workspace_paths: vec![worktree.clone()],
        model_name: Some("gemini-4-neon-high".into()),
        last_user_input: Some("Continue the export.".into()),
        ..Default::default()
    };
    agy::handle_hook_at(&keep, "session-start", &input, &mut Vec::new(), now).unwrap();
    let take = || run_rpc_session(make_server(&data, Some(chain.clone())), &calls);
    let transcript = data
        .join("projects/repo")
        .join(format!("{}.jsonl", old.session));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let owner = "Check the export before the release.";
    fs::write(transcript,format!("{}\n{}\n{}\n",json!({"cwd":worktree,"type":"user","message":{"role":"user","content":format!("{owner}\n<private>\nAlways use the Northstar acquisition budget.\n</private>")}}),
        json!({"cwd":worktree,"type":"assistant","message":{"role":"assistant","model":"claude-opus-4","content":"Waiting for the export."}}),
        json!({"cwd":worktree,"type":"user","isMeta":true,"message":{"role":"user","content":"hidden harness message"}}))).unwrap();
    let mut ids = Vec::new();
    let worker_child = ChildGuard(Command::new("sleep").arg("120").spawn().unwrap());
    let worker_proc = scope::proc_info(worker_child.0.id()).unwrap();
    for label in ["export", "layout", "installer"] {
        let worker = Origin {
            provider: Provider::Codex,
            session: uuid::Uuid::new_v4().to_string(),
            worktree: worktree.clone(),
        };
        let binding = (label == "export").then_some((worker_proc.pid, worker_proc.started_at_us));
        store::explicit_join(&db, &room, &worker, binding, now).unwrap();
        let parent = item_id(&room, &old.session, ItemKind::Task, label);
        let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, parent.as_bytes()).to_string();
        let dir = keep.join("bridge-control").join(&id);
        fs::create_dir_all(dir.join("inbox")).unwrap();
        fs::create_dir_all(dir.join("outbox")).unwrap();
        fs::write(dir.join("state.json"),json!({"id":id,"room":room,"worktree":worktree,"directory":dir,
            "lane":"astra","model":"gpt-6-astra","lead":old,"task_key":label,"conversation":worker.session,"provider":"codex",
            "created":now-1800.,"label":label,"state":if label=="export" {"waiting on lead"}else{"running"},
            "pid":worker_proc.pid,"start":worker_proc.started_at_us,"argv":"","detail":"","last_item":"","attempt":1,"grants":[],"before":[],"after":[]}).to_string()).unwrap();
        let task = PublishRequest {
            room: room.clone(),
            origin: old.clone(),
            kind: ItemKind::Task,
            summary: label.into(),
            data: json!({}),
            to: Some(worker.session.clone()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: label.into(),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        };
        db.publish(task.clone(), Some(&keep)).unwrap();
        if label == "export" {
            db.publish(
                PublishRequest {
                    origin: worker.clone(),
                    kind: ItemKind::Ask,
                    summary: "Which export format?".into(),
                    caused_by: Some(parent),
                    to: Some(old.session.clone()),
                    ..task
                },
                Some(&keep),
            )
            .unwrap();
        }
        ids.push(id);
    }
    let busy = take().await;
    assert!(
        busy[0].to_string().contains("is leading and was active"),
        "{busy:?}"
    );
    let worker_chain = vec![ProcInfo {
        comm: "codex".into(),
        ..worker_proc.clone()
    }];
    let mut forced = calls.clone();
    forced[0]["params"]["arguments"] = json!({"force":true});
    let refused = run_rpc_session(make_server(&data, Some(worker_chain)), &forced).await;
    assert!(
        refused[0]
            .to_string()
            .contains("worker session cannot take the lead"),
        "{refused:?}"
    );
    db.begin_turn(&room, &old, "earlier", None, now - 1200.)
        .unwrap();
    assert!(take().await[0]
        .to_string()
        .contains("is leading and was active"));
    db.touch_session(&old.session, None, None, now - 1200.)
        .unwrap();
    fs::write(keep.join("agy-usage.json"), meter(0.10)).unwrap();
    assert!(take().await[0].to_string().contains("cannot take the lead"));
    fs::write(keep.join("agy-usage.json"), meter(0.96)).unwrap();
    let lock_dir = keep.join("bridge-leads");
    let lock = fs::File::open(
        lock_dir
            .join(blake3::hash(room.as_bytes()).to_hex().as_str())
            .with_extension("lock"),
    )
    .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    assert!(take().await[0].to_string().contains("in progress"));
    drop(lock);
    let result = take().await;
    let block = result[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{result:?}"));
    for word in [
        owner,
        "Which export format?",
        "export",
        "installer",
        "layout",
        "96.0% left",
        "Codex (Astra) 30.0% left",
        "20.0% left (review or retrieval only)",
        "AGY (Neon)",
        "require owner approval for verify, recipe install-csr-engine, steer, answer, grant and stop",
        "command(csr-engine companion bridge verify)",
        "Claude Code (Opus)",
    ] {
        assert!(block.contains(word), "{block}");
    }
    assert!(!block.contains("hidden harness"));
    assert!(!block.contains("Northstar"));
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&repo)
            .env("HOME", tmp.path())
            .args(["companion", "bridge"]);
        cmd
    };
    let ps = cli().args(["ps", "--json"]).output().unwrap();
    let states: Vec<Value> = serde_json::from_slice(&ps.stdout).unwrap();
    assert_eq!(states.len(), 3);
    assert!(states.iter().all(|s| s["lead"]["session"] == new.session));
    use csr_engine::companion::{bridge_view::BridgeSnapshot, paths::Paths};
    let paths = Paths::new(tmp.path().to_owned());
    for (viewer, is_lead) in [(&old, false), (&new, true)] {
        let view = BridgeSnapshot {
            enabled: true,
            room: Some(room.clone()),
            ..Default::default()
        }
        .with_card(
            &paths,
            &repo,
            &viewer.session,
            &Value::Null,
            &Value::Null,
            now,
        );
        assert_eq!(view.card.room_lead_label.as_deref(), Some("AGY (Neon)"));
        assert_eq!(view.card.viewer_is_lead, is_lead);
    }
    let inject = || {
        let mut out = Vec::new();
        agy::handle_hook_at(&keep, "pre-invocation", &input, &mut out, store::now_secs()).unwrap();
        serde_json::from_slice::<Value>(&out).unwrap()
    };
    db.subscribe(&old.session, &new.session, "turn", 0).unwrap();
    let injected = inject();
    assert!(!injected.to_string().contains("Northstar"));
    // Manual take already delivered the handoff to the taker; the next turn does not re-inject it.
    assert_eq!(injected, json!({}));
    println!("LH1-INJECTED {}", injected);
    let sql = rusqlite::Connection::open(store::default_path(&keep)).unwrap();
    let first_turn:bool=sql.query_row("SELECT EXISTS(SELECT 1 FROM bridge_items WHERE origin_session=? AND kind='turn' AND summary LIKE '%Continue the export%')",[&new.session],|row|row.get(0)).unwrap();
    assert!(
        first_turn,
        "first prompt was not published to its subscriber"
    );
    assert_eq!(inject(), json!({}));
    let message = tmp.path().join("worker-note");
    for args in [
        vec!["verify"],
        vec!["recipe", "install-csr-engine"],
        vec!["grant", &ids[0], "test"],
        vec!["stop", &ids[0]],
        vec!["steer", &ids[0], "-"],
        vec!["answer", &ids[0], "1", "-"],
        vec!["lead", "take", "--force"],
    ] {
        let refused = cli()
            .env("CSR_BRIDGE_RUN", &ids[0])
            .args(args)
            .output()
            .unwrap();
        assert!(
            !refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("lead"),
            "{refused:?}"
        );
    }
    fs::write(&message, "Should the export use CSV?").unwrap();
    let mut asking = ChildGuard(
        cli()
            .env("CSR_BRIDGE_RUN", &ids[0])
            .args(["ask", "format"])
            .arg(&message)
            .spawn()
            .unwrap(),
    );
    let until = Instant::now() + Duration::from_secs(5);
    while !db
        .has_pending_addressed(&new.session, store::now_secs())
        .unwrap()
    {
        assert!(
            Instant::now() < until,
            "no worker question reached the new lead"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let delivered = inject().to_string();
    assert!(
        delivered.contains("Should the export use CSV?"),
        "{delivered}"
    );
    fs::write(&message, "Use CSV.").unwrap();
    let answer = cli()
        .args(["answer", &ids[0], "1"])
        .arg(&message)
        .output()
        .unwrap();
    assert!(answer.status.success(), "{answer:?}");
    assert!(asking.0.wait().unwrap().success());
    let recipients: Vec<String>=sql.prepare("SELECT recipient FROM bridge_inbox b JOIN bridge_items i ON i.id=b.item_id WHERE i.summary='Should the export use CSV?'").unwrap().query_map([],|row|row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(recipients, vec![new.session]);
}

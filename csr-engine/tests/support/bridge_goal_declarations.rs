use super::*;

fn call(tool: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}})
}

#[tokio::test]
async fn declarations_reach_late_peers_and_respect_mute_off_and_feedback() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let keep = dir.join("csr-companion");
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo);
    let providers = [Provider::Claude, Provider::Codex, Provider::Agy];
    scope::set_enabled(&keep, true, "test", &providers).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let mut children = Vec::new();
    let mut peers = Vec::new();
    for provider in providers {
        let child = ChildGuard(Command::new("sleep").arg("90").spawn().unwrap());
        let mut info = scope::proc_info(child.0.id()).unwrap();
        info.comm = provider.as_str().into();
        let sid = format!("goal-{}", provider.as_str());
        let origin = Origin {
            provider,
            session: sid.clone(),
            worktree: worktree.clone(),
        };
        store::explicit_join(
            &db,
            &room,
            &origin,
            Some((info.pid, info.started_at_us)),
            store::now_secs(),
        )
        .unwrap();
        let chain = vec![info];
        let pub_goal = call(
            "csr_bridge_publish",
            json!({"kind":"decision","summary":sid,
            "data":{"goal":{"v":1,"op":"declare","scope":"project"}}}),
        );
        let replies = run_rpc_session(make_server(dir, Some(chain.clone())), &[pub_goal]).await;
        assert_eq!(tool_text(&replies[0])["created"], true);
        children.push(child);
        peers.push((sid, chain));
    }
    use csr_engine::bridge::goals::store::Proposal;
    db.propose_goal(
        &room,
        &Proposal {
            scope: "project",
            title: "Private charter text",
            actor: "Charter",
            origin: "Charter",
            alias: "pillar:1",
            shared: false,
            candidate: true,
            criterion: "",
        },
    )
    .unwrap();
    let (sid, chain) = peers.last().unwrap();
    let old_release = db
        .propose_goal(
            &room,
            &Proposal {
                scope: "release-10.1.6",
                title: "Earlier release goal",
                actor: "Owner",
                origin: "old charter",
                alias: "old-release",
                shared: true,
                candidate: false,
                criterion: "",
            },
        )
        .unwrap();
    let list = call("csr_bridge_pull", json!({"goals_after":0}));
    let read = || {
        run_rpc_session(
            make_server(dir, Some(chain.clone())),
            std::slice::from_ref(&list),
        )
    };
    let page = tool_text(&read().await[0]);
    assert_eq!(page["goals"].as_array().unwrap().len(), 3);
    assert!(!page.to_string().contains("Private charter"));
    assert!(!page.to_string().contains("Earlier release goal"));
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    assert_eq!(tool_text(&read().await[0])["goals"], json!([]));
    scope::set_enabled(&keep, true, "test", &providers).unwrap();
    assert_eq!(tool_text(&read().await[0]), page);
    let task = call(
        "csr_bridge_publish",
        json!({"kind":"task","summary":"Review nightly observations"}),
    );
    let replies = run_rpc_session(make_server(dir, Some(chain.clone())), &[task]).await;
    let source = tool_text(&replies[0])["id"].clone();
    let convert = call(
        "csr_bridge_publish",
        json!({"kind":"decision","summary":"Review nightly observations",
        "data":{"goal":{"v":1,"op":"convert","scope":"project","source":source}}}),
    );
    let once = std::slice::from_ref(&convert);
    let (first, second) = tokio::join!(
        run_rpc_session(make_server(dir, Some(chain.clone())), once),
        run_rpc_session(make_server(dir, Some(chain.clone())), once),
    );
    for r in first.iter().chain(&second) {
        assert_eq!(tool_text(r)["created"], true);
    }
    let goals = db.goals(&room, "project", true).unwrap();
    assert_eq!(goals.len(), 4);
    let goal = goals.last().unwrap();
    db.goal_feedback(
        &room,
        goal.id,
        goal.revision,
        csr_engine::bridge::goals::store::Feedback::Reject,
    )
    .unwrap();
    let forged = call(
        "csr_bridge_publish",
        json!({"kind":"decision","summary":"passed",
        "data":{"goal":{"v":1,"op":"declare","scope":"project","status":"Met"}}}),
    );
    let directed = call(
        "csr_bridge_publish",
        json!({"kind":"decision","summary":"Direct",
        "to":peers[0].0,"data":{"goal":{"v":1,"op":"declare","scope":"project"}}}),
    );
    let missing = call(
        "csr_bridge_publish",
        json!({"kind":"decision","summary":"No source",
        "data":{"goal":{"v":1,"op":"convert","scope":"project","source":"b1_missing"}}}),
    );
    let replies = run_rpc_session(
        make_server(dir, Some(chain.clone())),
        &[convert, forged, directed, missing],
    )
    .await;
    for r in replies {
        assert!(
            r["error"].is_object() || r["result"]["isError"] == true,
            "{r}"
        );
    }
    use csr_engine::bridge::goals::lifecycle::{Action, Change};
    let archived = goals[0].clone();
    let close = Change {
        action: Action::Close,
        reason: "Owner closed the goal",
        evidence: "receipt",
        successor: None,
        expires_at: None,
    };
    let preview = db
        .preview_goal_lifecycle(&room, archived.id, &close)
        .unwrap();
    db.change_goal_lifecycle(&room, archived.id, preview.revision, preview.epoch, &close)
        .unwrap();
    let page = tool_text(&read().await[0]);
    assert_eq!(page["goals"].as_array().unwrap().len(), 2);
    assert!(!page.to_string().contains(&archived.title));
    assert_eq!(db.goal(&room, old_release.id).unwrap(), old_release);
    db.mute_session(sid, None, store::now_secs()).unwrap();
    assert_eq!(tool_text(&read().await[0])["goals"], json!([]));
    scope::set_enabled(&keep, false, "test", &providers).unwrap();
    let off = &read().await[0];
    assert!(
        off["error"].is_object() || off["result"]["isError"] == true,
        "{off}"
    );
}

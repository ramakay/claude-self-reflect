//! SUBAGENTS1 S3: T18 (delivery into a child's turn) and T19 (the stamp on an MCP publish).
//! Included by `tests/bridge_subagents.rs`; uses its `Fx` rig.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::RwLock;

use csr_engine::bridge::agent_delivery::{
    child_marker_path, deliver_to_child, has_child_marker, touch_child_marker,
};
use csr_engine::bridge::scope::ProcInfo;
use csr_engine::embeddings::EmbeddingEngine;
use csr_engine::mcp::CsrServer;
use csr_engine::search::SearchEngine;
use csr_engine::storage::Storage;

use super::*;

const CHILD: &str = "a-one";

fn key(id: &str) -> AgentKey {
    AgentKey {
        parent_session: LEAD.into(),
        agent_id: id.into(),
    }
}

impl Fx {
    /// An item a peer addressed to a child: `to = parent`, `data.to_agent = child`.
    fn addressed(&self, event_key: &str, summary: &str, agent: &str, at: f64) -> String {
        self.addressed_with(event_key, summary, json!({ "to_agent": agent }), at)
    }

    fn addressed_with(&self, event_key: &str, summary: &str, data: Value, at: f64) -> String {
        self.store
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: origin(Provider::Codex, PEER, &self.worktree),
                    kind: ItemKind::Ask,
                    summary: summary.into(),
                    data,
                    to: Some(LEAD.into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: event_key.into(),
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                },
                Some(&self.keep),
            )
            .unwrap()
            .item
            .id
    }

    fn inbox_state(&self, item: &str) -> String {
        self.raw()
            .query_row(
                "SELECT state FROM bridge_inbox WHERE recipient = ?1 AND item_id = ?2",
                params![LEAD, item],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// `(turn_key, mid_turn_count)` of every guard row of the parent.
    fn guards(&self) -> Vec<(String, i64)> {
        self.raw()
            .prepare("SELECT turn_key, mid_turn_count FROM bridge_turn_guards WHERE session = ?1 ORDER BY turn_key")
            .unwrap()
            .query_map([LEAD], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn live_child(&self, id: &str, at: f64) -> AgentKey {
        let rec = self.child(id, "Reel worker", at);
        assert!(self.store.upsert_agent(&rec).unwrap());
        rec.key
    }
}

fn hook(fx: &Fx, agent: Option<&str>) -> HookInput {
    HookInput {
        session_id: Some(LEAD.into()),
        // The parent's turn id: a child hook carries it too, and it must never key the child.
        prompt_id: Some("parent-turn-1".into()),
        cwd: Some(fx.repo.to_string_lossy().into_owned()),
        tool_name: Some("Bash".into()),
        agent_id: agent.map(str::to_owned),
        agent_type: agent.map(|_| "general-purpose".to_owned()),
        ..Default::default()
    }
}

/// What the hook wrote: the `additionalContext` of its one JSON line.
fn context_of(out: &[u8]) -> String {
    let text = std::str::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    let v: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn t18_an_item_for_a_child_reaches_it_once_in_512_bytes() {
    let fx = Fx::new(NOW);
    let k = fx.live_child(CHILD, NOW);
    let id = fx.addressed("k1", "Use the cached build for the reel", CHILD, NOW + 1.0);
    assert!(has_child_marker(&fx.keep, &k), "publish marks the child");

    // Through the real hook entry, with the parent's own turn id on the input.
    let mut out = Vec::new();
    assert!(deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, Some(CHILD)),
        &mut out,
        NOW + 2.0
    ));
    let ctx = context_of(&out);
    assert!(ctx.len() <= 512, "{} bytes", ctx.len());
    assert!(ctx.contains("Use the cached build for the reel") && ctx.contains(&id));
    assert!(ctx.trim_end().ends_with("[[CSR:BRIDGE]]"), "{ctx}");
    assert_eq!(fx.inbox_state(&id), "pushed");

    // Once: the next call writes nothing, and the marker is gone with the backlog.
    let mut again = Vec::new();
    assert!(!deliver_to_child(&fx.keep, &k, &mut again, NOW + 3.0));
    assert!(again.is_empty());
    assert!(!has_child_marker(&fx.keep, &k));
    // The parent does not get it a second time either.
    let mut parent = Vec::new();
    assert!(!deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, None),
        &mut parent,
        NOW + 4.0
    ));
    assert!(parent.is_empty());
    // Only the child's guard row moved; the parent's own turn key never appeared.
    assert_eq!(fx.guards(), [("agent:a-one".to_owned(), 1)]);
}

#[test]
fn t18_one_item_per_call_two_per_run_and_the_third_is_held() {
    let fx = Fx::new(NOW);
    let k = fx.live_child(CHILD, NOW);
    let ids: Vec<String> = (1..=3)
        .map(|n| {
            fx.addressed(
                &format!("k{n}"),
                &format!("Peer note number {n}"),
                CHILD,
                NOW + n as f64,
            )
        })
        .collect();
    let input = hook(&fx, Some(CHILD));
    for n in 0..2 {
        let mut out = Vec::new();
        assert!(deliver_mid_turn_at(
            &fx.keep,
            &input,
            &mut out,
            NOW + 10.0 + n as f64
        ));
        let ctx = context_of(&out);
        assert!(
            ctx.contains(&format!("Peer note number {}", n + 1)),
            "{ctx}"
        );
        assert_eq!(ctx.matches("[[CSR:BRIDGE]]").count(), 1);
        assert!(
            !ctx.contains("Peer note number 3"),
            "one item per call: {ctx}"
        );
    }
    let mut third = Vec::new();
    assert!(!deliver_mid_turn_at(
        &fx.keep,
        &input,
        &mut third,
        NOW + 20.0
    ));
    assert!(third.is_empty());
    assert_eq!(fx.inbox_state(&ids[2]), "pending", "the third item is held");
    assert_eq!(fx.guards(), [("agent:a-one".to_owned(), 2)]);
    assert!(
        !has_child_marker(&fx.keep, &k),
        "a spent budget stops the lookups"
    );

    // The live child still holds it from the parent; its finish hands it back.
    let mut held = Vec::new();
    assert!(!deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, None),
        &mut held,
        NOW + 21.0
    ));
    assert!(fx.store.finish_agent(&k, NOW + 22.0, None).unwrap());
    let mut handed = Vec::new();
    assert!(deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, None),
        &mut handed,
        NOW + 23.0
    ));
    assert!(context_of(&handed).contains("Peer note number 3"));
    assert_eq!(fx.inbox_state(&ids[2]), "pushed");
}

#[test]
fn t18_an_item_for_the_parent_does_not_reach_the_child_and_the_parent_still_gets_it() {
    let fx = Fx::new(NOW);
    let k = fx.live_child(CHILD, NOW);
    let plain = fx.addressed_with("k1", "Plain note for the lead", json!({}), NOW + 1.0);
    let other = fx.addressed("k2", "Note for another child", "a-other", NOW + 2.0);
    // A marker and a signal both stand, so the miss is decided by the query, not the stats.
    touch_child_marker(&fx.keep, &k);
    let mut out = Vec::new();
    assert!(!deliver_to_child(&fx.keep, &k, &mut out, NOW + 3.0));
    assert!(out.is_empty());
    assert!(
        !has_child_marker(&fx.keep, &k),
        "nothing for this child: the marker goes"
    );
    assert_eq!(fx.inbox_state(&plain), "pending");
    assert_eq!(fx.inbox_state(&other), "pending");
    assert!(fx.guards().is_empty());

    // Control: the parent gets its own item (and the one for an unknown child).
    let mut parent = Vec::new();
    assert!(deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, None),
        &mut parent,
        NOW + 4.0
    ));
    assert!(context_of(&parent).contains("Plain note for the lead"));
    assert_eq!(fx.inbox_state(&plain), "pushed");
}

#[test]
fn t18_a_stale_or_finished_child_hands_its_item_to_the_parent() {
    let fx = Fx::new(NOW);
    let k = fx.live_child(CHILD, NOW);
    let id = fx.addressed("k1", "Peer note for the child", CHILD, NOW + 1.0);
    let mut held = Vec::new();
    assert!(!deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, None),
        &mut held,
        NOW + 2.0
    ));
    assert_eq!(fx.inbox_state(&id), "pending");
    // 30 minutes with no write: the child reads as gone and the parent takes it.
    let mut parent = Vec::new();
    assert!(deliver_mid_turn_at(
        &fx.keep,
        &hook(&fx, None),
        &mut parent,
        NOW + 2_000.0
    ));
    assert!(context_of(&parent).contains("Peer note for the child"));
    assert!(fx
        .store
        .room_agents(None, NOW + 2_000.0)
        .unwrap()
        .iter()
        .all(|r| r.key != k || r.finished_at.is_some()));
}

#[test]
fn t18_a_muted_parent_gets_nothing_and_neither_do_its_children() {
    let fx = Fx::new(NOW);
    let k = fx.live_child(CHILD, NOW);
    let first = fx.addressed("k1", "Note before the mute", CHILD, NOW + 1.0);
    fx.store.mute_session(LEAD, None, NOW + 2.0).unwrap();
    let mut out = Vec::new();
    assert!(!deliver_to_child(&fx.keep, &k, &mut out, NOW + 3.0));
    assert!(out.is_empty());
    assert_eq!(
        fx.inbox_state(&first),
        "acked",
        "mute clears what was pending"
    );
    // An item published while muted has no inbox row for the parent at all.
    let second = fx.addressed("k2", "Note during the mute", CHILD, NOW + 4.0);
    touch_child_marker(&fx.keep, &k);
    assert!(!deliver_to_child(&fx.keep, &k, &mut out, NOW + 5.0));
    assert!(out.is_empty());
    let rows: i64 = fx
        .raw()
        .query_row(
            "SELECT COUNT(*) FROM bridge_inbox WHERE item_id = ?1",
            [&second],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
    // Control: unmuted, a new item reaches the child.
    fx.store.unmute_session(LEAD).unwrap();
    fx.addressed("k3", "Note after the mute", CHILD, NOW + 6.0);
    let mut live = Vec::new();
    assert!(deliver_to_child(&fx.keep, &k, &mut live, NOW + 7.0));
    assert!(context_of(&live).contains("Note after the mute"));
}

#[test]
fn t18_gates_live_in_deliver_to_child_and_the_miss_path_opens_no_sqlite() {
    let fresh = |consent: Option<&[Provider]>| {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().canonicalize().unwrap().join("keep");
        fs::create_dir_all(&keep).unwrap();
        if let Some(vendors) = consent {
            scope::set_enabled(&keep, true, "test", vendors).unwrap();
        }
        (tmp, keep)
    };
    let k = key(CHILD);
    let db_of = |keep: &Path| store::default_path(keep);
    let call = |keep: &Path| {
        let mut out = Vec::new();
        let wrote = deliver_to_child(keep, &k, &mut out, NOW);
        assert!(out.is_empty());
        wrote
    };

    // Bridge off, and consent for another vendor only: both stats pass, still no SQLite.
    for consent in [None, Some(&[Provider::Codex][..])] {
        let (_tmp, keep) = fresh(consent);
        touch_child_marker(&keep, &k);
        store::touch_addressed_signal(&keep, LEAD);
        assert!(!call(&keep));
        assert!(
            !db_of(&keep).exists(),
            "consent {consent:?}: the gate opened the database"
        );
        assert!(
            has_child_marker(&keep, &k),
            "an off bridge leaves the marker alone"
        );
    }
    // On, but one of the two files missing: no SQLite either way.
    let (_tmp, keep) = fresh(Some(&[Provider::Claude]));
    touch_child_marker(&keep, &k);
    assert!(!call(&keep));
    assert!(
        !db_of(&keep).exists(),
        "marker without the parent's signal opened the database"
    );
    clear_marker_then_signal(&keep, &k);
    assert!(!call(&keep));
    assert!(
        !db_of(&keep).exists(),
        "signal without the marker opened the database"
    );
    // Control: both files and consent, and the gate opens the database.
    touch_child_marker(&keep, &k);
    assert!(!call(&keep));
    assert!(
        db_of(&keep).exists(),
        "control: with every gate open the store is read"
    );
    assert!(child_marker_path(&keep, &k).starts_with(&keep));
}

fn clear_marker_then_signal(keep: &Path, k: &AgentKey) {
    csr_engine::bridge::agent_delivery::clear_child_marker(keep, k);
    store::touch_addressed_signal(keep, LEAD);
}

#[test]
fn t18_an_item_a_child_published_never_comes_back_to_a_child() {
    let fx = Fx::new(NOW);
    let k = fx.live_child(CHILD, NOW);
    let tag = item_tag(&fx.child("a-two", "Caption worker", NOW));
    let echo = fx.addressed_with(
        "k1",
        "Looks like a child item",
        json!({"to_agent": CHILD, "agent": tag}),
        NOW + 1.0,
    );
    let mut out = Vec::new();
    assert!(!deliver_to_child(&fx.keep, &k, &mut out, NOW + 2.0));
    assert!(out.is_empty());
    assert_eq!(fx.inbox_state(&echo), "pending");
}

// ---------------------------------------------------------------------------------------------
// T19: the stamp.
// ---------------------------------------------------------------------------------------------

async fn run_rpc(server: CsrServer, calls: &[Value]) -> Vec<Value> {
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let task = tokio::spawn(async move {
        let (read, write) = tokio::io::split(server_io);
        if let Ok(running) = server.serve_io(read, write).await {
            let _ = running.waiting().await;
        }
    });
    let (read, mut write) = tokio::io::split(client_io);
    let mut lines = BufReader::new(read).lines();
    let init = json!({"jsonrpc": "2.0", "id": "init", "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "stamp-test", "version": "1.0"}}});
    write
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    write.flush().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    write
        .write_all(format!("{ready}\n").as_bytes())
        .await
        .unwrap();
    write.flush().await.unwrap();
    let mut replies = Vec::new();
    for call in calls {
        write
            .write_all(format!("{call}\n").as_bytes())
            .await
            .unwrap();
        write.flush().await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("MCP server timed out")
            .unwrap()
            .expect("MCP server closed stream");
        replies.push(serde_json::from_str(&line).unwrap());
    }
    task.abort();
    replies
}

fn publish_call(id: u32, summary: &str, data: Value, tool_use: Option<&str>) -> Value {
    let mut params = json!({
        "name": "csr_bridge_publish",
        "arguments": {"kind": "decision", "summary": summary, "data": data, "event_key": format!("stamp-{id}")},
    });
    if let Some(tool_use) = tool_use {
        params["_meta"] = json!({"claudecode/toolUseId": tool_use, "progressToken": id});
    }
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params})
}

/// Runs `calls` on a bridge MCP server bound to parent `claude-a`, which has two live children
/// whose sidechains hold one tool use id each. Returns the temp dir (alive), the keep and the
/// replies.
async fn stamp_rig(calls: &[Value]) -> (tempfile::TempDir, PathBuf, Vec<Value>) {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let keep = data_dir.join("csr-companion");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let me = scope::proc_info(std::process::id()).expect("own proc_info");
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    store::explicit_join(
        &db,
        &room,
        &origin(Provider::Claude, "claude-a", &worktree),
        Some((me.pid, me.started_at_us)),
        now,
    )
    .unwrap();

    // Two children with sidechains; each tool use id appears in exactly one tail.
    let dir = tmp.path().join("projects/-repo/claude-a/subagents");
    fs::create_dir_all(&dir).unwrap();
    let side = |id: &str, tool_use: &str| {
        let meta = dir.join(format!("agent-{id}.meta.json"));
        fs::write(&meta, r#"{"agentType":"general-purpose"}"#).unwrap();
        // A big head, then the call: the id sits in the tail.
        let head = format!(
            "{}\n",
            json!({"type": "user", "message": {"content": "x".repeat(300_000)}})
        );
        let call = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": tool_use, "name": "mcp__csr__csr_bridge_publish", "input": {}}]}});
        fs::write(
            dir.join(format!("agent-{id}.jsonl")),
            format!("{head}{call}\n"),
        )
        .unwrap();
        let mut rec = AgentRecord::new(
            AgentKey {
                parent_session: "claude-a".into(),
                agent_id: id.into(),
            },
            Provider::Claude,
            room.clone(),
            now,
        );
        rec.description = Some(format!("Worker {id}"));
        rec.agent_type = Some("general-purpose".into());
        rec.record_path = Some(meta.to_string_lossy().into_owned());
        assert!(db.upsert_agent(&rec).unwrap());
    };
    side("aaa111", "toolu_01AAAAAAAAAAAAAAAA");
    side("bbb222", "toolu_01BBBBBBBBBBBBBBBB");
    // A head-only mention is outside the tail window and must not count.
    let old = dir.join("agent-aaa111.jsonl");
    let body = fs::read_to_string(&old).unwrap();
    fs::write(
        &old,
        format!("{}\n{body}", json!({"id": "toolu_01OLDOLDOLDOLDOLD"})),
    )
    .unwrap();
    drop(db);

    let chain = vec![ProcInfo {
        pid: me.pid,
        ppid: 1,
        started_at_us: me.started_at_us,
        comm: "claude".into(),
    }];
    let storage = Arc::new(Storage::open_memory().unwrap());
    let server = CsrServer::new(
        storage,
        Arc::new(EmbeddingEngine::disabled()),
        Arc::new(RwLock::new(SearchEngine::new(16))),
        data_dir.join("projects"),
        data_dir.join("index-v3"),
        None,
        None,
    )
    .with_bridge_chain_for_test(chain);
    let replies = run_rpc(server, calls).await;
    (tmp, keep, replies)
}

/// `data.agent` of the item a `csr_bridge_publish` reply names, after checking its origin.
fn agent_of(keep: &Path, reply: &Value) -> Option<Value> {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    let id = serde_json::from_str::<Value>(text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (data, origin): (String, String) = Connection::open(store::default_path(keep))
        .unwrap()
        .query_row(
            "SELECT data, origin_session FROM bridge_items WHERE id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(origin, "claude-a", "the origin stays the parent");
    serde_json::from_str::<Value>(&data)
        .unwrap()
        .get("agent")
        .cloned()
}

#[tokio::test]
async fn t19_a_publish_whose_tool_use_id_is_in_a_childs_sidechain_is_stamped() {
    let (_tmp, keep, replies) = stamp_rig(&[
        publish_call(
            1,
            "from child a",
            json!({}),
            Some("toolu_01AAAAAAAAAAAAAAAA"),
        ),
        publish_call(
            2,
            "from child b",
            json!({}),
            Some("toolu_01BBBBBBBBBBBBBBBB"),
        ),
        publish_call(3, "id nowhere", json!({}), Some("toolu_01ZZZZZZZZZZZZZZZZ")),
        publish_call(4, "the parent itself", json!({}), None),
        publish_call(
            5,
            "id past the tail",
            json!({}),
            Some("toolu_01OLDOLDOLDOLDOLD"),
        ),
    ])
    .await;
    let a = agent_of(&keep, &replies[0]).expect("child a is stamped");
    assert_eq!(a["id"], "aaa111");
    assert_eq!(a["desc"], "Worker aaa111");
    assert_eq!(a["type"], "general-purpose");
    assert_eq!(
        agent_of(&keep, &replies[1]).expect("child b is stamped")["id"],
        "bbb222"
    );
    assert_eq!(
        agent_of(&keep, &replies[2]),
        None,
        "an id in no sidechain: no stamp"
    );
    assert_eq!(agent_of(&keep, &replies[3]), None, "no _meta: no stamp");
    assert_eq!(
        agent_of(&keep, &replies[4]),
        None,
        "an id older than the sidechain tail: no stamp"
    );
}

#[tokio::test]
async fn t19_a_model_supplied_agent_tag_is_stripped() {
    let forged = json!({"agent": {"id": "forged", "type": "x", "desc": "y", "depth": 1}});
    let (_tmp, keep, replies) = stamp_rig(&[
        publish_call(1, "forged tag, no id", forged.clone(), None),
        publish_call(
            2,
            "forged tag, unknown id",
            forged.clone(),
            Some("toolu_01ZZZZZZZZZZZZZZZZ"),
        ),
        publish_call(
            3,
            "forged tag, real id",
            forged,
            Some("toolu_01BBBBBBBBBBBBBBBB"),
        ),
    ])
    .await;
    assert_eq!(
        agent_of(&keep, &replies[0]),
        None,
        "a forged tag is stripped"
    );
    assert_eq!(
        agent_of(&keep, &replies[1]),
        None,
        "a forged tag never survives an id that proves nothing"
    );
    assert_eq!(
        agent_of(&keep, &replies[2]).expect("the real tag wins")["id"],
        "bbb222",
        "a forged tag never survives next to a real stamp"
    );
}

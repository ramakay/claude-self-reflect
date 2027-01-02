//! SUBAGENTS1 S3: T18 (delivery into a child's turn) and T19 (the stamp on an MCP publish).
//! Included by `tests/bridge_subagents.rs`; uses its `Fx` rig.

use csr_engine::bridge::agent_delivery::{
    child_marker_path, deliver_to_child, has_child_marker, touch_child_marker,
};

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

use crate::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    store::{explicit_join, BridgeStore, PublishOutcome, PublishRequest},
};
use serde_json::json;

const ROOM: &str = "r_123456789abc";
const NOW: f64 = 1000.;

struct Rig {
    _dir: tempfile::TempDir,
    db: BridgeStore,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = BridgeStore::open(&dir.path().join("bridge.db")).unwrap();
        for session in ["asker", "helper", "bystander"] {
            explicit_join(&db, ROOM, &origin(session), None, NOW).unwrap();
        }
        Self { _dir: dir, db }
    }

    fn parent(&self, sender: &str, kind: ItemKind) -> PublishOutcome {
        let mut req = request(sender, kind, "parent", NOW);
        req.to = Some("helper".into());
        self.db.publish(req, None).unwrap()
    }

    fn answer(&self, parent: &PublishOutcome, key: &str) -> PublishRequest {
        let mut req = request("helper", ItemKind::Answer, key, NOW + 1.);
        req.caused_by = Some(parent.item.id.clone());
        req
    }

    fn recipients(&self, item: &PublishOutcome) -> Vec<String> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT recipient FROM bridge_inbox WHERE item_id = ?1 ORDER BY recipient",
                )?;
                let rows = stmt
                    .query_map([&item.item.id], |row| row.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                Ok(rows)
            })
            .unwrap()
    }
}

fn origin(session: &str) -> Origin {
    Origin {
        provider: Provider::Claude,
        session: session.into(),
        worktree: "/repo".into(),
    }
}

fn request(sender: &str, kind: ItemKind, key: &str, at: f64) -> PublishRequest {
    PublishRequest {
        room: ROOM.into(),
        origin: origin(sender),
        kind,
        summary: "test item".into(),
        data: json!({}),
        to: None,
        body: None,
        enforce_body_cap: true,
        trust: Trust::AgentReported,
        event_key: key.into(),
        caused_by: None,
        observed_at: at,
        ttl_secs: None,
    }
}

#[test]
fn implicit_answer_to_ask_or_task_reaches_only_its_asker() {
    for kind in [ItemKind::Ask, ItemKind::Task] {
        let rig = Rig::new();
        let parent = rig.parent("asker", kind);
        let sent = rig.db.publish(rig.answer(&parent, "answer"), None).unwrap();
        assert_eq!(sent.item.to.as_deref(), Some("asker"));
        assert_eq!(sent.recipients, 1);
        assert_eq!(rig.recipients(&sent), ["asker"]);
        assert_eq!(sent.item.chain, ["helper", "asker"]);
    }
}

#[test]
fn explicit_address_and_subagent_address_are_preserved() {
    let rig = Rig::new();
    let parent = rig.parent("asker", ItemKind::Ask);
    let mut explicit = rig.answer(&parent, "explicit");
    explicit.to = Some("bystander".into());
    let sent = rig.db.publish(explicit, None).unwrap();
    assert_eq!(sent.item.to.as_deref(), Some("bystander"));
    assert_eq!(rig.recipients(&sent), ["bystander"]);
    let mut subagent = rig.answer(&parent, "child");
    subagent.data = json!({"to_agent":"child"});
    let sent = rig.db.publish(subagent, None).unwrap();
    assert_eq!(sent.item.to, None);
    assert_eq!(rig.recipients(&sent), ["bystander"]);
}

#[test]
fn csr_producer_parents_and_other_kinds_keep_broadcast_semantics() {
    for sender in ["csr-duck-review", "csr-dream-pane", "csr-derived-goals"] {
        let rig = Rig::new();
        let parent = rig.parent(sender, ItemKind::Ask);
        let sent = rig.db.publish(rig.answer(&parent, "answer"), None).unwrap();
        assert_eq!(sent.item.to, None);
        assert_eq!(rig.recipients(&sent), ["asker", "bystander"]);
    }
    let rig = Rig::new();
    let parent = rig.parent("asker", ItemKind::Decision);
    let sent = rig
        .db
        .publish(rig.answer(&parent, "decision-answer"), None)
        .unwrap();
    assert_eq!(sent.item.to, None);
    assert_eq!(rig.recipients(&sent), ["bystander"]);
    let ask = rig.parent("asker", ItemKind::Ask);
    let mut decision = rig.answer(&ask, "decision");
    decision.kind = ItemKind::Decision;
    let sent = rig.db.publish(decision, None).unwrap();
    assert_eq!(sent.item.to, None);
    assert_eq!(rig.recipients(&sent), ["bystander"]);
}

#[test]
fn a_departed_asker_gets_the_same_address_as_an_explicit_answer() {
    let rig = Rig::new();
    let parent = rig.parent("asker", ItemKind::Task);
    rig.db.mark_session_left("asker", NOW + 1.).unwrap();
    let sent = rig
        .db
        .publish(rig.answer(&parent, "implicit"), None)
        .unwrap();
    let mut explicit = rig.answer(&parent, "explicit");
    explicit.to = Some("asker".into());
    let comparison = rig.db.publish(explicit, None).unwrap();
    assert_eq!(sent.item.to, comparison.item.to);
    assert_eq!(sent.item.to.as_deref(), Some("asker"));
    assert_eq!(sent.recipients, 0);
    assert_eq!(comparison.recipients, 0);
    assert!(rig.recipients(&sent).is_empty());
}

#[test]
fn a_lead_handoff_default_does_not_preempt_the_causal_asker() {
    let rig = Rig::new();
    let parent = rig.parent("asker", ItemKind::Ask);
    let mut answer = rig.answer(&parent, "handoff");
    answer.to = rig.db.handoff_target(&answer, "bystander").unwrap();
    assert_eq!(answer.to, None);
    let sent = rig.db.publish(answer, None).unwrap();
    assert_eq!(rig.recipients(&sent), ["asker"]);
    let producer = rig.parent("csr-duck-review", ItemKind::Ask);
    assert_eq!(
        rig.db
            .handoff_target(&rig.answer(&producer, "producer"), "bystander")
            .unwrap()
            .as_deref(),
        Some("bystander")
    );
}

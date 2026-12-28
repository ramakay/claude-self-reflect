use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bridge::{
    duck_verdict,
    item::{ItemKind, Provider},
    store::{InboxState, ItemView, PaneAttention, PaneTurn, SessionRecord},
};

use super::{format_headline, provider_display, short_age};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BridgeTurnStatus {
    Working,
    #[default]
    Done,
    NeedsYou,
    AgentTurn,
    Read,
    NotReadYet,
    NotAnswered,
    /// A dream went to the agent. Nothing waits for the person.
    Sent,
    Queued,
    NotConfirmed,
}

pub(super) fn dream_delivery(view: &ItemView) -> BridgeTurnStatus {
    if view
        .deliveries
        .iter()
        .any(|d| d.pushed_at.is_some() || d.state == InboxState::Pulled)
    {
        BridgeTurnStatus::Sent
    } else if view
        .deliveries
        .iter()
        .any(|d| d.state == InboxState::Pending)
    {
        BridgeTurnStatus::Queued
    } else if view.deliveries.is_empty() && view.item.data["manual_queue"] != true {
        BridgeTurnStatus::Sent
    } else {
        BridgeTurnStatus::NotConfirmed
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BridgeTurnView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_item: Option<Value>,
    pub id: String,
    pub origin_session: String,
    pub origin_label: String,
    pub prompt: String,
    pub started_at: f64,
    pub known_start: bool,
    pub status: BridgeTurnStatus,
    pub open: bool,
    pub steps: Vec<String>,
    pub overflow: usize,
    pub reply: Option<String>,
    pub files: usize,
    pub popup_index: usize,
    pub detail: Vec<Value>,
    /// Shared messages in their observed order, for the picture panel's conversation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat: Vec<BridgeChatMessage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeChatMessage {
    #[serde(default)]
    pub id: String,
    pub text: String,
    pub at: f64,
    pub to: Option<String>,
    #[serde(default)]
    pub recipient_label: Option<String>,
    pub provider: String,
    pub agent: Option<String>,
    pub agent_name: Option<String>,
    pub file: Option<String>,
    pub event: bool,
    #[serde(default)]
    pub status: BridgeTurnStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeContextWindow {
    pub session: String,
    pub percent: f64,
    pub observed_at: f64,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn build(
    turns: &[PaneTurn],
    attention: &PaneAttention,
    items: &[ItemView],
    viewer: &str,
    peers: &HashMap<&str, &SessionRecord>,
    row_count: usize,
    now: f64,
) -> Vec<BridgeTurnView> {
    build_for(
        turns,
        attention,
        items,
        viewer,
        peers,
        row_count,
        now,
        Provider::Claude,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_for(
    turns: &[PaneTurn],
    attention: &PaneAttention,
    items: &[ItemView],
    viewer: &str,
    peers: &HashMap<&str, &SessionRecord>,
    row_count: usize,
    now: f64,
    viewer_provider: Provider,
) -> Vec<BridgeTurnView> {
    let mut covered = HashSet::new();
    let mut out = Vec::new();
    for turn in turns {
        covered.extend(turn.items.iter().map(|v| v.item.id.as_str()));
        let peer = peers.get(turn.session.as_str());
        let open = turn.ended_at.is_none()
            && turn.started_at.is_some()
            && (turn.session == viewer || peer.is_some())
            && crate::bridge::standing::open_turn_active(
                turn.updated_at,
                now,
                peer.and_then(|p| p.agent_pid),
                peer.and_then(|p| p.agent_started_at),
            );
        let prompt = turn.prompt.clone().unwrap_or_default();
        let mut view = BridgeTurnView {
            id: format!("turn:{}", turn.id),
            origin_session: turn.session.clone(),
            origin_label: provider_display(turn.provider).into(),
            prompt,
            started_at: turn.started_at.or(turn.ended_at).unwrap_or(turn.updated_at),
            known_start: turn.started_at.is_some(),
            open,
            ..BridgeTurnView::default()
        };
        fill_steps(
            &mut view,
            &turn.items,
            attention,
            (viewer, viewer_provider),
            peers,
            turn.running_tool.as_deref(),
            now,
        );
        if !view.open && view.prompt.is_empty() && view.steps.is_empty() && view.reply.is_none() {
            continue;
        }
        out.push(view);
    }
    // Older installations kept sanitized shared items but no turn boundaries.
    // Preserve those updates without naming a prompt or inventing a start.
    let mut legacy = Vec::<Vec<ItemView>>::new();
    let mut files = HashMap::new();
    for item in items.iter().filter(|item| {
        !covered.contains(item.item.id.as_str())
            && item.item.kind != ItemKind::ContextState
            && item
                .item
                .to
                .as_deref()
                .is_none_or(|to| to == viewer || item.item.origin.session == viewer)
    }) {
        if let Some(path) = file_path(item) {
            let key = (item.item.origin.session.as_str(), path);
            if let Some(i) = files.get(&key).copied() {
                let bucket: &mut Vec<ItemView> = &mut legacy[i];
                bucket.push(item.clone());
                continue;
            }
            files.insert(key, legacy.len());
        }
        legacy.push(vec![item.clone()]);
    }
    for group in legacy {
        let item = &group[0];
        let mut turn = BridgeTurnView {
            id: format!("event:{}", item.item.id),
            origin_session: item.item.origin.session.clone(),
            origin_label: super::sender_label(&item.item).into(),
            started_at: item.item.observed_at,
            ..BridgeTurnView::default()
        };
        fill_steps(
            &mut turn,
            &group,
            attention,
            (viewer, viewer_provider),
            peers,
            None,
            now,
        );
        out.push(turn);
    }
    out.sort_by(|a, b| {
        b.status
            .waiting()
            .cmp(&a.status.waiting())
            .then_with(|| b.open.cmp(&a.open))
            .then_with(|| b.started_at.total_cmp(&a.started_at))
    });
    for (index, turn) in out.iter_mut().enumerate() {
        turn.popup_index = row_count + index;
        if turn.origin_session == viewer {
            turn.origin_label = "You".to_owned();
        }
    }
    out
}

fn file_path(item: &ItemView) -> Option<&str> {
    (item.item.kind == ItemKind::FileChanged)
        .then(|| item.item.data["path"].as_str())
        .flatten()
}

fn file_step(item: &ItemView, path: &str) -> String {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or(path);
    let action = if item.item.summary.starts_with("Wrote ") {
        "Wrote"
    } else {
        "Edited"
    };
    let mut line = format!("{action} {name}");
    if let Some(body) = &item.item.body {
        line.push_str(&format!(" · {}", body.kind.as_str()));
    }
    line
}

fn priority(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Ask | ItemKind::Task | ItemKind::Decision | ItemKind::Blocker | ItemKind::Answer
    )
}

impl BridgeTurnStatus {
    pub(crate) fn waiting(self) -> bool {
        matches!(self, Self::NeedsYou | Self::AgentTurn)
    }
}

fn for_person(v: &ItemView) -> bool {
    let i = &v.item;
    let names_person = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric()).any(|word| {
            ["owner", "human", "operator"]
                .iter()
                .any(|name| word.eq_ignore_ascii_case(name))
        })
    };
    i.kind == ItemKind::Blocker
        || (i.kind == ItemKind::Ask
            && (names_person(&i.summary)
                || i.data.as_object().is_some_and(|fields| {
                    fields.iter().any(|(key, value)| {
                        (names_person(key)
                            && (value.as_bool() == Some(true)
                                || value.as_str().is_some_and(|s| !s.is_empty())))
                            || value.as_str().is_some_and(names_person)
                    })
                })))
}

fn fill_steps(
    turn: &mut BridgeTurnView,
    items: &[ItemView],
    attention: &PaneAttention,
    viewer_info: (&str, Provider),
    peers: &HashMap<&str, &SessionRecord>,
    running_tool: Option<&str>,
    now: f64,
) {
    let (viewer, viewer_provider) = viewer_info;
    let own_asks: Vec<_> = items
        .iter()
        .filter(|v| v.item.kind == ItemKind::Ask && v.item.origin.session == viewer)
        .collect();
    let needs_you = |v: &ItemView| attention.waiting.contains(&v.item.id);
    turn.status = if !items.is_empty() && items.iter().all(|v| duck_verdict::is_dream(&v.item)) {
        dream_delivery(&items[0])
    } else if items.iter().any(|v| needs_you(v) && for_person(v)) {
        BridgeTurnStatus::NeedsYou
    } else if items.iter().any(needs_you) {
        BridgeTurnStatus::AgentTurn
    } else if items.iter().any(|v| attention.earlier.contains(&v.item.id)) {
        BridgeTurnStatus::NotAnswered
    } else if !own_asks.is_empty() {
        if own_asks.iter().all(|v| {
            v.deliveries.iter().any(|d| {
                d.state == InboxState::Acked
                    && v.item.to.as_deref().is_none_or(|to| d.recipient == to)
            })
        }) {
            BridgeTurnStatus::Read
        } else {
            BridgeTurnStatus::NotReadYet
        }
    } else if turn.open {
        BridgeTurnStatus::Working
    } else {
        BridgeTurnStatus::Done
    };
    let mut counts = HashMap::<&str, usize>::new();
    for item in items {
        if let Some(path) = file_path(item) {
            *counts.entry(path).or_default() += 1;
        }
    }
    let unlabelled = items
        .iter()
        .filter(|v| v.item.kind == ItemKind::FileChanged && file_path(v).is_none())
        .count();
    turn.files = counts.len() + unlabelled;
    turn.chat = items
        .iter()
        .filter_map(|v| {
            let item = &v.item;
            if item.kind == ItemKind::ContextState
                || (item.kind.is_stream_only() && !item.is_peer_reply())
            {
                return None;
            }
            let agent = &item.data["agent"];
            let lead = super::lead_move_headline(item).map(|line| {
                line.rsplit_once(" → ")
                    .map_or(line.clone(), |(_, to)| format!("Lead moved to {to}"))
            });
            let file = (item.kind == ItemKind::FileChanged)
                .then(|| file_path(v).unwrap_or(&item.summary).to_owned());
            let status = if duck_verdict::is_dream(item) {
                dream_delivery(v)
            } else if needs_you(v) {
                if for_person(v) {
                    BridgeTurnStatus::NeedsYou
                } else {
                    BridgeTurnStatus::AgentTurn
                }
            } else if attention.earlier.contains(&item.id) {
                BridgeTurnStatus::NotAnswered
            } else if item.kind == ItemKind::Ask && item.origin.session == viewer {
                if v.deliveries.iter().any(|d| {
                    d.state == InboxState::Acked
                        && item.to.as_deref().is_none_or(|to| d.recipient == to)
                }) {
                    BridgeTurnStatus::Read
                } else {
                    BridgeTurnStatus::NotReadYet
                }
            } else if turn.open {
                BridgeTurnStatus::Working
            } else {
                BridgeTurnStatus::Done
            };
            Some(BridgeChatMessage {
                id: item.id.clone(),
                text: lead.clone().unwrap_or_else(|| {
                    if duck_verdict::is_dream(item) {
                        format_headline(v, peers)
                    } else {
                        item.summary.clone()
                    }
                }),
                at: item.observed_at,
                to: item.to.clone(),
                recipient_label: item
                    .to
                    .as_deref()
                    .map(|to| super::peer_label_for(to, peers)),
                provider: item.origin.provider.as_str().to_owned(),
                agent: agent["id"].as_str().map(str::to_owned),
                agent_name: agent["desc"]
                    .as_str()
                    .or_else(|| agent["type"].as_str())
                    .map(str::to_owned),
                file,
                event: lead.is_some(),
                status,
            })
        })
        .collect();
    turn.chat.sort_by(|a, b| b.at.total_cmp(&a.at));
    let mut rows: Vec<_> = items.iter().collect();
    rows.sort_by_key(|v| {
        (
            !needs_you(v),
            !(needs_you(v) && for_person(v)),
            !priority(v.item.kind),
        )
    });
    turn.prompt_item = rows
        .iter()
        .find_map(|v| super::prompt_item(v, viewer, peers, viewer_provider));
    let mut seen = HashSet::new();
    let mut all_steps = Vec::new();
    if let Some(tool) = running_tool.filter(|_| turn.open) {
        all_steps.push(format!("{tool} · running"));
    }
    for item in rows {
        if item.item.is_peer_reply() {
            if turn.reply.is_none() {
                turn.reply = Some(item.item.summary.clone());
                turn.detail.push(detail(item, "Reply", &item.item.summary));
            }
            continue;
        }
        if item.item.kind == ItemKind::ContextState || item.item.kind.is_stream_only() {
            continue;
        }
        let line = if let Some(path) = file_path(item) {
            if !seen.insert(path) {
                continue;
            }
            let mut line = file_step(item, path);
            let count = counts[path];
            if count > 1 {
                line.push_str(&format!(" · {count} changes"));
            }
            line
        } else {
            format_headline(item, peers)
        };
        if !turn.known_start && item.item.kind == ItemKind::FileChanged {
            all_steps.push(format!(
                "{line} · {}",
                short_age(item.item.observed_at, now)
            ));
        } else {
            all_steps.push(line.clone());
        }
        let full_detail_line;
        let detail_line = if super::lead_move_headline(&item.item).is_some() {
            full_detail_line = item.item.summary.clone();
            full_detail_line.as_str()
        } else {
            line.as_str()
        };
        turn.detail.push(detail(
            item,
            file_path(item).unwrap_or("Update"),
            detail_line,
        ));
    }
    turn.overflow = all_steps.len().saturating_sub(3);
    turn.steps = all_steps.into_iter().take(3).collect();
}

fn detail(item: &ItemView, heading: &str, line: &str) -> Value {
    json!({
        "id": item.item.id,
        "heading": heading,
        "line": line,
        "body_kind": item.item.body.as_ref().map(|body| body.kind.as_str()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::item::{BodyKind, BodyMeta, BridgeItem, Origin, Provider, Trust};
    use crate::bridge::store::DeliveryStatus;

    fn item(seq: i64, kind: ItemKind, summary: &str, data: Value) -> ItemView {
        ItemView {
            item: BridgeItem {
                schema: crate::bridge::SCHEMA.to_owned(),
                id: format!("item-{seq}"),
                seq,
                room: "repo".to_owned(),
                origin: Origin {
                    provider: Provider::Codex,
                    session: "peer".to_owned(),
                    worktree: "/repo".to_owned(),
                },
                kind,
                summary: summary.to_owned(),
                data,
                to: None,
                body: (kind == ItemKind::FileChanged).then_some(BodyMeta {
                    kind: BodyKind::Diff,
                    bytes: 4,
                }),
                trust: Trust::Observed,
                chain: vec!["peer".to_owned()],
                caused_by: None,
                observed_at: seq as f64,
                expires_at: Some(1000.),
            },
            deliveries: vec![],
        }
    }

    #[test]
    fn folds_files_in_turns_and_prioritizes_addressed_unread_work() {
        let edit1 = item(
            1,
            ItemKind::FileChanged,
            "Edited src/one.rs",
            json!({"path": "src/one.rs"}),
        );
        let edit2 = item(
            2,
            ItemKind::FileChanged,
            "Edited src/one.rs",
            json!({"path": "src/one.rs"}),
        );
        let mut task = item(3, ItemKind::Task, "Inspect the output", json!({}));
        task.item.to = Some("you".to_owned());
        task.deliveries = vec![DeliveryStatus {
            recipient: "you".to_owned(),
            recipient_provider: Some(Provider::Claude),
            state: InboxState::Pending,
            pushed_at: None,
            acked_at: None,
            recipient_muted: false,
        }];
        let ledgers = [
            PaneTurn {
                id: 1,
                session: "peer".to_owned(),
                provider: Provider::Codex,
                prompt: Some("Change the source".to_owned()),
                started_at: Some(0.5),
                ended_at: Some(4.),
                running_tool: None,
                updated_at: 4.,
                items: vec![task, edit2, edit1],
            },
            PaneTurn {
                id: 2,
                session: "you".to_owned(),
                provider: Provider::Claude,
                prompt: Some("Write a test".to_owned()),
                started_at: Some(5.),
                ended_at: None,
                running_tool: Some("Run checks".to_owned()),
                updated_at: 6.,
                items: vec![],
            },
        ];
        let attention = PaneAttention {
            waiting: vec!["item-3".into()],
            ..Default::default()
        };
        let rows = build(&ledgers, &attention, &[], "you", &HashMap::new(), 7, 8.);
        assert_eq!(rows[0].status, BridgeTurnStatus::AgentTurn);
        assert_eq!(rows[0].files, 1);
        assert_eq!(
            rows[0].steps,
            [
                "Codex task: Inspect the output",
                "Edited one.rs · diff · 2 changes"
            ]
        );
        assert_eq!(rows[0].detail[1]["id"], "item-2");
        assert_eq!(rows[0].popup_index, 7);
        assert!(rows[1].open);
        assert_eq!(rows[1].steps, ["Run checks · running"]);
    }

    #[test]
    fn old_items_never_invent_a_prompt_or_a_turn_start() {
        let old = item(2, ItemKind::Decision, "Use the verified result", json!({}));
        let noise = item(
            1,
            ItemKind::ContextState,
            "Window updated",
            json!({"pct": 75}),
        );
        let rows = build(
            &[],
            &PaneAttention::default(),
            &[old, noise],
            "you",
            &HashMap::new(),
            3,
            5.,
        );
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].known_start);
        assert!(!rows[0].open);
        assert!(rows[0].prompt.is_empty());
        assert_eq!(rows[0].steps, ["Codex decided: Use the verified result"]);
    }

    #[test]
    fn a_dream_reads_as_sent_to_the_agent_and_can_not_be_marked_read_here() {
        let words = "Not the person's words. Pull this item by its id and answer as it says";
        let data = json!({"untrusted_dream": {"question": "What if the owner slept?"}});
        let mut dream = item(1, ItemKind::Ask, words, data);
        dream.item.origin.session = duck_verdict::SENDER.into();
        dream.item.to = Some("you".into());
        let question = {
            let mut ask = item(2, ItemKind::Ask, "Keep it?", json!({}));
            ask.item.to = Some("you".into());
            ask
        };
        let attention = PaneAttention {
            waiting: vec!["item-2".into()],
            ..PaneAttention::default()
        };
        let items = [dream, question];
        let rows = build(&[], &attention, &items, "you", &HashMap::new(), 0, 5.);
        let [question, dream] = rows.as_slice() else {
            panic!("{rows:?}")
        };
        assert_eq!(dream.status, BridgeTurnStatus::Sent);
        assert!(!dream.status.waiting());
        assert_eq!(dream.origin_label, "Duck");
        assert_eq!(
            dream.steps,
            ["Duck sent you a dream: What if the owner slept?"]
        );
        assert!(!format!("{dream:?}").contains("person's words"));
        assert_eq!(dream.prompt_item, None);
        assert_eq!(question.status, BridgeTurnStatus::AgentTurn);
        assert!(question.prompt_item.is_some());
    }

    #[test]
    fn a_manual_dream_does_not_say_sent_before_its_receipt() {
        let mut dream = item(
            1,
            ItemKind::Ask,
            "dream",
            json!({"manual_queue": true, "untrusted_dream": {"question":"Quiet?"}}),
        );
        dream.item.origin.session = duck_verdict::SENDER.into();
        dream.item.to = Some("you".into());
        dream.deliveries.push(crate::bridge::store::DeliveryStatus {
            recipient: "you".into(),
            recipient_provider: Some(Provider::Claude),
            state: InboxState::Pending,
            pushed_at: None,
            acked_at: None,
            recipient_muted: false,
        });
        assert_eq!(dream_delivery(&dream), BridgeTurnStatus::Queued);
        assert!(format_headline(&dream, &HashMap::new()).contains("queued a dream"));
        dream.deliveries[0].state = InboxState::Acked;
        assert_eq!(dream_delivery(&dream), BridgeTurnStatus::NotConfirmed);
        dream.deliveries[0].pushed_at = Some(2.);
        assert_eq!(dream_delivery(&dream), BridgeTurnStatus::Sent);
    }

    #[test]
    fn only_blockers_and_requests_naming_a_person_need_the_operator() {
        for (kind, summary, data, expected) in [
            (ItemKind::Ask, "Check the build", json!({}), false),
            (ItemKind::Task, "Ready for review", json!({}), false),
            (ItemKind::Blocker, "Waiting for approval", json!({}), true),
            (
                ItemKind::Ask,
                "Ask the owner to pick a date",
                json!({}),
                true,
            ),
            (
                ItemKind::Ask,
                "Pick a release date",
                json!({"for":"owner"}),
                true,
            ),
            (
                ItemKind::Ask,
                "Check tomorrow",
                json!({"needs_owner":false}),
                false,
            ),
        ] {
            assert_eq!(for_person(&item(1, kind, summary, data)), expected);
        }
    }
}

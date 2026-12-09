//! Live bridge view-model for the companion pane.
//!
//! Reads `<keep>/bridge.json` and `<keep>/bridge.db` off the hook path. When
//! bridge is off the home card can still read liveness from the session table.
//! - Active room peers, usage and unread count for the home card and `g bridge` hint
//! - Threaded item rows (`ask` paired with `answer` via `caused_by`) rendered in
//!   plain English verbs/sentences with delivery captions under each item
//! - On-demand full body fetch for `ObsCard::Bridge` popups (`read_body_for_pane`)
//! - Pane actions: `w` (toggle on/off), `u` (mute/unmute peer), `h` (accept meter
//!   handoff offer by publishing an addressed `task` — never auto-Enter).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bridge::item::{BodyKind, ItemKind, Origin, Provider};
use crate::bridge::offer::{self, HandoffOffer};
use crate::bridge::scope;
use crate::bridge::store::{self, BridgeStore, InboxState, ItemView, SessionRecord};

const ROOM_BUDGET: Duration = Duration::from_millis(80);
const DEFAULT_MUTE_SECS: f64 = 3600.0;

pub(super) fn attach_running_tool(
    bridge: &mut super::bridge_view::BridgeSnapshot,
    sid: &str,
    tool: &Value,
) {
    let sid = super::paths::vendor_session(sid).map_or(sid, |(_, id)| id);
    let lane = bridge.card.viewer_lane();
    let (Some(name), Some(at)) = (tool["name"].as_str(), tool["at"].as_f64()) else {
        return;
    };
    let Some(turn) = bridge
        .turns
        .iter_mut()
        .find(|t| t.open && t.origin_session == sid && at >= t.started_at)
    else {
        return;
    };
    let line = format!("{name} · running");
    let after_waiting = usize::from(turn.status.waiting() && !turn.steps.is_empty());
    turn.steps.insert(after_waiting, line);
    if turn.steps.len() > 3 {
        turn.steps.pop();
        turn.overflow += 1;
    }
    turn.detail
        .insert(0, json!({"heading":"Running tool", "line":name}));
    if let Some(node) = bridge.card.nodes.iter_mut().find(|n| n.lane == lane) {
        node.event_id
            .get_or_insert_with(String::new)
            .push_str(&format!(";tool:{at}:{name}"));
    }
}

mod balance;
mod bg_tasks;
mod card;
pub(crate) mod children;
pub(crate) mod node_status;
mod runs_info;
pub(crate) mod teams;
pub use card::{ApiMeter, BridgeCardSnapshot, BridgeGauge, BridgeLane, BridgeNode};
pub use children::BridgeChild;
pub use runs_info::BridgeRunDetail;
pub use teams::BridgeTeam;
mod team_view;
mod turns;
pub use team_view::{attach_team, team_item, team_view, TEAM_ID};
pub use turns::{BridgeContextWindow, BridgeTurnStatus, BridgeTurnView};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgePeerView {
    pub session: String,
    pub provider: String,
    pub label: String,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_item: Option<Value>,
    pub id: String,
    pub room: String,
    pub origin_session: String,
    pub origin_label: String,
    pub kind: String,
    pub headline: String,
    pub caption: String,
    pub threaded_reply: bool,
    pub has_body: bool,
    pub body_kind: Option<String>,
    pub body_bytes: usize,
    pub observed_at: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BridgeSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_notice: Option<String>,
    pub enabled: bool,
    pub room: Option<String>,
    pub peers: Vec<BridgePeerView>,
    pub unread: usize,
    pub rows: Vec<BridgeRow>,
    pub offer_summary: Option<String>,
    #[serde(default)]
    pub card: BridgeCardSnapshot,
    #[serde(default)]
    pub turns: Vec<BridgeTurnView>,
    #[serde(default)]
    pub context_windows: Vec<BridgeContextWindow>,
    /// Every session in the room, lead first, this pane's own session always in it: the
    /// header's row 2 and the Team sheet (HEADER1). Set by `attach_team`.
    #[serde(default)]
    pub team: Vec<crate::bridge::team::TeamMember>,
}

pub fn provider_display(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Agy => "agy",
    }
}

fn short_age(observed_at: f64, now: f64) -> String {
    let ago = (now - observed_at).max(0.0);
    if ago < 60.0 {
        "just now".into()
    } else if ago < 3600.0 {
        format!("{}m ago", (ago / 60.0).floor() as i64)
    } else {
        format!("{}h ago", (ago / 3600.0).floor() as i64)
    }
}

fn peer_label_for(session: &str, peer_map: &HashMap<&str, &SessionRecord>) -> String {
    if let Some(p) = peer_map.get(session) {
        provider_display(p.provider).to_string()
    } else {
        let short: String = session.chars().take(8).collect();
        short
    }
}

/// `Claude subagent (Reel worker) ` for an item a child published (`data.agent`, written only
/// by CSR); the plain provider name for every other item. Always starts with the provider name.
fn headline_who(item: &crate::bridge::item::BridgeItem) -> String {
    let who = provider_display(item.origin.provider);
    let Some(agent) = item.data.get("agent").filter(|a| a.is_object()) else {
        return who.to_owned();
    };
    let name = ["desc", "type"]
        .iter()
        .filter_map(|key| agent[*key].as_str())
        .map(str::trim)
        .find(|s| !s.is_empty());
    match name {
        Some(name) => format!(
            "{who} subagent ({})",
            crate::bridge::item::truncate_utf8(name, 40)
        ),
        None => format!("{who} subagent"),
    }
}

fn display_width(s: &str) -> usize {
    ratatui::text::Span::raw(s).width()
}

fn char_display_width(c: char) -> usize {
    let mut buf = [0u8; 4];
    display_width(c.encode_utf8(&mut buf))
}

fn compact_pane_name(name: &str, max_cols: usize) -> String {
    if display_width(name) <= max_cols || max_cols < 3 {
        return name.to_owned();
    }
    let chars: Vec<(char, usize)> = name.chars().map(|c| (c, char_display_width(c))).collect();
    let budget = max_cols - 1;
    let head_budget = budget.div_ceil(2);
    let mut head = String::new();
    let mut head_w = 0usize;
    let mut head_idx = 0usize;
    for &(c, w) in &chars {
        if head_w + w > head_budget {
            break;
        }
        head.push(c);
        head_w += w;
        head_idx += 1;
    }
    let tail_budget = budget.saturating_sub(head_w);
    let mut tail_chars: Vec<char> = Vec::new();
    let mut tail_w = 0usize;
    for &(c, w) in chars[head_idx..].iter().rev() {
        if tail_w + w > tail_budget {
            break;
        }
        tail_chars.push(c);
        tail_w += w;
    }
    tail_chars.reverse();
    let tail: String = tail_chars.into_iter().collect();
    format!("{head}…{tail}")
}

fn parse_lead_move_names(summary: &str) -> Option<(String, String)> {
    let rest = summary
        .strip_prefix("lead moved from ")
        .or_else(|| summary.strip_prefix("Lead moved from "))?;
    let (from_part, after_from) = rest.split_once(" to ")?;
    let to_part = after_from
        .split_once(" at ")
        .map(|(head, _)| head)
        .unwrap_or(after_from);
    let clean_side = |s: &str| s.split(" (").next().unwrap_or(s).trim().to_owned();
    let from = clean_side(from_part);
    let to = clean_side(to_part);
    (!from.is_empty() && !to.is_empty()).then_some((from, to))
}

pub(super) fn lead_move_headline(item: &crate::bridge::item::BridgeItem) -> Option<String> {
    if item.kind != ItemKind::Decision || item.trust != crate::bridge::item::Trust::Observed {
        return None;
    }
    let (from_raw, to_raw) = if let Some(mv) = item.data.get("lead_move").filter(|v| v.is_object())
    {
        let to = mv["to_name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let from = mv["from_name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unassigned");
        (from.to_owned(), to.to_owned())
    } else {
        parse_lead_move_names(&item.summary)?
    };
    if from_raw == "unassigned" {
        return Some(format!("Lead → {}", compact_pane_name(&to_raw, 28)));
    }
    Some(format!(
        "Lead {} → {}",
        compact_pane_name(&from_raw, 13),
        compact_pane_name(&to_raw, 13)
    ))
}

fn format_headline(view: &ItemView, peer_map: &HashMap<&str, &SessionRecord>) -> String {
    let item = &view.item;
    let who = headline_who(item);
    let summary = item.summary.trim();
    match item.kind {
        ItemKind::FileChanged => {
            if let Some(rest) = summary.strip_prefix("Edited ") {
                format!("{who} edited {rest}")
            } else if let Some(rest) = summary.strip_prefix("Wrote ") {
                format!("{who} wrote {rest}")
            } else {
                format!("{who} updated {summary}")
            }
        }
        ItemKind::Ask => {
            if let Some(to) = item.to.as_deref() {
                let target = peer_label_for(to, peer_map);
                format!("{who} asked {target}: {summary}")
            } else {
                format!("{who} asked: {summary}")
            }
        }
        ItemKind::Answer => format!("{who} answered: {summary}"),
        ItemKind::Blocker => format!("{who} hit a blocker: {summary}"),
        ItemKind::Decision => {
            lead_move_headline(item).unwrap_or_else(|| format!("{who} decided: {summary}"))
        }
        ItemKind::Task => {
            if summary.starts_with("Hand off ") {
                summary.to_string()
            } else {
                format!("{who} task: {summary}")
            }
        }
        ItemKind::WaitingOn => format!("{who} is waiting: {summary}"),
        ItemKind::ContextState => summary.to_string(),
        ItemKind::Turn => format!("{who} turn: {summary}"),
    }
}

fn format_caption(view: &ItemView, peer_map: &HashMap<&str, &SessionRecord>, now: f64) -> String {
    let item = &view.item;
    let fresh = item.observed_at > now - crate::bridge::PUSH_WINDOW_SECS;
    let body_tag = match item.body.as_ref().map(|b| b.kind) {
        Some(BodyKind::Diff) => " · diff",
        Some(BodyKind::File) => " · file",
        Some(BodyKind::ToolOutput | BodyKind::Transcript) => " · details",
        None => "",
    };

    if let Some(to) = item.to.as_deref() {
        let target = peer_label_for(to, peer_map);
        let delivery = view.deliveries.iter().find(|d| d.recipient == to);
        let base = if delivery.is_some_and(|d| d.recipient_muted) {
            format!("{target} muted")
        } else {
            match delivery.map(|d| d.state) {
                Some(InboxState::Acked) => {
                    let when = delivery
                        .and_then(|d| d.acked_at)
                        .map(|t| short_age(t, now))
                        .unwrap_or_else(|| "just now".into());
                    format!("{target} read {when}")
                }
                Some(InboxState::Pulled) => format!("{target} pulled"),
                Some(InboxState::Pushed) => format!("sent to {target}"),
                Some(InboxState::Pending) | None if !fresh => {
                    format!("recorded {}", short_age(item.observed_at, now))
                }
                Some(InboxState::Pending) | None => {
                    if item.kind == ItemKind::Ask {
                        format!("asked {target}, waiting")
                    } else {
                        format!("waits for {target}'s next turn")
                    }
                }
            }
        };
        return format!("{base}{body_tag}");
    }

    if view.deliveries.is_empty() {
        return format!("recorded {}{body_tag}", short_age(item.observed_at, now));
    }

    if view.deliveries.iter().all(|d| d.recipient_muted) {
        return format!("muted{body_tag}");
    }

    if let Some(acked) = view
        .deliveries
        .iter()
        .find(|d| d.state == InboxState::Acked)
    {
        let who = peer_label_for(&acked.recipient, peer_map);
        let when = acked
            .acked_at
            .map(|t| short_age(t, now))
            .unwrap_or_else(|| "just now".into());
        return format!("{who} read {when}{body_tag}");
    }

    if let Some(pulled) = view
        .deliveries
        .iter()
        .find(|d| d.state == InboxState::Pulled)
    {
        let who = peer_label_for(&pulled.recipient, peer_map);
        return format!("{who} pulled{body_tag}");
    }

    if let Some(pushed) = view
        .deliveries
        .iter()
        .find(|d| d.state == InboxState::Pushed)
    {
        let who = peer_label_for(&pushed.recipient, peer_map);
        return format!("sent to {who}{body_tag}");
    }

    if let Some(pending) = view
        .deliveries
        .iter()
        .find(|d| fresh && d.state == InboxState::Pending)
    {
        let who = peer_label_for(&pending.recipient, peer_map);
        return format!("waits for {who}'s next turn{body_tag}");
    }

    format!("recorded {}{body_tag}", short_age(item.observed_at, now))
}

/// Order newest-first, pairing any `answer` whose `caused_by` references an `ask`
/// in this snapshot directly beneath that `ask` as a threaded reply.
#[cfg_attr(not(test), allow(dead_code))]
fn build_threaded_rows(
    items: &[ItemView],
    viewer: &str,
    peer_map: &HashMap<&str, &SessionRecord>,
    now: f64,
) -> Vec<BridgeRow> {
    build_threaded_rows_for(items, viewer, peer_map, now, Provider::Claude)
}

fn build_threaded_rows_for(
    items: &[ItemView],
    viewer: &str,
    peer_map: &HashMap<&str, &SessionRecord>,
    now: f64,
    viewer_provider: Provider,
) -> Vec<BridgeRow> {
    let ask_ids: HashSet<&str> = items
        .iter()
        .filter(|v| v.item.kind == ItemKind::Ask)
        .map(|v| v.item.id.as_str())
        .collect();

    let mut replies_by_ask: HashMap<&str, Vec<&ItemView>> = HashMap::new();
    let mut attached_reply_ids: HashSet<&str> = HashSet::new();
    for v in items {
        if v.item.kind == ItemKind::Answer {
            if let Some(parent) = v.item.caused_by.as_deref().filter(|p| ask_ids.contains(p)) {
                replies_by_ask.entry(parent).or_default().push(v);
                attached_reply_ids.insert(v.item.id.as_str());
            }
        }
    }
    // Replies under an ask read chronologically (oldest reply first).
    for list in replies_by_ask.values_mut() {
        list.sort_by_key(|v| v.item.seq);
    }

    let make_row = |v: &ItemView, threaded_reply: bool| {
        let lead_move = lead_move_headline(&v.item);
        let origin_label = if lead_move.is_some() {
            "Lead".to_owned()
        } else {
            provider_display(v.item.origin.provider).to_string()
        };
        let headline = lead_move.unwrap_or_else(|| format_headline(v, peer_map));
        BridgeRow {
            prompt_item: prompt_item(v, viewer, peer_map, viewer_provider),
            id: v.item.id.clone(),
            room: v.item.room.clone(),
            origin_session: v.item.origin.session.clone(),
            origin_label,
            kind: v.item.kind.as_str().to_string(),
            headline,
            caption: format_caption(v, peer_map, now),
            threaded_reply,
            has_body: v.item.body.is_some(),
            body_kind: v.item.body.as_ref().map(|b| b.kind.as_str().to_string()),
            body_bytes: v.item.body.as_ref().map_or(0, |b| b.bytes),
            observed_at: v.item.observed_at,
        }
    };

    let mut rows = Vec::with_capacity(items.len());
    for v in items {
        if attached_reply_ids.contains(v.item.id.as_str()) {
            continue;
        }
        rows.push(make_row(v, false));
        if let Some(replies) = replies_by_ask.get(v.item.id.as_str()) {
            for r in replies {
                rows.push(make_row(r, true));
            }
        }
    }
    rows
}

/// Read the room's current live bridge snapshot for the companion pane.
/// When the bridge is off, never opens `bridge.db`.
pub fn load_snapshot(keep: &Path, repo: &Path, viewer_sid: &str, now: f64) -> BridgeSnapshot {
    let qualified = viewer_sid;
    let viewer_sid = super::paths::vendor_session(qualified).map_or(qualified, |(_, id)| id);
    if !scope::is_enabled(keep) {
        return BridgeSnapshot::default();
    }
    let Some((room, _)) = scope::resolve_room_in(keep, repo, Instant::now() + ROOM_BUDGET) else {
        return BridgeSnapshot {
            enabled: true,
            ..Default::default()
        };
    };
    let db_path = store::default_path(keep);
    if !db_path.exists() {
        return BridgeSnapshot {
            enabled: true,
            room: Some(room),
            ..Default::default()
        };
    }
    let Ok(store) = BridgeStore::open_for_hook(&db_path) else {
        return BridgeSnapshot {
            enabled: true,
            room: Some(room),
            ..Default::default()
        };
    };
    // A child shows within a pane refresh of its spawn. The scan writes only on a change, and
    // returns before reading a folder when Claude is not consented.
    crate::bridge::agents::scan_claude(keep, &store, Some(&room), now);
    let viewer = (!viewer_sid.trim().is_empty()).then_some(viewer_sid);
    let Ok((snap, card_items)) = store.pane_room_snapshot(&room, viewer, 40, now) else {
        return BridgeSnapshot {
            enabled: true,
            room: Some(room),
            ..Default::default()
        };
    };
    let peer_map: HashMap<&str, &SessionRecord> =
        snap.peers.iter().map(|p| (p.session.as_str(), p)).collect();
    let peers = snap
        .peers
        .iter()
        .map(|p| BridgePeerView {
            session: p.session.clone(),
            provider: p.provider.as_str().to_string(),
            label: provider_display(p.provider).to_string(),
            muted: p.muted_until.is_some_and(|u| u > now),
        })
        .collect();
    let viewer_provider = super::vendor_copy::session_provider(qualified);
    let rows = build_threaded_rows_for(&snap.items, viewer_sid, &peer_map, now, viewer_provider);
    let turns = turns::build_for(
        &card_items.turns,
        &card_items.attention,
        &snap.items,
        viewer_sid,
        &peer_map,
        rows.len(),
        now,
        viewer_provider,
    );
    let context_windows = snap
        .peers
        .iter()
        .filter_map(|peer| {
            let &(observed_at, percent) = card_items.context_percent.get(&peer.session)?;
            Some(BridgeContextWindow {
                session: peer.session.clone(),
                percent,
                observed_at,
            })
        })
        .collect();
    let mut card = BridgeCardSnapshot::from_room(qualified, &snap.peers, card_items, &rows, now);
    card.item_count = rows.len() + card.folded_updates;
    let team_viewer = crate::bridge::team::Viewer {
        session: qualified,
        ..Default::default()
    };
    let team =
        crate::bridge::team::roster(keep, &store, &room, team_viewer, now).unwrap_or_default();
    BridgeSnapshot {
        team,
        action_notice: None,
        enabled: true,
        room: Some(room),
        peers,
        unread: snap.unread_count,
        rows,
        offer_summary: None,
        card,
        turns,
        context_windows,
    }
}

/// Cheap fingerprint for `companion/gate.rs` so the pane redraws when bridge state changes.
pub fn bridge_fingerprint(keep: &Path, repo: &Path, now: f64) -> u64 {
    use std::hash::{Hash, Hasher};
    let enabled = scope::is_enabled(keep);
    if !enabled {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    enabled.hash(&mut h);
    if let Some((room, _)) = scope::resolve_room(repo, Instant::now() + ROOM_BUDGET) {
        let db_path = store::default_path(keep);
        if db_path.exists() {
            if let Ok(fp) = BridgeStore::open_for_hook(&db_path)
                .and_then(|store| store.room_fingerprint(&room, now))
            {
                fp.hash(&mut h);
            }
        }
    }
    h.finish()
}

/// Compact text summary for the main view's T1 `agents` bar when bridge peers or
/// unread items are present. Never goes into hero meta.
pub fn agents_bar_summary(bridge: &BridgeSnapshot) -> Option<String> {
    if !bridge.enabled || (bridge.peers.is_empty() && bridge.unread == 0) {
        return None;
    }
    let mut names: Vec<String> = Vec::new();
    for p in &bridge.peers {
        let tag = if p.muted {
            format!("{} (muted)", p.label)
        } else {
            p.label.clone()
        };
        if !names.contains(&tag) {
            names.push(tag);
        }
    }
    let peer_str = if names.is_empty() {
        "active".to_string()
    } else {
        names.join(", ")
    };
    if bridge.unread > 0 {
        Some(format!("Bridge: {peer_str} · {} unread · g", bridge.unread))
    } else {
        Some(format!("Bridge: {peer_str} · g"))
    }
}

/// Convert rows into lightweight JSON items for `Composition::bridge_items`
/// (bodies are NOT loaded until the operator opens the popup).
pub fn popup_items_stub(rows: &[BridgeRow]) -> Vec<Value> {
    rows.iter()
        .map(|r| {
            json!({
                "id": r.id,
                "prompt_item": r.prompt_item,
                "room": r.room,
                "origin_label": r.origin_label,
                "origin_session": r.origin_session,
                "kind": r.kind,
                "headline": r.headline,
                "caption": r.caption,
                "has_body": r.has_body,
                "body_kind": r.body_kind,
                "body_bytes": r.body_bytes,
            })
        })
        .collect()
}

/// Keep home row indices stable while appending Bridge page turn popups.
pub fn popup_items_stub_for(bridge: &BridgeSnapshot) -> Vec<Value> {
    let mut out = popup_items_stub(&bridge.rows);
    out.extend(bridge.turns.iter().map(|turn| {
        json!({
            "id": turn.id,
            "prompt_item": turn.prompt_item,
            "primary_action": turn.status.waiting(),
            "room": bridge.room,
            "origin_label": turn.origin_label,
            "origin_session": turn.origin_session,
            "kind": "turn",
            "headline": turn.prompt,
            "caption": format!("{} files", turn.files),
            "turn_detail": turn.detail,
        })
    }));
    // The Team sheet comes last, so the rows' and turns' indices stay where they were.
    out.push(team_item(&bridge.team));
    out
}

fn prompt_item(
    item: &ItemView,
    viewer: &str,
    peers: &HashMap<&str, &SessionRecord>,
    viewer_provider: Provider,
) -> Option<Value> {
    let i = &item.item;
    (i.to.as_deref() == Some(viewer) && i.origin.session != viewer
        && matches!(i.kind, ItemKind::Ask | ItemKind::Blocker | ItemKind::Decision | ItemKind::Task)).then(|| json!({
            "id": i.id,
            "provider": provider_display(i.origin.provider),
            "session": i.origin.session,
            "summary": i.summary,
            "recipient": provider_display(peers.get(viewer).map_or(viewer_provider, |p| p.provider)),
        }))
}

/// Both pointer and keyboard opens acknowledge only this pane's deliveries.
pub(super) fn mark_opened(keep: &Path, viewer: &str, ids: &[String]) {
    let bare = crate::bridge::team::bare(viewer);
    if !bare.is_empty() && !ids.is_empty() && scope::is_enabled(keep) {
        let now = super::paths::now();
        if let Ok(db) = BridgeStore::open_for_hook(&store::default_path(keep)) {
            if db.ack(bare, ids, now).is_ok()
                && matches!(db.has_pending_addressed(bare, now), Ok(false))
            {
                store::clear_addressed_signal(keep, bare);
            }
        }
    }
}

/// Enrich the open popup's bridge item with its full body pulled on demand from `bridge.db`.
pub fn hydrate_popup_items(keep: &Path, items: &[Value], open_id: &str, now: f64) -> Vec<Value> {
    let mut out = items.to_vec();
    let Some(item) = out.iter_mut().find(|v| v["id"] == open_id) else {
        return out;
    };
    if item["turn_detail"].is_array() {
        let room = item["room"].as_str().unwrap_or("").to_owned();
        let Ok(store) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
            return out;
        };
        if let Some(details) = item["turn_detail"].as_array_mut() {
            for detail in details
                .iter_mut()
                .filter(|v| v["body_kind"].is_string())
                .take(16)
            {
                if let Some(id) = detail["id"].as_str() {
                    if let Ok(Some((_, text))) = store.read_body_for_pane(&room, id, now) {
                        detail["body_text"] = json!(text);
                    }
                }
            }
        }
        return out;
    }
    if item["has_body"] != true || item["body_text"].is_string() {
        return out;
    }
    let room = item["room"].as_str().unwrap_or("");
    if room.is_empty() {
        return out;
    }
    let db_path = store::default_path(keep);
    if let Ok(Some((kind, text))) = BridgeStore::open_for_hook(&db_path)
        .and_then(|store| store.read_body_for_pane(room, open_id, now))
    {
        item["body_kind"] = json!(kind.as_str());
        item["body_text"] = json!(text);
    }
    out
}

/// Build the scrollable `handed::View` for an `ObsCard::Bridge` popup.
pub fn popup_view(item: &Value) -> super::handed::View {
    use super::handed::{Look, Row, Section, View};
    if item["kind"] == "team" {
        return team_view(item);
    }
    if item["kind"] == "stands" {
        return super::stands::view(item);
    }
    let origin = item["origin_label"].as_str().unwrap_or("Peer");
    let kind = item["kind"].as_str().unwrap_or("update").replace('_', " ");
    let caption = item["caption"].as_str().unwrap_or("");
    let headline = item["headline"].as_str().unwrap_or("");

    let mut sections = vec![Section {
        heading: format!("{origin} · {kind}"),
        meta: caption.to_string(),
        look: Look::Plain,
        rows: vec![Row {
            label: None,
            text: headline.to_string(),
        }],
    }];
    if let Some(details) = item["turn_detail"].as_array() {
        for detail in details {
            let head = detail["heading"].as_str().unwrap_or("Update");
            let line = detail["line"].as_str().unwrap_or("");
            let body = detail["body_text"].as_str();
            let text = body.unwrap_or(line);
            let rows = text
                .lines()
                .take(400)
                .map(|line| Row {
                    label: None,
                    text: line.to_owned(),
                })
                .collect();
            sections.push(Section {
                heading: head.to_owned(),
                meta: if body.is_some() {
                    line.to_owned()
                } else {
                    String::new()
                },
                look: if matches!(
                    detail["body_kind"].as_str(),
                    Some("diff" | "file" | "tool_output")
                ) && body.is_some()
                {
                    Look::Code
                } else {
                    Look::Plain
                },
                rows,
            });
        }
    }

    if let Some(body) = item["body_text"].as_str().filter(|s| !s.is_empty()) {
        let (heading, look) = match item["body_kind"].as_str() {
            Some("diff") => ("Diff".to_string(), Look::Code),
            Some("file") => ("File".to_string(), Look::Code),
            Some("tool_output") => ("Output".to_string(), Look::Code),
            Some("transcript") => ("Turn".to_string(), Look::Plain),
            _ => ("Details".to_string(), Look::Code),
        };
        let rows: Vec<Row> = body
            .lines()
            .take(400)
            .map(|l| Row {
                label: None,
                text: l.to_string(),
            })
            .collect();
        sections.push(Section {
            heading,
            meta: format!("{} bytes", body.len()),
            look,
            rows,
        });
    } else if item["has_body"] == true {
        sections.push(Section {
            heading: "Body".to_string(),
            meta: String::new(),
            look: Look::Quiet,
            rows: vec![Row {
                label: None,
                text: "Body no longer stored (expired or pruned).".to_string(),
            }],
        });
    }

    View {
        kicker: format!("From {origin} · {kind}"),
        caption: "Shared locally across sessions in this repository.".into(),
        sections,
    }
}

/// CLI command hint displayed when pressing `w` while the bridge is already enabled.
pub const BRIDGE_OFF_CLI_HINT: &str =
    "To turn the bridge off, run `csr-engine companion bridge off` in a terminal.";

/// Enable the live bridge from the pane (`w` key). Never disables an enabled bridge.
/// Returns `Ok(true)` if turned on, or `Ok(false)` if it was already enabled.
pub fn enable_bridge(keep: &Path, home: &Path) -> Result<bool, String> {
    if scope::consent_state(keep) == Some(true) {
        return Ok(false);
    }
    let vendors = scope::installed_vendors(home);
    scope::set_enabled(keep, true, "pane", &vendors).map_err(|e| format!("{e}"))?;
    Ok(true)
}

pub(crate) fn refresh_setup_notice(keep: &Path, notice: &mut Option<(String, f64)>, now: f64) {
    if notice.as_ref().is_some_and(|(_, until)| now >= *until) {
        *notice = None;
    }
    if notice.is_none() {
        *notice = crate::bridge::setup_vendors::take_notice(keep).map(|text| (text, now + 12.0));
    }
}

/// Mute or unmute the first non-self peer in this repo's room (`u` key).
pub fn toggle_mute_peer(keep: &Path, repo: &Path, viewer_sid: &str, now: f64) -> Option<String> {
    let viewer_sid = super::paths::vendor_session(viewer_sid).map_or(viewer_sid, |(_, id)| id);
    if !scope::is_enabled(keep) {
        return None;
    }
    let (room, _) = scope::resolve_room(repo, Instant::now() + ROOM_BUDGET)?;
    let store = BridgeStore::open(&store::default_path(keep)).ok()?;
    let snap = store.room_snapshot(&room, Some(viewer_sid), 0, now).ok()?;
    let target = snap.peers.iter().find(|p| p.session != viewer_sid)?;
    let is_muted = target.muted_until.is_some_and(|u| u > now);
    let next_until = if is_muted {
        None
    } else {
        Some(now + DEFAULT_MUTE_SECS)
    };
    store.mute_session(&target.session, next_until, now).ok()?;
    let who = provider_display(target.provider);
    Some(if is_muted {
        format!("Unmuted {who}.")
    } else {
        format!("Muted {who} for 1h.")
    })
}

/// Evaluate the pane's meter handoff offer, naming the session's current task
/// when known (newest open shift / story / thread) or falling back to
/// `"Send this session's task to <lane>"`.
pub fn evaluate_pane_offer(
    composition: &super::render::instrument::Composition,
    now: f64,
) -> Option<HandoffOffer> {
    if !super::vendor_copy::is_claude(composition) {
        return None;
    }
    let limits = super::contract::limits(composition);
    let task = current_task_from_composition(composition);
    offer::evaluate_handoff_offer_for_task(&limits, task.as_deref(), now)
}

fn current_task_from_composition(c: &super::render::instrument::Composition) -> Option<String> {
    if let Some(title) = c
        .shifts
        .first()
        .and_then(|s| s["title"].as_str().or_else(|| s["line"].as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(title.to_string());
    }
    if let Some(story) = c
        .story
        .split(['.', '\n'])
        .next()
        .map(str::trim)
        .filter(|s| s.len() >= 6)
    {
        return Some(story.to_string());
    }
    c.open_lost
        .first()
        .and_then(|t| t["title"].as_str().or_else(|| t["line"].as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Publish an accepted meter handoff offer into `bridge.db` (`h` key).
/// Never presses Enter or triggers an unprompted turn.
pub fn accept_handoff_offer(
    keep: &Path,
    repo: &Path,
    viewer_sid: &str,
    offer: &HandoffOffer,
    now: f64,
) -> Option<String> {
    if !scope::is_enabled(keep) {
        return None;
    }
    let (room, worktree) = scope::resolve_room(repo, Instant::now() + ROOM_BUDGET)?;
    let store = BridgeStore::open(&store::default_path(keep)).ok()?;
    let sid = if viewer_sid.trim().is_empty() {
        "pane"
    } else {
        viewer_sid
    };
    let (provider, sid) = super::paths::vendor_session(sid).unwrap_or((Provider::Claude, sid));
    let origin = Origin {
        provider,
        session: sid.to_string(),
        worktree,
    };
    let _ = store::ensure_enrolled(&store, &room, &origin, None, now);
    offer::publish_handoff_offer(&store, Some(keep), &room, &origin, offer, now).ok()?;
    Some(format!(
        "Handed off to {} via the bridge.",
        offer.target_label
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::handed::Look;

    #[test]
    fn popup_view_uses_monospace_code_without_bullets_for_diff_file_and_tool_output() {
        for (kind, expect_heading) in [
            ("diff", "Diff"),
            ("file", "File"),
            ("tool_output", "Output"),
        ] {
            let item = json!({
                "origin_label": "Codex",
                "kind": "file_changed",
                "caption": "sent",
                "headline": "Codex edited src/store.rs",
                "body_kind": kind,
                "body_text": "--- src/store.rs\n+++ src/store.rs\n@@ -1 +1 @@\n-fn old() {}\n+fn new() {}\n",
                "has_body": true,
            });
            let view = popup_view(&item);
            assert_eq!(view.sections.len(), 2);
            assert_eq!(view.sections[1].heading, expect_heading);
            assert_eq!(
                view.sections[1].look,
                Look::Code,
                "{kind} body must render with Look::Code (no bullets)"
            );
            let plain = view.plain_titled("Bridge");
            assert!(plain.contains("-fn old() {}\n+fn new() {}\n"), "{plain}");
            assert!(
                !plain.contains("- -fn old() {}") && !plain.contains("- +fn new() {}"),
                "plain copy must not prefix diff lines with bullets: {plain}"
            );
        }

        let turn_item = json!({
            "origin_label": "Claude",
            "kind": "answer",
            "caption": "read",
            "headline": "Lead review notes",
            "body_kind": "transcript",
            "body_text": "Plain paragraph line",
            "has_body": true,
        });
        let turn_view = popup_view(&turn_item);
        assert_eq!(turn_view.sections[1].look, Look::Plain);
    }

    #[test]
    fn pane_lead_move_row_names_both_sessions_within_35_cols() {
        let now = 1_800_000_000.0;
        let item = crate::bridge::item::BridgeItem {
            schema: crate::bridge::SCHEMA.into(),
            id: "b1_0123456789abcdef".into(),
            seq: 1,
            room: "r_0123456789ab".into(),
            origin: Origin {
                provider: Provider::Claude,
                session: "a07ff42f-0000-0000-0000-000000000001".into(),
                worktree: "/repo".into(),
            },
            kind: ItemKind::Decision,
            summary: "lead moved from csr-engine-3b (Claude, 0c829848, 46% left) to csr-engine-7c (Claude, a07ff42f, 46% left) at 07:13 PT, term 1: the owner is typing in csr-engine-7c and csr-engine-3b was unattended 510 min; csr-engine-3b now observes".into(),
            data: json!({
                "lead_move": {
                    "from_name": "csr-engine-3b",
                    "from_session": "0c829848-0000-0000-0000-000000000002",
                    "to_name": "csr-engine-7c",
                    "to_session": "a07ff42f-0000-0000-0000-000000000001",
                    "term": 1
                }
            }),
            to: None,
            body: None,
            trust: crate::bridge::item::Trust::Observed,
            chain: vec![],
            caused_by: None,
            observed_at: now,
            expires_at: None,
        };
        let view = ItemView {
            item,
            deliveries: vec![],
        };
        let rows = build_threaded_rows(&[view], "viewer", &HashMap::new(), now);
        assert_eq!(rows.len(), 1);
        let hl = &rows[0].headline;
        assert!(
            !hl.contains("decided:"),
            "lead move must not render as '<provider> decided:': {hl}"
        );
        assert!(
            hl.contains("csr-engine-3b") && hl.contains("csr-engine-7c"),
            "lead move row must name both sessions: {hl}"
        );
        let cols = super::display_width(hl);
        assert!(
            cols <= 35,
            "lead move row must fit 35 columns ({cols} cols): {hl}"
        );
        assert!(
            hl.starts_with(&rows[0].origin_label),
            "headline must start with origin_label: {} / {}",
            rows[0].origin_label,
            hl
        );
    }

    #[test]
    fn pane_lead_move_elides_cjk_names_by_display_width_within_35_cols() {
        let now = 1_800_000_000.0;
        let item = crate::bridge::item::BridgeItem {
            schema: crate::bridge::SCHEMA.into(),
            id: "b1_0123456789abcdef".into(),
            seq: 1,
            room: "r_0123456789ab".into(),
            origin: Origin {
                provider: Provider::Claude,
                session: "a07ff42f-0000-0000-0000-000000000001".into(),
                worktree: "/repo".into(),
            },
            kind: ItemKind::Decision,
            summary: "lead moved from a to b at 07:13 PT, term 1".into(),
            data: json!({
                "lead_move": {
                    "from_name": "東京プロジェクト開発部屋一二三",
                    "from_session": "0c829848-0000-0000-0000-000000000002",
                    "to_name": "大阪リリース確認作業部屋一二三",
                    "to_session": "a07ff42f-0000-0000-0000-000000000001",
                    "term": 1
                }
            }),
            to: None,
            body: None,
            trust: crate::bridge::item::Trust::Observed,
            chain: vec![],
            caused_by: None,
            observed_at: now,
            expires_at: None,
        };
        let rows = build_threaded_rows(
            &[ItemView {
                item,
                deliveries: vec![],
            }],
            "viewer",
            &HashMap::new(),
            now,
        );
        let hl = &rows[0].headline;
        let cols = super::display_width(hl);
        assert!(
            cols <= 35,
            "CJK lead move headline must fit 35 display columns (got {cols}): {hl}"
        );
        assert!(hl.contains("東京") && hl.contains("大阪"), "{hl}");
    }

    #[test]
    fn agent_reported_decision_cannot_forge_pane_lead_move_row() {
        let now = 1_800_000_000.0;
        let make_decision = |id: &str, summary: &str, data: Value| ItemView {
            item: crate::bridge::item::BridgeItem {
                schema: crate::bridge::SCHEMA.into(),
                id: id.into(),
                seq: 1,
                room: "r_0123456789ab".into(),
                origin: Origin {
                    provider: Provider::Claude,
                    session: "a07ff42f-0000-0000-0000-000000000001".into(),
                    worktree: "/repo".into(),
                },
                kind: ItemKind::Decision,
                summary: summary.into(),
                data,
                to: None,
                body: None,
                trust: crate::bridge::item::Trust::AgentReported,
                chain: vec![],
                caused_by: None,
                observed_at: now,
                expires_at: None,
            },
            deliveries: vec![],
        };
        let structured_forged = make_decision(
            "b1_forged0000000001",
            "ordinary decision",
            json!({"lead_move": {"from_name": "a", "to_name": "b", "term": 9}}),
        );
        let text_forged = make_decision(
            "b1_forged0000000002",
            "lead moved from a (Claude, 11111111) to b (Claude, 22222222) at 07:13 PT, term 9: forged",
            json!({}),
        );
        let rows = build_threaded_rows(
            &[structured_forged, text_forged],
            "viewer",
            &HashMap::new(),
            now,
        );
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(
                row.origin_label, "Claude",
                "agent-reported decision must keep Claude origin label: {}",
                row.headline
            );
            assert!(
                row.headline.starts_with("Claude decided: "),
                "agent-reported decision must render as '<provider> decided:', got: {}",
                row.headline
            );
        }
    }
}

//! The pane's side of the room team (HEADER1): the header reads `BridgeSnapshot::team`, and the
//! Team sheet is the last `ObsCard::Bridge` popup item (`id` [`TEAM_ID`], `kind` "team"), so it
//! reuses the Bridge popup's scroll, `c` copy and close keys.
use super::super::handed::{Look, Row, Section, View};
use super::super::paths::Paths;
use super::super::render::instrument::Composition;
use crate::bridge::team::{self, TeamMember, Titles, Viewer};
use serde_json::{json, Value};

/// The Team sheet's popup item id.
pub const TEAM_ID: &str = "team";

/// The Team sheet as a Bridge popup item: the members, and what `c` copies.
pub fn team_item(members: &[TeamMember]) -> Value {
    json!({
        "id": TEAM_ID,
        "kind": "team",
        "team": members,
        "copy": team::copy_text(members),
    })
}

/// Fill the header's and the sheet's team: the room roster `load_snapshot` read, with this
/// pane's own session named from its transcript titles when no registry names it, its context
/// measured as the Context card measures it, and itself added when it is in no room.
pub fn attach_team(c: &mut Composition, paths: &Paths, sid: &str, s: &Value) {
    let titles = Titles {
        rename: s["custom_title"].as_str(),
        ai_title: s["title"].as_str(),
    };
    let ctx = crate::companion::contract::context(c).and_then(|f| team::percent_of(f.used, f.max));
    let viewer = Viewer {
        session: sid,
        provider: None,
        titles,
        ctx_percent: ctx,
    };
    let mut members = std::mem::take(&mut c.bridge.team);
    match members.iter_mut().find(|m| m.you) {
        Some(me) => {
            if matches!(me.name_source.as_str(), "fallback" | "dream") {
                let solo = team::solo(&paths.home, viewer);
                me.name = solo.name;
                me.name_source = solo.name_source;
                me.send_name = solo.send_name;
            }
            if ctx.is_some() {
                me.ctx_percent = ctx;
            }
        }
        None if !sid.is_empty() => members.push(team::solo(&paths.home, viewer)),
        None => {}
    }
    team::sort(&mut members);
    crate::companion::work_name::attach(&paths.keep, &mut members, c.now);
    let item = team_item(&members);
    c.bridge.team = members;
    match c.bridge_items.iter_mut().find(|i| i["id"] == TEAM_ID) {
        Some(slot) => *slot = item,
        None => c.bridge_items.push(item),
    }
    // "Where the work stands" rides the Bridge popup after the Team sheet: it reads the team's
    // name for this session.
    crate::companion::stands::attach(c, paths, sid, s);
}

/// The Team sheet: one section per session, lead first, `you` marked, the full id and the
/// worktree on a quiet line under each.
pub fn team_view(item: &Value) -> View {
    let members: Vec<TeamMember> = serde_json::from_value(item["team"].clone()).unwrap_or_default();
    let sections = members
        .iter()
        .map(|m| {
            let model = if m.model.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.model)
            };
            let handle = if m.provider == "claude"
                && !matches!(m.name_source.as_str(), "" | "registry" | "fallback")
            {
                let addr = m
                    .send_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        team::fallback_name(crate::bridge::item::Provider::Claude, &m.session)
                    });
                if !addr.is_empty() && addr != m.name {
                    format!(" · {addr}")
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let mut rows = vec![Row {
                label: None,
                text: format!(
                    "{}{model}{handle} · {} · {}",
                    m.vendor(),
                    m.ctx_label(),
                    m.state
                ),
            }];
            let mut id = format!("id {}", m.session);
            if let Some(run) = &m.run {
                id.push_str(&format!(" · run {} {}", run.label, run.id));
            }
            rows.push(Row {
                label: None,
                text: id,
            });
            if !m.worktree.is_empty() {
                rows.push(Row {
                    label: None,
                    text: m.worktree.clone(),
                });
            }
            Section {
                heading: m.name.clone(),
                meta: m.role_word().to_owned(),
                look: Look::Plain,
                rows,
            }
        })
        .collect();
    View {
        kicker: format!(
            "{} session{} · c copies addresses",
            members.len(),
            if members.len() == 1 { "" } else { "s" }
        ),
        caption: "Names as the owner and the agents use them.".into(),
        sections,
    }
}

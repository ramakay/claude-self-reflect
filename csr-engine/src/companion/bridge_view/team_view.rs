//! The pane's side of the room team (HEADER1): the header reads `BridgeSnapshot::team`, and the
//! Team sheet is the last `ObsCard::Bridge` popup item (`id` [`TEAM_ID`], `kind` "team"), so it
//! reuses the Bridge popup's scroll, `c` copy and close keys.
use super::super::handed::{Look, Row, Section, View};
use super::super::paths::Paths;
use super::super::render::instrument::Composition;
use crate::bridge::team::{self, TeamMember, Titles, Viewer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::BridgeSnapshot;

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

/// Invite metadata belongs to a verified member of the currently resolved room only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamInvitation {
    room: String,
    folder: String,
    name: String,
    contact: String,
}

impl TeamInvitation {
    pub(super) fn new(room: &str, folder: &str, name: &str, contact: &str) -> Option<Self> {
        // The folder and contact are displayed, never substituted into a shell command.
        let safe =
            |s: &str| !s.trim().is_empty() && !s.chars().any(|c| c.is_control() || c == '\u{fffd}');
        if ![room, folder, name, contact].into_iter().all(safe)
            || !std::path::Path::new(folder).is_absolute()
        {
            return None;
        }
        Some(Self {
            room: room.to_owned(),
            folder: folder.to_owned(),
            name: name.to_owned(),
            contact: contact.to_owned(),
        })
    }

    fn identity_rows(&self) -> Vec<Row> {
        vec![
            Row {
                label: Some("Room ID".into()),
                text: self.room.clone(),
            },
            Row {
                label: Some("Folder".into()),
                text: self.folder.clone(),
            },
            Row {
                label: Some("Contact session".into()),
                text: self.contact.clone(),
            },
        ]
    }

    fn join_rows(&self) -> Vec<Row> {
        let messages = [
            "1. Start a new agent in the listed folder with CSR_BRIDGE_INDEPENDENT=1 and normal bridge hooks enabled.".to_owned(),
            "2. From that agent, check room and consent.".to_owned(),
            "csr-engine companion bridge status --json".to_owned(),
            "Confirm enabled is true and room equals the Room ID above.".to_owned(),
            "3. Once your own session is bound, confirm independent mode.".to_owned(),
            "csr-engine companion bridge join --provider '<your-provider>' --session '<your-session-id>' --independent".to_owned(),
            "Replace placeholders with your own provider (claude, codex or agy) and actual session ID. Confirm joined and independent are true and room matches.".to_owned(),
            "4. Verify both your session and the inviting session are on the team.".to_owned(),
            "csr-engine companion bridge team --session '<your-session-id>'".to_owned(),
            "Stop and ask the owner if any check fails.".to_owned(),
            "5. Ask the inviting session for your work scope with csr_bridge_publish:".to_owned(),
            json!({"kind":"ask", "to": self.contact, "summary":"I joined independently. Can we agree on my work scope?"}).to_string(),
            "Read replies with csr_bridge_pull. Agree on scope before editing shared files.".to_owned(),
        ];
        messages
            .into_iter()
            .map(|text| Row { label: None, text })
            .collect()
    }

    fn copy_text(&self) -> String {
        let mut lines = vec![format!("Team: {}", self.name)];
        for row in self.identity_rows() {
            lines.push(format!("{}: {}", row.label.unwrap_or_default(), row.text));
        }
        lines.push("Join this room".to_owned());
        lines.extend(self.join_rows().into_iter().map(|r| r.text));
        lines.join("\n")
    }
}

/// Keep the existing roster TSV first. Add the invitation only for a real enrolled viewer,
/// never a synthetic solo roster or a snapshot whose room identity has changed.
pub(super) fn team_item_for_snapshot(bridge: &BridgeSnapshot) -> Value {
    let mut item = team_item(&bridge.team);
    let invitation = bridge.team_invitation.as_ref().filter(|invite| {
        bridge.enabled
            && bridge.room.as_deref() == Some(invite.room.as_str())
            && bridge
                .team
                .iter()
                .any(|m| m.you && m.session == invite.contact && m.state != "ended")
    });
    if let Some(invite) = invitation {
        let roster = team::copy_text(&bridge.team);
        item["copy"] = json!(format!("{roster}\n{}\n", invite.copy_text()));
        item["invitation"] = json!(invite);
    }
    item
}

pub(crate) fn pane_viewer<'a>(sid: &'a str, s: &'a Value) -> Viewer<'a> {
    Viewer {
        session: sid,
        titles: Titles {
            rename: s["custom_title"].as_str(),
            ai_title: s["title"].as_str(),
        },
        ..Default::default()
    }
}

/// Fill the header's and the sheet's team: the room roster `load_snapshot` read, with this
/// pane's own session named from its transcript titles when no registry names it, its context
/// measured as the Context card measures it, and itself added when it is in no room.
pub fn attach_team(c: &mut Composition, paths: &Paths, sid: &str, s: &Value) {
    attach_team_for_view(c, paths, sid, s, true);
}

pub(crate) fn attach_team_for_view(
    c: &mut Composition,
    paths: &Paths,
    sid: &str,
    s: &Value,
    observe: bool,
) {
    let ctx = crate::companion::contract::context(c).and_then(|f| team::percent_of(f.used, f.max));
    let viewer = Viewer {
        ctx_percent: ctx,
        ..pane_viewer(sid, s)
    };
    let mut members = std::mem::take(&mut c.bridge.team);
    match members.iter_mut().find(|m| m.you) {
        Some(me) => {
            if me.claude_handle.is_none() && matches!(me.name_source.as_str(), "fallback" | "dream")
            {
                let solo = team::solo_for_view(&paths.home, viewer, observe);
                me.name = solo.name;
                me.name_source = solo.name_source;
                me.send_name = solo.send_name;
                me.claude_handle = solo.claude_handle;
            }
            if ctx.is_some() {
                me.ctx_percent = ctx;
            }
        }
        None if !sid.is_empty() => members.push(team::solo_for_view(&paths.home, viewer, observe)),
        None => {}
    }
    team::sort(&mut members);
    crate::companion::work_name::attach(&paths.keep, &mut members, c.now);
    c.bridge.team = members;
    let item = team_item_for_snapshot(&c.bridge);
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
    let invitation: Option<TeamInvitation> =
        serde_json::from_value(item["invitation"].clone()).ok();
    let mut sections: Vec<Section> = members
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
    if let Some(invite) = invitation.as_ref() {
        sections.insert(
            0,
            Section {
                heading: invite.name.clone(),
                meta: "room".to_owned(),
                look: Look::Plain,
                rows: invite.identity_rows(),
            },
        );
        sections.push(Section {
            heading: "Join this room".to_owned(),
            meta: "new agent".to_owned(),
            look: Look::Plain,
            rows: invite.join_rows(),
        });
    }
    View {
        kicker: format!(
            "{} session{} · c copies {}",
            members.len(),
            if members.len() == 1 { "" } else { "s" },
            if invitation.is_some() {
                "roster and invite"
            } else {
                "addresses"
            }
        ),
        caption: if invitation.is_some() {
            "Room identity, roster and join instructions."
        } else {
            "Names as the owner and the agents use them. No verified room invitation."
        }
        .into(),
        sections,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{
        item::{Origin, Provider},
        scope,
        store::{self, BridgeStore},
    };
    use std::time::{Duration, Instant};

    #[test]
    fn live_room_invite_uses_the_viewers_verified_enrollment() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("home");
        let paths = Paths::new(home.clone());
        let folder = base.join("Named room '$(literal)'");
        let inside = folder.join("nested");
        std::fs::create_dir_all(&paths.keep).unwrap();
        std::fs::create_dir_all(&inside).unwrap();
        scope::set_enabled(&paths.keep, true, "test", &[Provider::Codex]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        scope::folder_rooms::add(&paths.keep, &home, &folder, deadline).unwrap();
        let (room, root) = scope::resolve_room_in(&paths.keep, &inside, deadline).unwrap();
        let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
        let now = store::now_secs();
        let contact = "01a22d07-d1f6-76e2-bf7d-2da41682925c";
        let peer = "01a22d07-d1f6-76e2-bf7d-2da41682925d";
        let qualified = format!("codex:{contact}");
        let load = |session: &str| {
            super::super::load_for_pane(
                &paths.keep,
                &inside,
                Viewer {
                    session,
                    ..Default::default()
                },
                now,
                false,
                &mut super::super::FrameRuns::new(&mut Default::default()),
            )
        };
        // A resolved room and synthetic self roster alone grant no invitation.
        let before = load(&qualified);
        assert_eq!(before.room.as_deref(), Some(room.as_str()));
        assert!(before.team_invitation.is_none());
        assert!(!team_item_for_snapshot(&before)["copy"]
            .as_str()
            .unwrap()
            .contains(&root));
        for session in [contact, peer] {
            store::explicit_join(
                &db,
                &room,
                &Origin {
                    provider: Provider::Codex,
                    session: session.to_owned(),
                    worktree: root.clone(),
                },
                None,
                now,
            )
            .unwrap();
        }
        let live = load(&qualified);
        let popup = super::super::popup_items_stub_for(&live)
            .into_iter()
            .find(|item| item["id"] == TEAM_ID)
            .unwrap();
        assert_eq!(popup["invitation"]["room"], room);
        assert_eq!(popup["invitation"]["name"], "Named room '$(literal)'");
        assert_eq!(popup["invitation"]["folder"], root);
        assert_eq!(popup["invitation"]["contact"], contact);
        let copy = popup["copy"].as_str().unwrap();
        assert!(copy.starts_with(&team::copy_text(&live.team)));
        assert!(copy.contains("CSR_BRIDGE_INDEPENDENT=1"));
        assert!(copy.contains("--independent"));
        assert!(copy.contains(&format!("\"to\":\"{contact}\"")));
        assert!(!copy.contains(&format!("\"to\":\"{peer}\"")));
        assert!(copy
            .lines()
            .filter(|line| line.starts_with("csr-engine "))
            .all(|line| !line.contains("$")));
        let view = team_view(&popup);
        assert_eq!(view.sections[0].heading, "Named room '$(literal)'");
        assert_eq!(view.sections.last().unwrap().heading, "Join this room");
        let wrong_provider = load(&format!("agy:{contact}"));
        assert!(wrong_provider.team_invitation.is_none());
        db.mark_session_left(contact, now).unwrap();
        let left = load(&qualified);
        assert!(left.team_invitation.is_none());
        assert!(team_item_for_snapshot(&left)["invitation"].is_null());
        scope::set_enabled(&paths.keep, false, "test", &[Provider::Codex]).unwrap();
        let off = load(&qualified);
        assert!(off.team_invitation.is_none());
        assert!(!team_item_for_snapshot(&off)["copy"]
            .as_str()
            .unwrap()
            .contains(&root));
    }

    #[test]
    fn invalid_or_stale_invites_never_change_roster_copy() {
        assert!(TeamInvitation::new("room", "/bad\nfolder", "name", "me").is_none());
        assert!(TeamInvitation::new("room", "relative", "name", "me").is_none());
        let mut bridge = BridgeSnapshot {
            enabled: true,
            room: Some("other".into()),
            team_invitation: TeamInvitation::new("room", "/safe/folder", "team", "me"),
            team: vec![TeamMember {
                session: "me".into(),
                you: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(team_item_for_snapshot(&bridge), team_item(&bridge.team));
        bridge.room = Some("room".into());
        bridge.team[0].you = false;
        assert_eq!(team_item_for_snapshot(&bridge), team_item(&bridge.team));
    }
}

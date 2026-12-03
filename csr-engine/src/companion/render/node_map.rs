//! Router-style node map and per-node detail blocks (run state, last note, milestones)
//! for the Bridge page (`g`). Uses the same per-lane colors as the Home card.
use super::bridge_card;
use super::instrument::{single, IW, IX};
use super::instrument_gfx::*;
use super::theme::{self, Tokens};
use crate::companion::bridge_view::children::{self, ChildRow};
use crate::companion::bridge_view::teams;
use crate::companion::bridge_view::{BridgeNode, BridgeSnapshot};

pub(super) const SINGLE_MAP_H: f32 = 104.;
pub(super) const FULL_MAP_H: f32 = 202.;
pub(crate) const PAGE_INSET: f32 = 44.;
const HUB_Y: f32 = 36.;
const BUS_Y: f32 = HUB_Y + 52.;
const PEER_Y: f32 = BUS_Y + 30.;
const ROUTING_ROW: f32 = 15.;

/// The root of the map: the room lead, and the viewer only when it leads or no node does.
pub(crate) fn hub_index(b: &BridgeSnapshot) -> usize {
    b.card
        .nodes
        .iter()
        .position(|n| n.role.as_deref() == Some("lead"))
        .or_else(|| b.card.room_viewer_index())
        .unwrap_or(0)
}

/// The viewer's node when it is a child of the map, not its root.
fn viewer_peer(b: &BridgeSnapshot) -> Option<usize> {
    b.card.room_viewer_index().filter(|i| *i != hub_index(b))
}

fn hub_branch_extra(b: &BridgeSnapshot, mode: children::BranchMode) -> f32 {
    b.card.nodes.get(hub_index(b)).map_or(0., |hub| {
        ROUTING_ROW * children::branch_line_count(b, hub, mode) as f32
    })
}

fn peer_branch_extra(b: &BridgeSnapshot, mode: children::BranchMode) -> f32 {
    let hub = hub_index(b);
    let max_rows = b
        .card
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != hub)
        .map(|(_, node)| children::branch_line_count(b, node, mode))
        .max()
        .unwrap_or(0);
    ROUTING_ROW * max_rows as f32
}

pub(crate) fn node_center_with(
    b: &BridgeSnapshot,
    top: f32,
    index: usize,
    mode: children::BranchMode,
) -> (f32, f32) {
    let hub = hub_index(b);
    if index == hub {
        (IX + IW / 2., top + HUB_Y)
    } else {
        let column = index - usize::from(index > hub);
        let width = IW / (b.card.nodes.len() - 1) as f32;
        (
            IX + width * (column as f32 + 0.5),
            top + PEER_Y + hub_branch_extra(b, mode),
        )
    }
}

pub(crate) fn bus_y_with(b: &BridgeSnapshot, top: f32, mode: children::BranchMode) -> f32 {
    top + BUS_Y + hub_branch_extra(b, mode)
}

/// A `Harness (Model)` label that does not fit its column draws the model word alone (`Fable`,
/// `Opus`): the icon already says the harness, and `Claude Code…` would hide the model. The
/// word is cut with `…` only when even it does not fit. A label with no model is cut as before.
fn column_name(f: &Fonts, name: &str, st: St, max_w: f32) -> String {
    if f.width(name, st) <= max_w {
        return name.to_owned();
    }
    let model = name
        .strip_suffix(')')
        .and_then(|n| n.rsplit_once(" ("))
        .map(|(_, model)| model.trim())
        .filter(|model| !model.is_empty());
    f.fit(model.unwrap_or(name), st, max_w)
}

/// The first 8 characters of a Claude peer's session id, so a second `Claude Code` row says
/// whose it is. Not for this session, and not for a row that already folds several sessions.
fn whose(node: &BridgeNode) -> Option<String> {
    let sid = match node.sessions.as_slice() {
        [sid] if node.lane == crate::companion::bridge_view::BridgeLane::Claude => sid,
        _ => return None,
    };
    (!node.is_self && node.more_count == 0).then(|| sid.chars().take(8).collect())
}

/// A one-session node's words as the header and the Team sheet say them (T1.6 roster): the
/// session's name for the caption, and "vendor · model" for the smaller line. `None` for a node
/// that folds several sessions or whose session is not in the roster.
pub(super) fn roster_words(b: &BridgeSnapshot, node: &BridgeNode) -> Option<(String, String)> {
    let [sid] = node.sessions.as_slice() else {
        return None;
    };
    let sid = crate::bridge::team::bare(sid);
    let m = b.team.iter().find(|m| m.session == sid)?;
    // The roster's model, else the node's own (its transcript): the name caption replaces the
    // `Harness (Model)` label, so the model word moves to this line (S2's model word).
    let model = if m.model.is_empty() {
        node.model
            .as_deref()
            .map(crate::bridge::team::model_word)
            .unwrap_or_default()
    } else {
        m.model.clone()
    };
    let kind = if model.is_empty() {
        m.vendor().to_owned()
    } else {
        format!("{} · {model}", m.vendor())
    };
    Some((m.name.clone(), kind))
}

/// The smaller line under a named node: "vendor · model", then what the line said before.
fn with_kind(words: &Option<(String, String)>, line: String) -> String {
    match words {
        Some((_, kind)) if line.is_empty() => kind.clone(),
        Some((_, kind)) => format!("{kind} · {line}"),
        None => line,
    }
}

/// Fit a peer's router-map subline into `max_w`. When the peer has subagents, keep `N sub`
/// visible: drop `N bg` first, then drop the model word, before falling back to `N sub`.
fn fit_peer_subline(
    f: &Fonts,
    b: &BridgeSnapshot,
    peer: &BridgeNode,
    words: &Option<(String, String)>,
    base_sub: &str,
    style: St,
    max_w: f32,
) -> String {
    let with_words = match (words, whose(peer)) {
        (Some(_), _) => with_kind(words, base_sub.to_owned()),
        (None, Some(id)) if base_sub.is_empty() => id,
        (None, Some(id)) => format!("{base_sub} · {id}"),
        (None, None) => base_sub.to_owned(),
    };
    let full = children::with_count(b, peer, with_words.clone());
    if f.width(&full, style) <= max_w {
        return full;
    }
    let subs = children::count(b, peer);
    if subs == 0 {
        return f.fit(&full, style, max_w);
    }
    let sub_tag = format!("{subs} sub");
    let join = |head: &str| {
        if head.is_empty() {
            sub_tag.clone()
        } else {
            format!("{head} · {sub_tag}")
        }
    };
    let no_bg = join(&with_words);
    if f.width(&no_bg, style) <= max_w {
        return no_bg;
    }
    let no_model_head = match (words, whose(peer)) {
        (Some((_, kind)), _) => {
            let vendor = kind.split(" · ").next().unwrap_or(kind);
            if base_sub.is_empty() {
                vendor.to_owned()
            } else {
                format!("{vendor} · {base_sub}")
            }
        }
        (None, Some(id)) if base_sub.is_empty() => id,
        (None, Some(id)) => format!("{base_sub} · {id}"),
        (None, None) => base_sub.to_owned(),
    };
    let no_model = join(&no_model_head);
    if f.width(&no_model, style) <= max_w {
        return no_model;
    }
    f.fit(&sub_tag, style, max_w)
}

#[derive(Clone, Debug)]
pub(super) struct DetailBlock {
    pub title: String,
    pub status: String,
    pub secondary: Option<String>,
    pub last_note: Option<String>,
    pub milestone: Option<String>,
    pub progress: Option<(usize, usize)>,
    pub lane: crate::companion::bridge_view::BridgeLane,
    peer_status: bool,
    /// Subagent rows under this node, at most `children::MAX_ROWS`, and the count left out.
    subs: Vec<ChildRow>,
    more_subs: usize,
    /// The team this block opens: `<task title> · led by <lead>`, or `Other` (T1.3).
    heading: Option<String>,
}

/// Height of a team heading above its first block.
const TEAM_HEAD: f32 = 22.;

impl DetailBlock {
    fn from_node(b: &BridgeSnapshot, node: &BridgeNode, now: f64) -> Self {
        let mut title = node.full_label();
        if let Some(fold) = node.fold_words() {
            title.push_str(&format!(" · {fold}"));
        }
        // The session's name first, as the map, header and Team sheet say it (T1.6).
        match roster_words(b, node) {
            Some((name, _)) => title = format!("{name} · {title}"),
            None => {
                if let Some(id) = whose(node) {
                    title.push_str(&format!(" · {id}"));
                }
            }
        }
        let peer_status = bridge_card::uses_peer_status(b, node);
        let attribution = bridge_card::manual_stop_attribution(node);
        let (status, secondary) = if let Some(attribution) = attribution {
            ("stopped".to_owned(), Some(attribution.to_owned()))
        } else if peer_status {
            let mut lines = bridge_card::node_display_lines(b, node, now);
            (lines.next().unwrap_or_default(), lines.next())
        } else {
            let status = if let Some(run) = &node.run {
                format!("{} · {}", run.label, run.state)
            } else {
                let line = bridge_card::legacy_state_line(node, now);
                if line.is_empty() {
                    "idle".to_owned()
                } else {
                    line
                }
            };
            (status, None)
        };
        let last_note = node
            .run
            .as_ref()
            .and_then(|r| r.last_note.clone())
            .or_else(|| node.last_note.clone());
        let milestone = node.run.as_ref().and_then(|r| r.current_milestone.clone());
        let secondary = secondary.filter(|line| Some(line) != milestone.as_ref());
        let progress = node.run.as_ref().and_then(|r| {
            let done = r.done_count?;
            let total = r.milestones.len();
            (total > 0).then_some((done.min(total), total))
        });
        let (subs, more_subs) = children::rows(b, node, now);
        Self {
            title,
            status,
            secondary,
            last_note,
            milestone,
            progress,
            lane: node.lane,
            peer_status,
            subs,
            more_subs,
            heading: None,
        }
    }

    /// Rows under the node's own lines: one per child, then the count left out.
    fn sub_lines(&self) -> usize {
        self.subs.len() + usize::from(self.more_subs > 0)
    }

    pub(super) fn height(&self) -> f32 {
        let mut h = 42.;
        if self.secondary.is_some() {
            h += 18.;
        }
        if self.last_note.is_some() {
            h += 18.;
        }
        h += 18. * self.sub_lines() as f32;
        if self.milestone.is_some() {
            h += if self.progress.is_some() { 32. } else { 18. };
        }
        h + 6.
            + if self.heading.is_some() {
                TEAM_HEAD
            } else {
                0.
            }
    }

    pub(super) fn text_lines(&self) -> Vec<String> {
        let mut out: Vec<String> = self.heading.iter().cloned().collect();
        out.push(format!("{} · {}", self.title, self.status));
        out.extend(self.secondary.iter().cloned());
        if let Some(note) = &self.last_note {
            out.push(format!("Note: {note}"));
        }
        out.extend(
            self.subs
                .iter()
                .map(|row| format!("{} · {}", row.label(), row.status)),
        );
        if self.more_subs > 0 {
            out.push(format!("+{} more subagents", self.more_subs));
        }
        if let Some(m) = &self.milestone {
            if let Some((done, total)) = self.progress {
                let pct = (done * 100) / total.max(1);
                out.push(format!("Milestone: {m} ({done}/{total} · {pct}%)"));
            } else {
                out.push(format!("Milestone: {m}"));
            }
        }
        out
    }
}

pub(super) fn detail_blocks(b: &BridgeSnapshot, now: f64) -> Vec<DetailBlock> {
    let mut blocks: Vec<(usize, DetailBlock)> = b
        .card
        .nodes
        .iter()
        .map(|node| {
            let team = teams::team_of(b, node).unwrap_or(usize::MAX);
            (team, DetailBlock::from_node(b, node, now))
        })
        .collect();
    if !b.card.teams.is_empty() {
        // Group the nodes under their team's task; unbound nodes close the list under `Other`.
        blocks.sort_by_key(|(team, _)| *team);
        let mut last = None;
        for (team, block) in &mut blocks {
            if last != Some(*team) {
                last = Some(*team);
                block.heading = Some(if *team == usize::MAX {
                    "Other".to_owned()
                } else {
                    teams::heading(b, *team)
                });
            }
        }
    }
    blocks.into_iter().map(|(_, block)| block).collect()
}

fn is_cluster_continuation(chars: &[char], idx: usize) -> bool {
    if idx == 0 || idx >= chars.len() {
        return false;
    }
    let prev = chars[idx - 1];
    let c = chars[idx];
    if prev == '\u{200D}' || c == '\u{200D}' {
        return true;
    }
    if ('\u{1F1E6}'..='\u{1F1FF}').contains(&c) {
        let ri_before = chars[..idx]
            .iter()
            .rev()
            .take_while(|&&ch| ('\u{1F1E6}'..='\u{1F1FF}').contains(&ch))
            .count();
        return ri_before % 2 == 1;
    }
    ('\u{0300}'..='\u{036F}').contains(&c)
        || ('\u{1AB0}'..='\u{1AFF}').contains(&c)
        || ('\u{1DC0}'..='\u{1DFF}').contains(&c)
        || ('\u{20D0}'..='\u{20FF}').contains(&c)
        || ('\u{FE00}'..='\u{FE0F}').contains(&c)
        || ('\u{FE20}'..='\u{FE2F}').contains(&c)
        || ('\u{3099}'..='\u{309A}').contains(&c)
        || ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
        || ('\u{E0020}'..='\u{E007F}').contains(&c)
        || ('\u{E0100}'..='\u{E01EF}').contains(&c)
}

fn fit_grapheme_safe(f: &Fonts, s: &str, st: St, maxw: f32) -> String {
    if f.width(s, st) <= maxw {
        return s.to_owned();
    }
    let words: Vec<&str> = s.split(' ').collect();
    for k in (1..words.len()).rev() {
        let mut t = words[..k].join(" ");
        t = t
            .trim_end_matches([' ', ',', '.', '(', ':', ';', '\u{b7}'])
            .to_string();
        t.push('\u{2026}');
        if f.width(&t, st) <= maxw {
            return t;
        }
    }
    let chars: Vec<char> = s.chars().collect();
    for cut in (1..chars.len()).rev() {
        if is_cluster_continuation(&chars, cut) {
            continue;
        }
        let mut t: String = chars[..cut].iter().collect();
        t = t
            .trim_end_matches([' ', ',', '.', '(', '\u{b7}'])
            .to_string();
        t.push('\u{2026}');
        if f.width(&t, st) <= maxw {
            return t;
        }
    }
    "\u{2026}".to_owned()
}

fn fit_branch_line(f: &Fonts, branch: &children::MapBranch, style: St, max_w: f32) -> String {
    match branch {
        children::MapBranch::Summary(text) => fit_grapheme_safe(f, text, style, max_w),
        children::MapBranch::Child { model, desc, age } => {
            let fit_model_only = || {
                let base = format!("└ {model} · {age}");
                if f.width(&base, style) <= max_w {
                    return base;
                }
                let prefix = "└ ";
                let suffix = format!(" · {age}");
                let avail_m = max_w - f.width(prefix, style) - f.width(&suffix, style);
                if avail_m >= f.width("\u{2026}", style) {
                    let cut = fit_grapheme_safe(f, model, style, avail_m);
                    let cand = format!("{prefix}{cut}{suffix}");
                    if f.width(&cand, style) <= max_w {
                        return cand;
                    }
                }
                let no_prefix = format!("└ {age}");
                if f.width(&no_prefix, style) <= max_w {
                    no_prefix
                } else {
                    age.clone()
                }
            };
            if desc.is_empty() {
                return fit_model_only();
            }
            let head = format!("└ {model} · ");
            let tail = format!(" · {age}");
            let fixed = f.width(&head, style) + f.width(&tail, style);
            let avail = max_w - fixed;
            if avail < f.width("\u{2026}", style) {
                fit_model_only()
            } else if fixed + f.width(desc, style) <= max_w {
                format!("{head}{desc}{tail}")
            } else {
                let cut_desc = fit_grapheme_safe(f, desc, style, avail);
                let cand = format!("{head}{cut_desc}{tail}");
                if f.width(&cand, style) <= max_w {
                    cand
                } else {
                    fit_model_only()
                }
            }
        }
    }
}

pub(super) fn map_height_with(b: &BridgeSnapshot, mode: children::BranchMode) -> f32 {
    if b.card.nodes.len() <= 1 {
        SINGLE_MAP_H + hub_branch_extra(b, mode)
    } else {
        let has_peer_routing = b.card.nodes.iter().enumerate().any(|(index, node)| {
            index != hub_index(b) && (node.routing_rank.is_some() || node.routing_reason.is_some())
        });
        // A viewer that is a child carries its `you are here` line.
        FULL_MAP_H
            + if has_peer_routing { ROUTING_ROW } else { 0. }
            + if viewer_peer(b).is_some() {
                ROUTING_ROW
            } else {
                0.
            }
            + hub_branch_extra(b, mode)
            + peer_branch_extra(b, mode)
    }
}

pub(super) fn draw_router_map(
    canvas: &mut Canvas,
    f: &Fonts,
    b: &BridgeSnapshot,
    y: f32,
    now: f64,
    mode: children::BranchMode,
    t: &Tokens,
) -> f32 {
    if b.card.nodes.is_empty() {
        return 12.;
    }
    let viewer = b.card.room_viewer_index();
    let hub_idx = hub_index(b);
    let hub = &b.card.nodes[hub_idx];
    let peers: Vec<(usize, &BridgeNode)> = b
        .card
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != hub_idx)
        .collect();

    let (hub_x, hub_y) = node_center_with(b, y, hub_idx, mode);
    let hub_ink = bridge_card::color(hub.lane, t);
    let cap_bold = sans(theme::row_caption_size(), t.bold);
    let cap_med = sans(theme::row_caption_size(), t.medium);
    let cap_reg = sans(theme::row_caption_size(), t.regular);
    let hub_route = bridge_card::routing_line(b, hub);
    let hub_counts = children::with_count(b, hub, String::new());
    // A second line under the name: the routing role, or the subagent and bg counts.
    let hub_has_routing =
        hub.routing_role.is_some() || hub_route.is_some() || !hub_counts.is_empty();

    if viewer == Some(hub_idx) {
        canvas.text(
            f,
            "you are here",
            hub_x,
            hub_y - 24.,
            cap_bold,
            hub_ink,
            A::M,
        );
    }
    canvas.rrect(
        hub_x - 16.,
        hub_y - 16.,
        32.,
        32.,
        8.,
        mix(t.ground, hub_ink, 0.18),
    );
    let hub_next = b.card.next_for(hub).is_some();
    let (ring, width) = if hub_next {
        (t.asked, 2.5)
    } else {
        (hub_ink, 1.5)
    };
    canvas.rrect_line(hub_x - 20., hub_y - 20., 40., 40., 10., ring, width);
    super::vendor_marks::centered(canvas, hub.lane.into(), hub_x, hub_y, 32., t);
    if hub.routing_reason.is_some() {
        canvas.rrect(hub_x - 16., hub_y - 16., 32., 32., 8., al(t.ground, 0.45));
    }
    let hub_words = roster_words(b, hub);
    let two_lines = hub_has_routing || hub_words.is_some();
    let hub_name = match &hub_words {
        Some((name, _)) => name.clone(),
        None if hub_has_routing && !hub.name.is_empty() => hub.name.clone(),
        None => hub.full_label(),
    };
    canvas.text(
        f,
        &f.fit(&hub_name, cap_bold, IW - 24.),
        hub_x,
        hub_y + if two_lines { 33. } else { 34. },
        cap_bold,
        t.ink,
        A::M,
    );
    if two_lines {
        let role = if hub_has_routing {
            children::with_count(b, hub, bridge_card::node_subline(hub, false, 0, true))
        } else {
            String::new()
        };
        let line = match hub_route {
            Some(route) if !role.is_empty() => format!("{role} · {route}"),
            Some(route) => route,
            None => role,
        };
        let line = with_kind(&hub_words, line);
        canvas.text(
            f,
            &f.fit(&line, cap_med, IW - 24.),
            hub_x,
            hub_y + 47.,
            cap_med,
            if hub_next { t.asked } else { t.quiet },
            A::M,
        );
    }
    let mut hub_branch_y = hub_y + if two_lines { 62. } else { 49. };
    for branch in children::branch_rows(b, hub, now, mode) {
        canvas.text(
            f,
            &fit_branch_line(f, &branch, cap_reg, IW - 24.),
            hub_x,
            hub_branch_y,
            cap_reg,
            t.quiet,
            A::M,
        );
        hub_branch_y += ROUTING_ROW;
    }
    if peers.is_empty() {
        return map_height_with(b, mode);
    }

    let bus_y = bus_y_with(b, y, mode);
    let count = peers.len();
    let col_w = IW / count as f32;
    let max_w = (col_w - 6.).max(24.);

    let stem_y = hub_y + if two_lines { 51. } else { 38. } + hub_branch_extra(b, mode);
    canvas.line(hub_x, stem_y, hub_x, bus_y, 1.5, t.track);
    let first_px = node_center_with(b, y, peers[0].0, mode).0;
    let last_px = node_center_with(b, y, peers[count - 1].0, mode).0;
    if count > 1 {
        canvas.line(first_px, bus_y, last_px, bus_y, 1.5, t.track);
    }

    let total_nodes = b.card.nodes.len();
    for (orig_idx, peer) in peers {
        let (px, peer_y) = node_center_with(b, y, orig_idx, mode);
        let ink = bridge_card::color(peer.lane, t);
        canvas.line(px, bus_y, px, peer_y - 18., 1.5, t.track);
        canvas.rrect(
            px - 16.,
            peer_y - 16.,
            32.,
            32.,
            8.,
            mix(t.ground, ink, 0.15),
        );
        let next = b.card.next_for(peer).is_some();
        if next {
            canvas.rrect_line(px - 20., peer_y - 20., 40., 40., 10., t.asked, 2.5);
        } else if peer.working_since.is_some() || peer.role.as_deref() == Some("lead") {
            // The room lead is ringed as large as the viewer's own icon.
            canvas.rrect_line(px - 20., peer_y - 20., 40., 40., 10., ink, 1.5);
        }
        super::vendor_marks::centered(canvas, peer.lane.into(), px, peer_y, 32., t);
        if peer.routing_reason.is_some() {
            canvas.rrect(px - 16., peer_y - 16., 32., 32., 8., al(t.ground, 0.45));
        }

        let words = roster_words(b, peer);
        let name = match &words {
            Some((name, _)) => name.as_str(),
            None if peer.name.is_empty() => peer.harness.as_str(),
            None => peer.name.as_str(),
        };
        canvas.text(
            f,
            &column_name(f, name, cap_bold, max_w),
            px,
            peer_y + 34.,
            cap_bold,
            if peer.routing_reason.is_some() {
                t.quiet
            } else {
                t.ink
            },
            A::M,
        );
        let sub =
            bridge_card::node_subline(peer, orig_idx + 1 == total_nodes, b.card.folded_nodes, true);
        let peer_status = bridge_card::uses_peer_status(b, peer);
        let (base_sub, style, color) = if sub.is_empty() && !peer_status {
            (bridge_card::legacy_state_line(peer, now), cap_reg, t.quiet)
        } else {
            (sub, cap_med, ink)
        };
        let sub = fit_peer_subline(f, b, peer, &words, &base_sub, style, max_w);
        let mut next_y = peer_y + if peer_status { 49. } else { 50. };
        if viewer == Some(orig_idx) {
            // The viewer is a child here, not the root: say where it is.
            canvas.text(f, "you are here", px, next_y, cap_bold, ink, A::M);
            next_y += ROUTING_ROW;
        }
        if !sub.is_empty() {
            canvas.text(f, &sub, px, next_y, style, color, A::M);
            next_y += ROUTING_ROW;
        }
        if let Some(route) = bridge_card::routing_line(b, peer) {
            canvas.text(
                f,
                &f.fit(&route, cap_med, max_w),
                px,
                next_y,
                cap_med,
                if next { t.asked } else { t.quiet },
                A::M,
            );
            next_y += ROUTING_ROW;
        }
        for line in bridge_card::node_display_lines(b, peer, now).filter(|_| peer_status) {
            let display = if bridge_card::manual_stop_attribution(peer) == Some(line.as_str()) {
                "stopped"
            } else {
                &line
            };
            canvas.text(
                f,
                &f.fit(display, cap_reg, max_w),
                px,
                next_y,
                cap_reg,
                t.quiet,
                A::M,
            );
            next_y += ROUTING_ROW;
        }
        for branch in children::branch_rows(b, peer, now, mode) {
            canvas.text(
                f,
                &fit_branch_line(f, &branch, cap_reg, max_w),
                px,
                next_y,
                cap_reg,
                t.quiet,
                A::M,
            );
            next_y += ROUTING_ROW;
        }
    }
    map_height_with(b, mode)
}

/// `Claude Code (Opus) · subagent · <description>` on the left, `working · 12m` on the right.
/// Only the description is cut; the rest of the label stays whole.
fn draw_child_row(canvas: &mut Canvas, f: &Fonts, row: &ChildRow, base: f32, t: &Tokens) {
    let st = sans(theme::row_caption_size(), t.regular);
    let right = IX + IW - 6.;
    let status_w = canvas.text(f, &row.status, right, base, st, t.quiet, A::R);
    let room = IW - 24. - status_w - 8.;
    let label = if row.desc.is_empty() {
        f.fit(&row.prefix, st, room)
    } else {
        let head = format!("{} · ", row.prefix);
        let left = room - f.width(&head, st);
        if left >= f.width("\u{2026}", st) {
            format!("{head}{}", f.fit(&row.desc, st, left))
        } else {
            f.fit(&row.prefix, st, room)
        }
    };
    canvas.text(f, &label, IX + 14., base, st, t.ink, A::L);
}

pub(super) fn draw_detail_block(
    canvas: &mut Canvas,
    f: &Fonts,
    block: &DetailBlock,
    at: f32,
    t: &Tokens,
) -> f32 {
    let full = block.height();
    let mut at = at;
    if let Some(heading) = &block.heading {
        let st = sans(theme::row_caption_size(), t.bold);
        canvas.text(f, &f.fit(heading, st, IW), IX, at + 14., st, t.ink, A::L);
        at += TEAM_HEAD;
    }
    let h = if block.heading.is_some() {
        full - TEAM_HEAD
    } else {
        full
    };
    let ink = bridge_card::color(block.lane, t);
    canvas.rrect(IX - 3., at, IW + 6., h - 6., 8., al(t.quiet, 0.08));
    canvas.rrect(IX + 4., at + 7., 3., h - 20., 1.5, ink);

    let body_st = sans(theme::row_caption_size(), t.regular);
    single(
        canvas,
        f,
        &block.title,
        IX + 14.,
        at + 19.,
        IW * 0.58,
        theme::row_caption_size(),
        t.ink,
        t,
    );
    let (status_w, status_st) = if block.peer_status {
        (IW * 0.38, body_st)
    } else {
        (
            f.width(&block.status, body_st).min(IW * 0.40),
            sans(theme::row_caption_size(), t.bold),
        )
    };
    canvas.text(
        f,
        &f.fit(&block.status, body_st, status_w),
        IX + IW - 6.,
        at + 19.,
        status_st,
        ink,
        A::R,
    );
    let mut cursor = at + 37.;
    if let Some(line) = &block.secondary {
        single(
            canvas,
            f,
            line,
            IX + 14.,
            cursor,
            IW - 24.,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
        cursor += 18.;
    }
    if let Some(note) = &block.last_note {
        single(
            canvas,
            f,
            note,
            IX + 14.,
            cursor,
            IW - 24.,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
        cursor += 18.;
    }
    for row in &block.subs {
        draw_child_row(canvas, f, row, cursor, t);
        cursor += 18.;
    }
    if block.more_subs > 0 {
        single(
            canvas,
            f,
            &format!("+{} more subagents", block.more_subs),
            IX + 14.,
            cursor,
            IW - 24.,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
        cursor += 18.;
    }
    if let Some(m) = &block.milestone {
        let label = if let Some((done, total)) = block.progress {
            format!("Milestone: {m} · {done}/{total} done")
        } else {
            format!("Milestone: {m}")
        };
        single(
            canvas,
            f,
            &label,
            IX + 14.,
            cursor,
            IW - 24.,
            theme::row_caption_size(),
            t.ink,
            t,
        );
        cursor += 8.;
        if let Some((done, total)) = block.progress {
            let bar_w = IW - 24.;
            canvas.rrect(IX + 14., cursor, bar_w, 5., 2.5, t.track);
            let fill = (done as f32 / total.max(1) as f32).clamp(0., 1.) * bar_w;
            if fill > 0. {
                canvas.rrect(IX + 14., cursor, fill, 5., 2.5, ink);
            }
        }
    }
    full
}

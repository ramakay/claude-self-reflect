//! The Bridge page's node map. `layout` and `layout_org` say where the boxes and lines go and know
//! nothing of Rune; the rest of the file draws them. Org is the tree from the top down: the lead,
//! the peers under it, each one's workers under it. Graph has the sessions on the left and what
//! they started on the right. No panning, no zoom: the page scrolls.
use super::*;
use csr_engine::companion::bridge_view::map::{Act, MapAgent, MapData, MapNode};
use rune::{canvas, col, LineCap, Shape, StrokeStyle};
use std::collections::BTreeSet;

#[path = "bridge_cards.rs"]
mod cards;
#[path = "bridge_page.rs"]
mod whole;
use cards::{Details, Do};

/// The key of the title of the turn that was opened last.
pub(crate) const LAST_TURN: &str = "turn-last";

/// What the owner has opened and folded; kept while the panel runs.
#[derive(Default)]
pub(crate) struct MapState {
    mode: MapMode,
    /// Branches folded at their handle.
    closed: BTreeSet<String>,
    /// Branches whose finished subagents are shown.
    finished: BTreeSet<String>,
    /// The node whose details are open in its card.
    open: Option<String>,
    /// The node the keyboard is on.
    focus: Option<String>,
    /// Sessions a note just came from, and when the light on their line set out.
    light: Option<(Vec<String>, std::time::Instant)>,
    /// Every earlier turn is shown, not only the newest few.
    all_turns: bool,
    /// The turn that was opened last: the page comes back to it.
    turn: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MapMode {
    #[default]
    Org,
    Graph,
}

// ---------------------------------------------------------------- layout

/// The height of a node's title strip; lines enter and leave at its middle.
pub(crate) const STRIP: f32 = 28.;
/// How far a session stands to the right of the lead's edge.
const INDENT: f32 = 24.;
/// Where the trunk runs down from the lead.
const TRUNK: f32 = 10.;
/// Between the two columns, for the lines and the handle's count.
const GAP: f32 = 30.;
/// How far a worker stands to the right of the one it works for.
const NEST: f32 = 18.;
const ROW_GAP: f32 = 12.;
const AGENT_GAP: f32 = 8.;
/// From the lead's bottom edge to the row under it.
const LEVEL: f32 = 20.;
/// A map under this width has one column.
const TWO_COLUMNS: f32 = 440.;

#[derive(Clone, Debug)]
pub(crate) struct Branch {
    pub id: String,
    pub h: f32,
    /// How much taller it is while its details are open.
    pub grow: f32,
    pub kids: Vec<Branch>,
}

impl Branch {
    fn tall(&self) -> f32 {
        self.h + self.grow
    }
    /// The height of the whole branch with nothing open: what picks its column, so opening a
    /// card never moves a branch to the other side.
    fn calm(&self) -> f32 {
        self.h + self.kids.iter().map(|k| AGENT_GAP + k.calm()).sum::<f32>()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placed {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Link {
    /// The node the line comes from and the one it enters.
    pub from: String,
    pub to: String,
    /// Straight runs between these points; the corners are rounded when drawn.
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    pub boxes: Vec<Placed>,
    pub links: Vec<Link>,
    pub height: f32,
}

impl Plan {
    pub fn at(&self, id: &str) -> Option<&Placed> {
        self.boxes.iter().find(|b| b.id == id)
    }
    /// The line from the lead down to `id`, through everyone between them.
    fn route(&self, root: &str, id: &str) -> Vec<&Link> {
        let mut out = Vec::new();
        let mut at = id;
        while at != root {
            let Some(link) = self.links.iter().find(|l| l.to == at) else {
                break;
            };
            out.push(link);
            at = &link.from;
        }
        out.reverse();
        out
    }
}

/// Whether the map has two columns of branches under the lead.
fn two_columns(branches: usize, w: f32) -> bool {
    branches > 1 && w >= TWO_COLUMNS
}

/// How wide a branch under the lead is.
fn branch_width(branches: usize, w: f32) -> f32 {
    if two_columns(branches, w) {
        ((w - GAP) / 2.).floor()
    } else {
        w - INDENT
    }
}

/// The tree from the top down. The lead stands across the top. A spine runs down from it between
/// two columns, and each branch hangs on the spine at its first card, in the column that is
/// shorter so far, so the order reads down and across. A branch's own workers stand under it,
/// moved right. With one branch, or in a narrow panel, the spine runs down the left side.
pub(crate) fn layout_org(root: &Branch, sessions: &[Branch], w: f32) -> Plan {
    let mut plan = Plan {
        boxes: vec![Placed {
            id: root.id.clone(),
            x: 0.,
            y: 0.,
            w,
            h: root.tall(),
        }],
        height: root.tall(),
        ..Plan::default()
    };
    let branches: Vec<&Branch> = sessions.iter().chain(&root.kids).collect();
    let two = two_columns(branches.len(), w);
    let wide = branch_width(branches.len(), w);
    let (spine, lefts) = if two {
        (w / 2., [0., w - wide])
    } else {
        (TRUNK, [INDENT, INDENT])
    };
    let top = root.tall() + if two { LEVEL } else { ROW_GAP };
    // Where the next branch of each column starts, and where it would with nothing open.
    let (mut next, mut calm) = ([top; 2], [0_f32; 2]);
    for branch in branches {
        let side = usize::from(two && calm[1] < calm[0]);
        let (x, y) = (lefts[side], next[side]);
        let bottom = stack(&mut plan, std::slice::from_ref(branch), x, y, x + wide);
        next[side] = bottom + ROW_GAP;
        calm[side] += branch.calm() + ROW_GAP;
        plan.height = plan.height.max(bottom);
        let mid = y + STRIP / 2.;
        let edge = if two && side == 0 { x + wide } else { x };
        plan.links.push(Link {
            from: root.id.clone(),
            to: branch.id.clone(),
            points: vec![[spine, root.tall()], [spine, mid], [edge, mid]],
        });
    }
    plan
}

/// Where the sessions' column ends.
pub(crate) fn left_width(w: f32, two: bool) -> f32 {
    if two {
        ((w - GAP) * 0.53).floor()
    } else {
        w
    }
}

/// Stacks `kids` from `y` at `x`, each one's own kids under it and moved right. Returns the
/// bottom of the last box.
fn stack(plan: &mut Plan, kids: &[Branch], x: f32, mut y: f32, right: f32) -> f32 {
    let mut bottom = y;
    for kid in kids {
        plan.boxes.push(Placed {
            id: kid.id.clone(),
            x,
            y,
            w: right - x,
            h: kid.tall(),
        });
        bottom = y + kid.tall();
        if !kid.kids.is_empty() {
            let under = bottom;
            let first = plan.boxes.len();
            bottom = stack(plan, &kid.kids, x + NEST, bottom + AGENT_GAP, right);
            for child in &kid.kids {
                if let Some(c) = plan.boxes[first..].iter().find(|b| b.id == child.id) {
                    let mid = c.y + STRIP / 2.;
                    plan.links.push(Link {
                        from: kid.id.clone(),
                        to: child.id.clone(),
                        points: vec![[x + 8., under], [x + 8., mid], [c.x, mid]],
                    });
                }
            }
        }
        y = bottom + AGENT_GAP;
    }
    bottom
}

/// `root` is the lead (or the "No lead" room node) with what it started as kids; `sessions` hang
/// under it, those without workers first. Each column fills from the top: a session with no
/// workers goes right under the one before it, beside whatever the right column holds, and a
/// session with workers starts level with them, below both columns. So boxes never overlap
/// and lines never cross: the trunk runs left of every session, and a session's lines stay
/// between its own top and the bottom of its workers.
pub(crate) fn layout(root: &Branch, sessions: &[Branch], w: f32) -> Plan {
    let two = !root.kids.is_empty() || sessions.iter().any(|s| !s.kids.is_empty());
    let left = left_width(w, two);
    let mut plan = Plan::default();
    // Where the next box of each column may start.
    let (mut under, mut beside) = (0_f32, 0_f32);
    for (n, node) in std::iter::once(root).chain(sessions).enumerate() {
        let x = if n == 0 { 0. } else { INDENT };
        let y = if node.kids.is_empty() {
            under
        } else {
            under.max(beside)
        };
        plan.boxes.push(Placed {
            id: node.id.clone(),
            x,
            y,
            w: left - x,
            h: node.tall(),
        });
        let mid = y + STRIP / 2.;
        let first = plan.boxes.len();
        under = y + node.tall() + ROW_GAP;
        plan.height = plan.height.max(y + node.tall());
        if !node.kids.is_empty() {
            let bottom = stack(&mut plan, &node.kids, left + GAP, y, w);
            beside = bottom + ROW_GAP;
            plan.height = plan.height.max(bottom);
            for kid in &node.kids {
                if let Some(k) = plan.boxes[first..].iter().find(|b| b.id == kid.id) {
                    let to = k.y + STRIP / 2.;
                    plan.links.push(Link {
                        from: node.id.clone(),
                        to: kid.id.clone(),
                        points: vec![
                            [left, mid],
                            [left + GAP * 0.6, mid],
                            [left + GAP * 0.6, to],
                            [k.x, to],
                        ],
                    });
                }
            }
        }
        if n > 0 {
            plan.links.push(Link {
                from: root.id.clone(),
                to: node.id.clone(),
                points: vec![[TRUNK, root.tall()], [TRUNK, mid], [INDENT, mid]],
            });
        }
    }
    plan
}

// ---------------------------------------------------------------- the tree from the data

const ROOM: &str = "room";

enum Item<'a> {
    Room,
    Session(&'a MapNode),
    Agent(&'a MapNode, &'a MapAgent),
    /// "+3 finished", of one session.
    Finished(&'a MapNode, usize),
}

struct Tree<'a> {
    root: Branch,
    sessions: Vec<Branch>,
    items: std::collections::BTreeMap<String, Item<'a>>,
    /// What the open node says.
    details: Option<(String, Details)>,
}

fn agent_id(n: &MapNode, a: &MapAgent) -> String {
    format!("{}/{}", n.key, a.id)
}
fn finished_id(n: &MapNode) -> String {
    format!("{}+done", n.key)
}

/// The bridge workers `n` started. The lead also has those whose starter is not in the room.
fn runs_of<'a>(data: &'a MapData, n: &MapNode) -> Vec<&'a MapNode> {
    data.nodes
        .iter()
        .filter(|r| {
            r.key != n.key
                && match &r.giver {
                    Some(giver) => *giver == n.key,
                    None => n.lead && r.run.is_some() && !r.lead,
                }
        })
        .collect()
}

/// How many hang under `n`, finished subagents too: what its count says.
fn below(data: &MapData, n: &MapNode) -> usize {
    n.agents.len() + runs_of(data, n).len()
}

/// How much of a card's strip its count takes: half of it stands over the edge where a line
/// leaves there, else all of it is inside.
fn count_room(count: usize, folded: bool, over: bool) -> f32 {
    if count == 0 {
        return 7.;
    }
    let wide = count_pill(count, folded).1;
    if over {
        wide / 2. + 6.
    } else {
        wide + 12.
    }
}

/// Builds branches and remembers what each id is.
struct Grower<'a, 's> {
    data: &'a MapData,
    state: &'s MapState,
    handoff: bool,
    items: std::collections::BTreeMap<String, Item<'a>>,
    details: Option<(String, Details)>,
}

impl<'a> Grower<'a, '_> {
    /// Keeps `item` and says how much its card grows for its details.
    fn keep(&mut self, id: &str, item: Item<'a>, width: f32) -> f32 {
        let mut grow = 0.;
        if self.state.open.as_deref() == Some(id) && !matches!(item, Item::Finished(..)) {
            let d = cards::details(self.data, self.handoff, &item);
            grow = cards::details_height(&d, width);
            self.details = Some((id.to_owned(), d));
        }
        self.items.insert(id.to_owned(), item);
        grow
    }

    /// A child of a child hangs under its parent; one whose parent is not shown hangs under the
    /// session.
    fn agents(
        &mut self,
        n: &'a MapNode,
        visible: &[&'a MapAgent],
        parent: Option<&str>,
        width: f32,
        depth: usize,
    ) -> Vec<Branch> {
        let known = |id: &str| visible.iter().any(|a| a.id == id);
        let mine = visible.iter().filter(|a| {
            let above = a.parent_agent.as_deref();
            above.filter(|p| known(p) && *p != a.id) == parent
        });
        mine.map(|a| {
            let id = agent_id(n, a);
            let grow = self.keep(&id, Item::Agent(n, a), width);
            let kids = if depth < 3 {
                self.agents(n, visible, Some(&a.id), width - NEST, depth + 1)
            } else {
                Vec::new()
            };
            Branch {
                id,
                h: cards::agent_height(a, width),
                grow,
                kids,
            }
        })
        .collect()
    }

    /// `width` is the card's own, `under` the width of what hangs under it, and `over` says
    /// that its count stands half over its edge.
    fn session(&mut self, n: &'a MapNode, width: f32, under: f32, over: bool) -> Branch {
        let count = below(self.data, n);
        let folded = self.state.closed.contains(&n.key) && count > 0;
        let mut kids = Vec::new();
        if !folded {
            let show = self.state.finished.contains(&n.key);
            let mut visible: Vec<&MapAgent> =
                n.agents.iter().filter(|a| show || !a.finished).collect();
            // Those still at work stay on top when the finished ones are shown.
            visible.sort_by_key(|a| a.finished);
            for run in runs_of(self.data, n) {
                kids.push(self.session(run, under, under - NEST, false));
            }
            kids.extend(self.agents(n, &visible, None, under, 0));
            let done = n.agents.iter().filter(|a| a.finished).count();
            if done > 0 {
                let id = finished_id(n);
                self.keep(&id, Item::Finished(n, done), under);
                kids.push(Branch {
                    id,
                    h: STRIP,
                    grow: 0.,
                    kids: Vec::new(),
                });
            }
        }
        let grow = self.keep(&n.key, Item::Session(n), width);
        Branch {
            id: n.key.clone(),
            h: cards::session_height(n, folded, width, count_room(count, folded, over)),
            grow: if folded { 0. } else { grow },
            kids,
        }
    }
}

fn tree<'a>(data: &'a MapData, state: &MapState, handoff: bool, w: f32) -> Tree<'a> {
    let lead = data.lead();
    let org = state.mode == MapMode::Org;
    // The peers: everyone the lead's branch, or another peer's, does not hold.
    let mut peers: Vec<&MapNode> = data
        .nodes
        .iter()
        .filter(|n| !n.lead && n.giver.is_none() && (lead.is_none() || n.run.is_none()))
        .collect();
    if org {
        // Who works now comes first, the dreamer last.
        peers.sort_by_key(|n| {
            (
                n.key.starts_with("loose-"),
                match n.act {
                    _ if n.asks => 0,
                    Act::Working => 1,
                    Act::Idle => 2,
                    Act::Away => 3,
                },
            )
        });
    } else {
        // Those without workers first: they fill the room beside the lead's. A folded branch
        // keeps its place.
        peers.sort_by_key(|n| below(data, n) > 0);
    }
    let opens = |n: &MapNode| below(data, n) > 0 && !state.closed.contains(&n.key);
    let two = data.nodes.iter().any(opens);
    let mut grower = Grower {
        data,
        state,
        handoff,
        items: Default::default(),
        details: None,
    };
    let left = left_width(w, two);
    // How many branches the lead has in Org: what they are wide depends on it.
    let direct = lead
        .map(|i| &data.nodes[i])
        .filter(|n| opens(n))
        .map_or(0, |n| {
            let finished = n.agents.iter().any(|a| a.finished);
            let shown = |a: &&MapAgent| !a.finished || state.finished.contains(&n.key);
            runs_of(data, n).len()
                + n.agents
                    .iter()
                    .filter(shown)
                    .filter(|a| a.parent_agent.is_none())
                    .count()
                + usize::from(finished)
        });
    let wide = branch_width(peers.len() + direct, w);
    let root = lead.map(|i| {
        let n = &data.nodes[i];
        if org {
            grower.session(n, w, wide, false)
        } else {
            grower.session(n, left, w - left - GAP, true)
        }
    });
    let sessions: Vec<Branch> = peers
        .into_iter()
        .map(|n| {
            if org {
                grower.session(n, wide, wide - NEST, false)
            } else {
                grower.session(n, left - INDENT, w - left - GAP, true)
            }
        })
        .collect();
    let root = root.unwrap_or_else(|| {
        let grow = grower.keep(ROOM, Item::Room, w);
        Branch {
            id: ROOM.into(),
            h: STRIP + 24.,
            grow,
            kids: Vec::new(),
        }
    });
    Tree {
        root,
        sessions,
        items: grower.items,
        details: grower.details,
    }
}

/// The nodes in reading order: a node, then everything under it. In Org the lead's own workers
/// stand after the peers.
fn order(tree: &Tree) -> Vec<String> {
    fn walk(b: &Branch, out: &mut Vec<String>) {
        out.push(b.id.clone());
        for k in &b.kids {
            walk(k, out);
        }
    }
    let mut out = Vec::new();
    walk(&tree.root, &mut out);
    for s in &tree.sessions {
        walk(s, &mut out);
    }
    out
}

// ---------------------------------------------------------------- words

fn vendor_word(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude",
        "codex" => "Codex",
        "neon" => "Neon",
        "agy" => "agy",
        _ => "Agent",
    }
}

/// "Claude · Sonnet"; the vendor alone when that is all there is to say.
fn model_words(n: &MapNode) -> String {
    let vendor = vendor_word(&n.provider);
    if n.model.is_empty() || n.model == vendor {
        vendor.to_owned()
    } else {
        format!("{vendor} · {}", n.model)
    }
}

/// What a screen reader says for a node.
fn spoken(data: &MapData, item: &Item) -> String {
    let under = match data.lead().map(|i| &data.nodes[i]) {
        Some(lead) => format!("under {} lead", vendor_word(&lead.provider)),
        None => "no lead".to_owned(),
    };
    match item {
        Item::Room => "Room, no lead".into(),
        Item::Session(n) => {
            let giver = n.giver.as_deref().and_then(|k| data.node(k));
            let place = match giver {
                _ if n.lead => "lead".to_owned(),
                Some(giver) => format!("works for {}", giver.name),
                None => under,
            };
            let asks = if n.asks { ", waits for you" } else { "" };
            format!(
                "{}, {}, {}, {place}{asks}",
                vendor_word(&n.provider),
                n.name,
                n.state
            )
        }
        Item::Agent(n, a) => format!(
            "Subagent, {}, {}, {}, under {} {}",
            a.desc,
            a.model,
            a.state,
            vendor_word(&n.provider),
            n.name
        ),
        Item::Finished(n, done) => format!("{done} finished subagents of {}", n.name),
    }
}

/// A line's colour is its vendor's.
fn vendor_ink(provider: &str, light: bool) -> u32 {
    match (provider, light) {
        ("claude", true) => 0xc4603f,
        ("claude", false) => 0xf08a68,
        ("codex", true) => 0x1f2a25,
        ("codex", false) => 0xdfe8e4,
        ("agy" | "neon", true) => 0x2f63c9,
        ("agy" | "neon", false) => 0x8ab0ff,
        (_, true) => 0x5c6660,
        _ => 0xaab5af,
    }
}

// ---------------------------------------------------------------- drawing

/// The runs of `points` with each corner turned on a radius.
fn rounded(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    const R: f32 = 8.;
    let mut out = vec![points[0]];
    for i in 1..points.len().saturating_sub(1) {
        let (a, p, b) = (points[i - 1], points[i], points[i + 1]);
        let len = |q: [f32; 2]| ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)).sqrt();
        let (before, after) = (len(a), len(b));
        let r = R.min(before / 2.).min(after / 2.);
        if r < 0.5 {
            out.push(p);
            continue;
        }
        let toward = |q: [f32; 2], d: f32, l: f32| {
            [p[0] + (q[0] - p[0]) * d / l, p[1] + (q[1] - p[1]) * d / l]
        };
        let (from, to) = (toward(a, r, before), toward(b, r, after));
        for step in 0..=8 {
            let t = step as f32 / 8.;
            let u = 1. - t;
            out.push([
                u * u * from[0] + 2. * u * t * p[0] + t * t * to[0],
                u * u * from[1] + 2. * u * t * p[1] + t * t * to[1],
            ]);
        }
    }
    out.push(points[points.len() - 1]);
    out
}

/// The point a share `t` of the way along a line.
fn along(points: &[[f32; 2]], t: f32) -> [f32; 2] {
    let step = |a: [f32; 2], b: [f32; 2]| ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
    let total: f32 = points.windows(2).map(|w| step(w[0], w[1])).sum();
    let mut left = total * t.clamp(0., 1.);
    for w in points.windows(2) {
        let l = step(w[0], w[1]);
        if left <= l && l > 0. {
            let f = left / l;
            return [
                w[0][0] + (w[1][0] - w[0][0]) * f,
                w[0][1] + (w[1][1] - w[0][1]) * f,
            ];
        }
        left -= l;
    }
    points[points.len() - 1]
}

/// The end of a line that is its own: its last corner, from 10 points before it, and the run
/// into its card.
fn own_end(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let n = points.len();
    if n < 3 {
        return points.to_vec();
    }
    let (from, corner, to) = (points[n - 3], points[n - 2], points[n - 1]);
    let (dx, dy) = (corner[0] - from[0], corner[1] - from[1]);
    let long = (dx * dx + dy * dy).sqrt();
    let share = if long > 0. { (10. / long).min(1.) } else { 0. };
    let start = [corner[0] - dx * share, corner[1] - dy * share];
    vec![start, corner, to]
}

/// How long the light takes along a line.
const LIGHT: f32 = 0.45; // the pane's arrival is four steps of 100 ms

fn act_of(item: &Item) -> (Act, String) {
    match item {
        Item::Session(n) => (n.act, n.provider.clone()),
        Item::Agent(n, a) => (a.act, n.provider.clone()),
        Item::Finished(n, _) => (Act::Idle, n.provider.clone()),
        Item::Room => (Act::Idle, String::new()),
    }
}

/// The quiet dot grid and every line, as one picture under the nodes.
fn wires(plan: &Plan, tree: &Tree, state: &MapState, w: f32, h: f32, p: Palette) -> El {
    let light = p.look.light();
    let mut shape = Shape::new();
    let dot = c(p.dim, if light { 0.20 } else { 0.16 });
    let mut y = 7.;
    while y < h {
        let mut x = 7.;
        while x < w {
            shape = shape.rounded_rect([x, y, 1.6, 1.6], 0.8, dot);
            x += 14.;
        }
        y += 14.;
    }
    // What the lines of one branch share is quiet, in no one's colour: a line has its own
    // colour from where it leaves the shared run. So a room with many lines stays readable.
    for link in &plan.links {
        let shared = &link.points[..link.points.len() - 1];
        if shared.len() > 1 {
            shape = shape.stroke(rounded(shared), 2., c(p.dim, 0.55));
        }
    }
    // Away first, then idle, then working: the livest lies on top.
    for wanted in [Act::Away, Act::Idle, Act::Working] {
        for link in &plan.links {
            let Some(item) = tree.items.get(&link.to) else {
                continue;
            };
            let (act, provider) = act_of(item);
            if act != wanted {
                continue;
            }
            let ink = vendor_ink(&provider, light);
            let path = rounded(&own_end(&link.points));
            shape = match act {
                Act::Working => shape.stroke(path, 2.4, c(ink, 1.)),
                Act::Idle => shape.stroke(path, 1.2, c(ink, 0.42)),
                Act::Away => shape.stroke_styled(
                    path,
                    false,
                    1.4,
                    StrokeStyle::new()
                        .with_cap(LineCap::Butt)
                        .with_dash_array([4., 4.]),
                    c(ink, 0.75),
                ),
            };
        }
    }
    if let Some((from, since)) = &state.light {
        let t = since.elapsed().as_secs_f32() / LIGHT;
        if t < 1. {
            for session in from {
                let route = plan.route(&tree.root.id, session);
                if route.is_empty() {
                    continue;
                }
                // The note came from the session: the light runs from it up to the lead, one
                // line after the other.
                let whole = (1. - t) * route.len() as f32;
                let leg = (whole as usize).min(route.len() - 1);
                let [x, y] = along(&rounded(&route[leg].points), whole - leg as f32);
                shape = shape
                    .rounded_rect([x - 7., y - 7., 14., 14.], 7., c(soft::TANGERINE, 0.28))
                    .rounded_rect([x - 3.5, y - 3.5, 7., 7.], 3.5, c(soft::TANGERINE, 1.));
            }
        }
    }
    canvas(shape).absolute(0., 0.).size(w, h).a11y_hidden()
}

/// A small round handle on a card's edge, where a line enters or leaves.
fn handle(x: f32, y: f32, ink: u32, p: Palette) -> El {
    area(x - 4.5, y - 4.5, 9., 9.)
        .radius(4.5)
        .fill(c(p.bg, 1.))
        .border(1.8, c(ink, 1.))
        .a11y_hidden()
}

/// The count on a branch's handle and how wide its pill is.
fn count_pill(count: usize, closed: bool) -> (String, f32) {
    let words = if closed {
        format!("+{count}")
    } else {
        count.to_string()
    };
    let wide = letters::width(&words, set_in(typeface::CAPTION)).ceil() + 12.;
    (words, wide)
}

/// The whole Bridge page: the map, what waits, the load balancer and the room's turns.
pub(super) fn page(s: &State, w: f32, p: Palette, reduced: bool) -> El {
    whole::page(s, w, p, reduced)
}

/// The node map, `w` points wide.
fn view(s: &State, w: f32, p: Palette, reduced: bool) -> El {
    let data = &s.pane.edition.map;
    if data.nodes.is_empty() {
        let words = if data.room.enabled {
            "No one is in this room yet"
        } else {
            "The bridge is off"
        };
        return soft::sunk(el().size(w, 84.).radius(19.).continuous_corners(), p)
            .center()
            .child(styled_label(words, typeface::BODY, p.fg));
    }
    let tree = tree(data, &s.map, s.pane.edition.handoff, w);
    let org = s.map.mode == MapMode::Org;
    let plan = if org {
        layout_org(&tree.root, &tree.sessions, w)
    } else {
        layout(&tree.root, &tree.sessions, w)
    };
    let h = plan.height + 4.;
    let stamp = s.stamp;
    let light = p.look.light();
    let mut field = el()
        .size(w, h)
        .key("bridge-field")
        .child(wires(&plan, &tree, &s.map, w, h, p));
    let details = |id: &str| {
        let open = tree.details.as_ref().filter(|(open, _)| open == id);
        open.map(|(_, d)| d)
    };
    // In Graph a session's lines leave at its right edge, and its count stands on that edge.
    let over = |b: &Placed| !org && b.x + b.w < w - GAP;
    for id in order(&tree) {
        let (Some(b), Some(item)) = (plan.at(&id), tree.items.get(&id)) else {
            continue;
        };
        let on = s.map.focus.as_deref() == Some(id.as_str())
            || s.map.open.as_deref() == Some(id.as_str());
        let face = match item {
            Item::Room => cards::room_card(b, on, p),
            Item::Session(n) => {
                let count = below(data, n);
                let folded = s.map.closed.contains(&n.key) && count > 0;
                let taken = count_room(count, folded, over(b));
                cards::session_card(b, n, taken, folded, details(&id), on, p)
            }
            Item::Agent(n, a) => cards::agent_card(b, n, a, details(&id), on, p),
            Item::Finished(n, done) => {
                cards::finished_card(b, *done, s.map.finished.contains(&n.key), on, p)
            }
        };
        let pressed = id.clone();
        let mut node = face
            .key(format!("node-{id}"))
            .role("button")
            .label(spoken(data, item))
            .focusable(true)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    s.map_press(&pressed)
                }
            });
        node = if reduced {
            node.instant_changes()
        } else {
            node.press_scale(0.97)
        };
        field = field.child(node);
        if let Some(d) = details(&id) {
            field = field.children(cards::act_buttons(b, d, stamp, p, reduced));
        }
    }
    // Handles over the cards: where a line enters, and where a branch leaves with its count.
    let mut entered = BTreeSet::new();
    for link in &plan.links {
        let (Some(item), Some(&[x, y])) = (tree.items.get(&link.to), link.points.last()) else {
            continue;
        };
        if entered.insert(link.to.clone()) {
            field = field.child(handle(x, y, vendor_ink(&act_of(item).1, light), p));
        }
        // And where it leaves the one above, once for each.
        if let Some(&[x, y]) = link.points.first() {
            let above = tree.items.get(&link.from).map(|i| act_of(i).1);
            let counted = over_edge(&plan, link);
            if !counted && entered.insert(format!("out {}", link.from)) {
                let ink = vendor_ink(above.as_deref().unwrap_or(""), light);
                field = field.child(handle(x, y, ink, p));
            }
        }
    }
    for n in &data.nodes {
        let count = below(data, n);
        let (true, Some(b)) = (count > 0, plan.at(&n.key)) else {
            continue;
        };
        let closed = s.map.closed.contains(&n.key);
        let (words, wide) = count_pill(count, closed);
        let x = if over(b) {
            b.x + b.w - wide / 2.
        } else {
            b.x + b.w - wide - 6.
        };
        let key = n.key.clone();
        let pill = area(x, b.y + STRIP / 2. - 9., wide, 18.)
            .radius(9.)
            .fill(c(p.bg, 1.))
            .border(1.8, c(vendor_ink(&n.provider, light), 1.))
            .center()
            .child(styled_label(words, typeface::CAPTION, p.fg))
            .key(format!("fold-{}", n.key))
            .role("button")
            .label(format!(
                "{} {count} workers of {}",
                if closed { "Open" } else { "Fold" },
                n.name
            ))
            .focusable(true)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    s.map_fold(&key)
                }
            });
        field = field.child(pill);
    }
    field
}

/// Whether `link` leaves its card at the strip's right end, where the count stands.
fn over_edge(plan: &Plan, link: &Link) -> bool {
    let start = link.points[0];
    plan.at(&link.from)
        .is_some_and(|b| start[1] < b.y + b.h - 0.5)
}

fn mode_control(s: &State, w: f32, p: Palette, reduced: bool) -> El {
    const TALL: f32 = 32.;
    let stamp = s.stamp;
    let half = (w - 6.) / 2.;
    let mut bar = soft::sunk(el().size(w, TALL).radius(TALL / 2.).continuous_corners(), p)
        .key("map-layout-control")
        .label("Bridge layout");
    for (index, (mode, title)) in [(MapMode::Org, "Org"), (MapMode::Graph, "Graph")]
        .into_iter()
        .enumerate()
    {
        let selected = mode == s.map.mode;
        let area = area(3. + half * index as f32, 3., half, TALL - 6.).radius(TALL / 2. - 3.);
        let mut segment = if selected {
            soft::raised(area, p, 0.55)
        } else {
            area
        };
        segment = segment
            .center()
            .child(styled_label(
                title,
                typeface::ACTION,
                if selected { p.accent } else { p.dim },
            ))
            .key(format!("map-layout-{title}"))
            .role("button")
            .label(format!(
                "{title} layout{}",
                if selected { ", selected" } else { "" }
            ))
            .focusable(true)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp && s.map.mode != mode {
                    s.map.mode = mode;
                    s.draw("map");
                }
            });
        bar = bar.child(if reduced {
            segment.instant_changes()
        } else {
            segment.press_scale(0.97)
        });
    }
    bar
}

// ---------------------------------------------------------------- presses and keys

impl State {
    /// A press on a node opens its details, and a second press closes them. "+3 finished"
    /// shows or hides that branch's finished ones.
    pub(super) fn map_press(&mut self, id: &str) {
        if let Some(key) = id.strip_suffix("+done") {
            if !self.map.finished.remove(key) {
                self.map.finished.insert(key.to_owned());
            }
        } else if self.map.open.as_deref() == Some(id) {
            self.map.open = None;
        } else {
            self.map.open = Some(id.to_owned());
        }
        self.map.focus = Some(id.to_owned());
        self.draw("map")
    }

    /// A button of an open node.
    fn map_do(&mut self, act: &Do) {
        match act {
            Do::Mute(session) => {
                self.pane.native_toggle_mute(session);
                self.finish("mute")
            }
            Do::Open(id) => {
                if self.pane.edition_turn(id) {
                    self.finish("bridge item")
                }
            }
            Do::Handoff => self.key("h"),
        }
    }

    pub(super) fn map_fold(&mut self, key: &str) {
        if !self.map.closed.remove(key) {
            self.map.closed.insert(key.to_owned());
        }
        self.draw("map fold")
    }

    /// Whether the Bridge page's map is what the keys are for.
    pub(crate) fn map_on(&self) -> bool {
        self.active() == 5
            && !self.roster_open
            && !self.menu_open
            && self.summary.is_none()
            && self.pane.edition.detail.is_none()
            && self.pane.edition.page.is_none()
            && !self.pane.editing_goal()
            && !self.pane.edition.map.nodes.is_empty()
    }

    /// What a key just moved to, so that the page can bring it into view.
    pub(crate) fn map_reveal(&self, k: &str) -> Option<String> {
        if !self.map_on() {
            return None;
        }
        match k {
            "tab" | "shift+tab" | "enter" => self.map.focus.as_ref().map(|f| format!("node-{f}")),
            _ => None,
        }
    }

    /// The node whose details are open, by the key of its card.
    pub(crate) fn map_open(&self) -> Option<String> {
        let open = self.map.open.as_ref().filter(|_| self.map_on())?;
        Some(format!("node-{open}"))
    }
    /// Close details that nobody sees, without a draw: Escape is for what is on the screen.
    pub(crate) fn map_forget(&mut self) {
        self.map.open = None;
    }

    /// The nodes in the order the keys walk them. Heights do not change it, so any width will do.
    fn map_order(&self) -> Vec<String> {
        order(&tree(&self.pane.edition.map, &self.map, false, 400.))
    }

    /// Tab on the tree's last node, or Shift-Tab on its first, goes on into the page: the
    /// element to leave from, so the handles, details and buttons stay within reach.
    pub(crate) fn map_leave(&mut self, k: &str) -> Option<String> {
        if !self.map_on() {
            return None;
        }
        let focus = self.map.focus.clone()?;
        let ids = self.map_order();
        let end = match k {
            "tab" => ids.last(),
            "shift+tab" => ids.first(),
            _ => None,
        };
        (end == Some(&focus)).then(|| {
            self.map.focus = None;
            format!("node-{focus}")
        })
    }

    /// Tab goes through the tree, left and right fold and open, Enter opens the details.
    pub(crate) fn map_key(&mut self, k: &str) -> bool {
        if !self.map_on() {
            return false;
        }
        let ids = self.map_order();
        let data = &self.pane.edition.map;
        let at = self
            .map
            .focus
            .as_ref()
            .and_then(|f| ids.iter().position(|i| i == f));
        match k {
            "tab" | "shift+tab" => {
                let n = ids.len();
                let next = match (at, k == "tab") {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                };
                self.map.focus = Some(ids[next].clone());
            }
            "left" | "right" => {
                let Some(focus) = at.map(|i| ids[i].clone()) else {
                    return false;
                };
                let session = focus
                    .split('/')
                    .next()
                    .unwrap_or(&focus)
                    .trim_end_matches("+done")
                    .to_owned();
                if data.node(&session).is_none_or(|n| below(data, n) == 0) {
                    return true;
                }
                if k == "left" {
                    self.map.closed.insert(session.clone());
                    self.map.focus = Some(session);
                } else {
                    self.map.closed.remove(&session);
                }
            }
            "enter" => {
                let Some(focus) = at.map(|i| ids[i].clone()) else {
                    return false;
                };
                self.map_press(&focus);
                return true;
            }
            "escape" if self.map.open.is_some() => self.map.open = None,
            // The old key mutes the first peer of the room, whoever that is. Here only the
            // session that is open is muted, as its button does.
            "u" => {
                let open = self.map.open.as_deref().and_then(|id| data.node(id));
                if let Some(act) = open.and_then(cards::mute) {
                    self.map_do(&act);
                }
                return true;
            }
            _ => return false,
        }
        self.draw("map key");
        true
    }

    /// A note arrived from these sessions: one light runs along each one's line, once.
    pub(crate) fn map_arrival(&mut self) {
        let from: Vec<String> = self.pane.arrival_from().to_vec();
        if from.is_empty() {
            self.map.light = None;
        } else if self
            .map
            .light
            .as_ref()
            .is_none_or(|(seen, _)| *seen != from)
        {
            self.map.light = Some((from, std::time::Instant::now()));
        }
    }
}

#[cfg(test)]
#[path = "bridge_map_tests.rs"]
mod tests;

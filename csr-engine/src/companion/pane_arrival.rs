//! Four cached flash frames and a one-second cooldown shared by the whole pane.
use super::super::bridge_view::{children, BridgeLane, BridgeNode, BridgeRow, BridgeSnapshot};
use super::super::render::{
    bridge_card, bridge_section,
    instrument::{Composition, DRILL_LINE},
    kitty::Placement,
    node_map, raster,
    theme::Theme,
};
use super::Pane;
use std::time::Duration;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

const PERIOD: f64 = 0.1;
const COOLDOWN: f64 = 1.;
type Point = (f32, f32);

#[cfg(test)]
#[path = "pane_arrival_tests.rs"]
mod tests;

struct Scene {
    bridge: BridgeSnapshot,
    top: f32,
    height: f32,
    size: (usize, usize),
    cell: (u32, u32),
    theme: Theme,
    page: bool,
    branch_mode: children::BranchMode,
    left: f32,
    width: f32,
}

impl Scene {
    fn shows_nodes(&self) -> bool {
        self.page || !bridge_card::compact(&self.bridge)
    }

    fn node_center(&self, index: usize) -> Point {
        if self.page {
            node_map::node_center_with(
                &self.bridge,
                self.top + node_map::PAGE_INSET,
                index,
                self.branch_mode,
            )
        } else {
            bridge_card::node_center(&self.bridge, self.top, index)
        }
    }

    fn route(&self, row: &BridgeRow) -> Option<[Point; 4]> {
        let from = bridge_card::row_origin(&self.bridge, row)?;
        let to = if self.page {
            node_map::hub_index(&self.bridge)
        } else {
            bridge_card::viewer_node(&self.bridge)?
        };
        if from == to {
            return None;
        }
        let start = self.node_center(from);
        let end = self.node_center(to);
        let bus = if self.page {
            node_map::bus_y_with(
                &self.bridge,
                self.top + node_map::PAGE_INSET,
                self.branch_mode,
            )
        } else {
            start.1
        };
        Some([start, (start.0, bus), (end.0, bus), end])
    }
}

fn path_point(path: [Point; 4], fraction: f32) -> Point {
    let length = |((x0, y0), (x1, y1)): (Point, Point)| (x1 - x0).abs() + (y1 - y0).abs();
    let legs = path.into_iter().zip(path.into_iter().skip(1));
    let mut distance = fraction * legs.clone().map(length).sum::<f32>();
    for (from, to) in legs {
        let span = length((from, to));
        if distance < span {
            let t = distance / span;
            return (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        }
        distance -= span;
    }
    path[3]
}

#[derive(Default)]
struct Events {
    incoming: Option<BridgeRow>,
    lanes: Vec<BridgeLane>,
    /// The other sessions it came from: this pane's own turns are no news to its reader.
    from: Vec<String>,
}

impl Events {
    fn is_empty(&self) -> bool {
        self.incoming.is_none() && self.lanes.is_empty()
    }

    fn observe(&mut self, scene: &Scene, bridge: &BridgeSnapshot) {
        let item = |b: &BridgeSnapshot| b.card.arrival.and_then(|i| b.rows.get(i).cloned());
        let previous = item(&scene.bridge);
        if let Some(row) = item(bridge).filter(|r| {
            previous
                .as_ref()
                .is_none_or(|p| p.id != r.id && p.observed_at <= r.observed_at)
        }) {
            self.from.push(row.origin_session.clone());
            self.incoming = Some(row);
        }
        let joining = !scene.shows_nodes();
        for node in &bridge.card.nodes {
            // The same node, not only one of its lane: two Codex sessions are two nodes, and the
            // second compared with the first looked new at every draw. Neon is one node, whichever
            // sessions it reads.
            let same = |n: &&BridgeNode| {
                n.lane == node.lane
                    && (n.lane == BridgeLane::Neon
                        || n.sessions.is_empty() && node.sessions.is_empty()
                        || n.sessions.iter().any(|sid| node.sessions.contains(sid)))
            };
            let old = scene.bridge.card.nodes.iter().find(same);
            let appeared = joining
                && node.lane != BridgeLane::Neon
                && old.is_none_or(|n| node.sessions.iter().any(|sid| !n.sessions.contains(sid)));
            let active = node.event_id.is_some()
                && old.and_then(|n| n.event_id.as_ref()) != node.event_id.as_ref();
            if (appeared || active) && !node.is_self {
                self.from.extend(node.sessions.iter().cloned());
            }
            if (appeared || active) && !self.lanes.contains(&node.lane) {
                self.lanes.push(node.lane);
            }
        }
    }
}

struct Flight {
    base: Vec<Placement>,
    rows: Vec<String>,
    overlays: Vec<Placement>,
    path: Option<[Point; 4]>,
    rings: Vec<Point>,
    #[cfg_attr(not(feature = "rune-native"), allow(dead_code))]
    from: Vec<String>,
    radius: f32,
    color: [u8; 4],
    cell: (u32, u32),
    next: usize,
    next_at: f64,
    destination: Option<(Composition, Option<crate::bridge::offer::HandoffOffer>)>,
}

impl Flight {
    fn sprite(
        &self,
        (x, y): Point,
        extent: f32,
        draw: impl FnOnce(&mut Pixmap, f32, f32),
    ) -> Option<Placement> {
        // Start and end on cell boundaries so Kitty places each sprite at the same scale as
        // the picture. Its transparent pixels keep the cached band underneath visible.
        let picture = self.base.first()?;
        let (cw, ch) = (self.cell.0 as f32, self.cell.1 as f32);
        let col = ((x - extent) / cw).floor().max(0.) as usize;
        let row = ((y - extent) / ch).floor().max(0.) as usize;
        let cols = (((x + extent) / cw).ceil() as usize)
            .min(picture.cols)
            .saturating_sub(col);
        let rows = (((y + extent) / ch).ceil() as usize)
            .min(picture.rows)
            .saturating_sub(row);
        let mut pixels = Pixmap::new(cols as u32 * self.cell.0, rows as u32 * self.cell.1)?;
        draw(&mut pixels, x - col as f32 * cw, y - row as f32 * ch);
        Some(Placement {
            row: picture.row + row,
            col: picture.col + col,
            cols,
            rows,
            png: raster::png(&pixels).ok()?.into(),
        })
    }

    fn advance(&mut self, now: f64) -> bool {
        if now < self.next_at {
            return true;
        }
        const STOPS: [f32; 4] = [0.18, 0.41, 0.64, 0.87];
        let Some(&stop) = STOPS.get(self.next) else {
            return false;
        };
        let strength = [0.40, 1., 0.75, 0.35][self.next];
        let [r, g, b, a] = self.color;
        let rings = self.rings.iter().filter_map(|&center| {
            self.sprite(center, self.radius * 3.75 + 1., |pixels, x, y| {
                let mut paint = Paint::default();
                paint.set_color_rgba8(r, g, b, (f32::from(a) * strength) as u8);
                let stroke = Stroke {
                    width: (self.radius * 0.55).max(1.),
                    ..Default::default()
                };
                if let Some(ring) = PathBuilder::from_circle(x, y, self.radius * 3.4) {
                    pixels.stroke_path(&ring, &paint, &stroke, Transform::identity(), None);
                }
            })
        });
        let dot = self.path.and_then(|path| {
            self.sprite(path_point(path, stop), self.radius + 1., |pixels, x, y| {
                let mut paint = Paint::default();
                paint.set_color_rgba8(r, g, b, a);
                if let Some(dot) = PathBuilder::from_circle(x, y, self.radius) {
                    pixels.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
                }
            })
        });
        self.overlays = rings.chain(dot).collect();
        self.next += 1;
        self.next_at = now + PERIOD;
        true
    }
}

#[derive(Default)]
pub(super) struct Arrival {
    scene: Option<Scene>,
    flight: Option<Flight>,
    pending: Events,
    ready_at: f64,
    drew_bridge: bool,
}

impl Arrival {
    fn clear_view(&mut self) {
        self.flight = None;
        self.pending = Events::default();
    }
}

impl Pane {
    /// Repaint a read-only native navigation from the most recent complete room/session frame.
    /// Do not advance the data gate; the next ordinary refresh still observes new data.
    #[cfg(feature = "rune-native")]
    pub fn native_navigation_frame(&mut self, cols: usize, rows: usize) -> Option<Vec<String>> {
        if !self.native || self.view != "main" || self.popup.is_some() {
            return None;
        }
        let (sid, root, size, composition) = self.native_navigation.as_ref()?;
        if sid != &self.sid || root != &self.root || *size != (cols, rows) {
            return None;
        }
        if composition.bridge.enabled != crate::bridge::scope::is_enabled(&self.paths.keep) {
            return None;
        }
        let composition = composition.clone();
        self.placed.clear();
        self.hits.clear();
        self.surface = None;
        self.arrival.clear_view();
        self.arrival.scene = None;
        let offer = self.bridge_offer.clone();
        Some(self.bridge_frame(&composition, offer, cols, rows))
    }

    pub(super) fn set_bridge_keys(&mut self, bridge: &BridgeSnapshot) {
        self.waiting = bridge
            .card
            .first_waiting()
            .filter(|_| !bridge_card::compact(bridge));
        self.bridge_turn_keys = bridge.turns.iter().map(|turn| turn.popup_index).collect();
    }

    pub(super) fn home_card_visible(&self) -> bool {
        let open = self.instrument_open;
        self.view == "main"
            && !open.bridge
            && !open.usage
            && !open.threads
            && !open.changes
            && self.popup.is_none()
    }

    pub(super) fn build_arrival_frame(
        &mut self,
        cols: usize,
        rows: usize,
        now: f64,
    ) -> Vec<String> {
        self.arrival.drew_bridge = false;
        let drawn = self.build_frame(cols, rows, now);
        if !self.arrival.drew_bridge {
            self.arrival.clear_view();
            self.arrival.scene = None;
        }
        drawn
    }

    /// A folded event still has a deadline when the ordinary one-second draw gate is asleep.
    pub fn arrival_wait(&self, now: f64) -> Option<Duration> {
        let at = if let Some(flight) = &self.arrival.flight {
            flight.next_at
        } else if !self.arrival.pending.is_empty() {
            self.arrival.ready_at
        } else {
            return None;
        };
        Some(Duration::from_secs_f64((at - now).max(0.)))
    }

    pub fn arrival_overlays(&self) -> &[Placement] {
        self.arrival
            .flight
            .as_ref()
            .map_or(&[], |f| f.overlays.as_slice())
    }

    /// Whose arrival is on show now: the other sessions a face rings in its own way.
    #[cfg(feature = "rune-native")]
    pub fn arrival_from(&self) -> &[String] {
        self.arrival.flight.as_ref().map_or(&[], |f| &f.from)
    }

    pub fn bridge_bands(&self) -> bool {
        self.arrival.scene.is_some()
    }

    pub(crate) fn arrival_shown(&mut self, now: f64) {
        if let Some(flight) = &mut self.arrival.flight {
            flight.next_at = now + PERIOD;
            if flight.next == 1 {
                self.arrival.ready_at = now + COOLDOWN;
            }
        }
    }

    /// The input map belongs to the displayed picture. Install the destination at landing.
    pub fn arrival_frame(&mut self, now: f64) -> Option<Vec<String>> {
        if self.arrival.flight.is_none() {
            let scene = self.arrival.scene.take()?;
            self.start_flash(&scene, now);
            self.arrival.scene = Some(scene);
        }
        let flight = self.arrival.flight.as_mut()?;
        if flight.advance(now) {
            if let Some(kept) = &self.instrument_kept {
                self.hits.clone_from(&kept.hits);
            }
            self.placed.clone_from(&flight.base);
            return Some(flight.rows.clone());
        }
        let finished = self.arrival.flight.take()?;
        if let Some((c, offer)) = finished.destination {
            let scene = self.arrival.scene.take()?;
            self.bridge_offer = offer;
            let (cols, rows) = scene.size;
            let drawn = self.instrument_frame(&c, cols, rows);
            self.arrival.scene = self.current_scene(c.bridge, scene.size, scene.page);
            return Some(drawn);
        }
        let landed = self.instrument_kept.as_ref()?;
        self.placed.clone_from(&landed.placed);
        Some(landed.rows.clone())
    }

    fn start_flash(&mut self, scene: &Scene, now: f64) {
        if self.arrival.flight.is_some()
            || now < self.arrival.ready_at
            || self.arrival.pending.is_empty()
            || !scene.shows_nodes()
        {
            return;
        }
        let events = std::mem::take(&mut self.arrival.pending);
        let Some(kept) = &self.instrument_kept else {
            return;
        };
        let Some(picture) = kept.placed.first() else {
            return;
        };
        let pixel_width = (picture.cols as u32 * scene.cell.0) as f32;
        let pixel_height = (picture.rows as u32 * scene.cell.1) as f32;
        let layout_width = super::super::render::instrument::LAYOUT_WIDTH;
        let fit = (pixel_width / layout_width).min(pixel_height / scene.height);
        let scale = scene.width * pixel_width / layout_width;
        let content_height = (scene.height * fit).round();
        let pixels = |(x, y): Point| {
            (
                scene.left * pixel_width + x * scale,
                y * content_height / scene.height,
            )
        };
        let path = events
            .incoming
            .as_ref()
            .and_then(|row| scene.route(row))
            .map(|path| path.map(pixels));
        let rings: Vec<_> = scene
            .bridge
            .card
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| events.lanes.contains(&n.lane))
            .map(|(i, _)| pixels(scene.node_center(i)))
            .collect();
        if path.is_none() && rings.is_empty() {
            return;
        }
        self.arrival.ready_at = now + COOLDOWN;
        self.arrival.flight = Some(Flight {
            base: kept.placed.clone(),
            rows: kept.rows.clone(),
            overlays: Vec::new(),
            path,
            rings,
            from: events.from,
            radius: 6. * scale,
            color: self.theme.tokens().asked,
            cell: scene.cell,
            next: 0,
            next_at: now,
            destination: None,
        });
    }

    fn current_scene(
        &self,
        bridge: BridgeSnapshot,
        size: (usize, usize),
        page: bool,
    ) -> Option<Scene> {
        let m = self.instrument_metrics.as_ref()?;
        let title = if page { "Bridge" } else { bridge_card::TITLE };
        let card = m.cards.iter().find(|r| r.title == title)?;
        let branch_mode = if page {
            bridge_section::branch_mode(&bridge, card.height, DRILL_LINE)
        } else {
            children::BranchMode::Full
        };
        Some(Scene {
            bridge,
            top: card.top,
            height: m.height,
            size,
            cell: super::super::render::kitty::cell_size(),
            theme: self.theme,
            page,
            branch_mode,
            left: m.content_left,
            width: m.content_width,
        })
    }

    pub(super) fn bridge_frame(
        &mut self,
        c: &Composition,
        offer: Option<crate::bridge::offer::HandoffOffer>,
        cols: usize,
        rows: usize,
    ) -> Vec<String> {
        let size = (cols, rows);
        let page = self.instrument_open.bridge;
        let now = c.now;
        let eligible = (self.home_card_visible() || (page && self.popup.is_none()))
            && self.pixels
            && self.cards
            && cols >= 32
            && c.bridge.enabled;
        let shows_nodes = page || !bridge_card::compact(&c.bridge);
        let cell = super::super::render::kitty::cell_size();
        self.arrival.drew_bridge = true;
        let old = self.arrival.scene.take().filter(|s| {
            eligible && s.size == size && s.theme == self.theme && s.page == page && s.cell == cell
        });
        if let Some(scene) = old.filter(|_| shows_nodes) {
            self.arrival.pending.observe(&scene, &c.bridge);
            if self.arrival.flight.is_none()
                && now >= self.arrival.ready_at
                && !self.arrival.pending.is_empty()
            {
                let same_lanes = scene.bridge.card.nodes.iter().map(|n| n.lane).eq(c
                    .bridge
                    .card
                    .nodes
                    .iter()
                    .map(|n| n.lane));
                if scene.shows_nodes() && same_lanes {
                    self.start_flash(&scene, now);
                } else if self.arrival.pending.incoming.is_some() {
                    // A peer can join and send an item before the next draw. Show the new
                    // roster immediately and hold the item until the dot reaches its destination.
                    let mut held = c.clone();
                    held.bridge = scene.bridge;
                    held.bridge.card.nodes.clone_from(&c.bridge.card.nodes);
                    held.bridge.card.agent_count = c.bridge.card.agent_count;
                    held.bridge.card.folded_nodes = c.bridge.card.folded_nodes;
                    held.bridge_items =
                        crate::companion::bridge_view::popup_items_stub_for(&held.bridge);
                    held.bridge_items.retain(|item| item["kind"] != "team");
                    held.bridge_items.extend(
                        c.bridge_items
                            .iter()
                            .filter(|item| item["kind"] == "team" || item["kind"] == "stands")
                            .cloned(),
                    );
                    self.instrument_frame(&held, cols, rows);
                    if let Some(scene) = self.current_scene(held.bridge, size, page) {
                        self.start_flash(&scene, now);
                    }
                }
            }
        } else {
            self.arrival.clear_view();
        }
        if let Some(flight) = &mut self.arrival.flight {
            flight.destination = Some((c.clone(), offer.clone()));
            // Observe further arrivals against the latest snapshot, but keep the current
            // picture and its input state together until the last animation tick.
            self.arrival.scene = self.current_scene(c.bridge.clone(), size, page);
            if let Some(drawn) = self.arrival_frame(now) {
                return drawn;
            }
        }
        self.bridge_offer = offer;
        let drawn = self.instrument_frame(c, cols, rows);
        self.arrival.scene = eligible
            .then(|| self.current_scene(c.bridge.clone(), size, page))
            .flatten();
        if self.arrival.scene.is_none() {
            self.arrival.clear_view();
        }
        self.arrival_frame(now).unwrap_or(drawn)
    }
}

//! Four dot frames over the previous picture, then the already-built arrival frame.
use super::super::bridge_view::BridgeSnapshot;
use super::super::render::{
    bridge_card,
    instrument::Composition,
    kitty::{bands, Placement},
    theme::Theme,
};
use super::Pane;
use std::time::Duration;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

const PERIOD: Duration = Duration::from_millis(100);

struct Scene {
    bridge: BridgeSnapshot,
    top: f32,
    height: f32,
    size: (usize, usize),
    theme: Theme,
    page: bool,
    left: f32,
    width: f32,
}

struct Flight {
    pictures: Vec<Placement>,
    rows: Vec<String>,
    path: Option<(f32, f32)>,
    rings: Vec<f32>,
    y: f32,
    radius: f32,
    color: [u8; 4],
    cell_height: u32,
    next: usize,
}

impl Flight {
    fn frame(&mut self) -> Option<Vec<Placement>> {
        const STOPS: [f32; 4] = [0.18, 0.41, 0.64, 0.87];
        let stop = *STOPS.get(self.next)?;
        let x = self.path.map(|(from, to)| from + (to - from) * stop);
        let strength = [0.40, 1., 0.75, 0.35][self.next];
        self.next += 1;
        let mut pictures = self.pictures.clone();
        for band in &mut pictures {
            let local_y = self.y - (band.row as u32 * self.cell_height) as f32;
            let extent = if self.rings.is_empty() {
                self.radius
            } else {
                self.radius * 3.75
            };
            if local_y + extent < 0. || local_y - extent > self.cell_height as f32 {
                continue;
            }
            let image = image::load_from_memory_with_format(&band.png, image::ImageFormat::Png)
                .ok()?
                .to_rgba8();
            let size = tiny_skia::IntSize::from_wh(image.width(), image.height())?;
            let mut pixels = Pixmap::from_vec(image.into_raw(), size)?;

            let mut paint = Paint::default();
            let [r, g, b, a] = self.color;
            paint.set_color_rgba8(r, g, b, a);
            if let Some(x) = x {
                let dot = PathBuilder::from_circle(x, local_y, self.radius)?;
                pixels.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
            }
            paint.set_color_rgba8(r, g, b, (f32::from(a) * strength) as u8);
            let stroke = tiny_skia::Stroke {
                width: (self.radius * 0.55).max(1.),
                ..Default::default()
            };
            for x in &self.rings {
                let ring = PathBuilder::from_circle(*x, local_y, self.radius * 3.4)?;
                pixels.stroke_path(&ring, &paint, &stroke, Transform::identity(), None);
            }
            band.png = crate::companion::render::raster::png_owned(pixels)
                .ok()?
                .into();
        }
        Some(pictures)
    }
}

#[derive(Default)]
pub(super) struct Arrival {
    scene: Option<Scene>,
    flight: Option<Flight>,
}

impl Arrival {
    pub(super) fn cancel(&mut self) {
        self.flight = None;
    }
}

impl Pane {
    pub(super) fn home_card_visible(&self) -> bool {
        let open = self.instrument_open;
        self.view == "main"
            && !open.bridge
            && !open.usage
            && !open.threads
            && !open.changes
            && self.popup.is_none()
    }

    /// Time until the next cached frame, measured from the last display.
    pub fn arrival_wait(&self, elapsed: Duration) -> Option<Duration> {
        self.arrival
            .flight
            .as_ref()
            .map(|_| PERIOD.saturating_sub(elapsed))
    }

    /// A clock tick only touches image bands. The destination and its key row are in the normal frame cache.
    pub fn arrival_frame(&mut self) -> Option<Vec<String>> {
        let flight = self.arrival.flight.as_mut()?;
        if let Some(picture) = flight.frame() {
            self.placed = picture;
            return Some(flight.rows.clone());
        }
        self.arrival.cancel();
        let landed = self.instrument_kept.as_ref()?;
        self.placed = landed.placed.clone();
        Some(landed.rows.clone())
    }

    pub(super) fn bridge_frame(
        &mut self,
        c: &Composition,
        cols: usize,
        rows: usize,
    ) -> Vec<String> {
        let size = (cols, rows);
        let page = self.instrument_open.bridge;
        let eligible = (self.home_card_visible() || (page && self.popup.is_none()))
            && self.pixels
            && self.cards
            && cols >= 32
            && c.bridge.enabled;
        let title = if page { "Bridge" } else { bridge_card::TITLE };
        let old = self.arrival.scene.take();
        let incoming = c.bridge.card.arrival.and_then(|i| c.bridge.rows.get(i));
        let mut flight = None;
        if let Some(mut scene) =
            old.filter(|s| eligible && s.size == size && s.theme == self.theme && s.page == page)
        {
            let previous = scene
                .bridge
                .card
                .arrival
                .and_then(|i| scene.bridge.rows.get(i));
            let incoming = incoming.filter(|r| {
                previous.is_none_or(|p| p.id != r.id && p.observed_at <= r.observed_at)
            });
            let changed: Vec<_> = c
                .bridge
                .card
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    n.event_id.is_some()
                        && scene
                            .bridge
                            .card
                            .nodes
                            .iter()
                            .find(|old| old.lane == n.lane)
                            .and_then(|old| old.event_id.as_ref())
                            != n.event_id.as_ref()
                })
                .map(|(i, _)| i)
                .collect();
            if incoming.is_some() || !changed.is_empty() {
                // A sender may join and post between gate draws. Its node is visible immediately,
                // while the old item rows stay in place until the fourth frame lands.
                if scene.bridge.card.nodes.iter().map(|n| n.lane).ne(c
                    .bridge
                    .card
                    .nodes
                    .iter()
                    .map(|n| n.lane))
                {
                    let mut held = c.clone();
                    held.bridge = scene.bridge.clone();
                    held.bridge.card.nodes.clone_from(&c.bridge.card.nodes);
                    held.bridge.card.agent_count = c.bridge.card.agent_count;
                    held.bridge.card.folded_nodes = c.bridge.card.folded_nodes;
                    self.instrument_frame(&held, cols, rows);
                    if let Some(m) = &self.instrument_metrics {
                        if let Some(region) = m.cards.iter().find(|r| r.title == title) {
                            scene.height = m.height;
                            scene.left = m.content_left;
                            scene.width = m.content_width;
                            scene.top = region.top;
                        }
                    }
                    scene.bridge = held.bridge;
                }
                let route = incoming.and_then(|r| bridge_card::route(&scene.bridge, r, scene.top));
                if route.is_some() || !changed.is_empty() {
                    if let Some(kept) = &self.instrument_kept {
                        if let Some(picture) = kept.placed.first() {
                            let (cw, ch) = super::super::render::kitty::cell_size();
                            let width = (cols as u32 * cw) as f32;
                            let scale = scene.width * width
                                / super::super::render::instrument::LAYOUT_WIDTH;
                            let x = |pt| scene.left * width + pt * scale;
                            flight = Some(Flight {
                                pictures: bands(&kept.placed),
                                rows: kept.rows.clone(),
                                path: route.map(|(from, to, _)| (x(from), x(to))),
                                rings: changed
                                    .iter()
                                    .map(|&i| x(bridge_card::center(&c.bridge, i)))
                                    .collect(),
                                y: (scene.top + bridge_card::NODE_Y) / scene.height
                                    * (picture.rows as u32 * ch) as f32,
                                radius: 6. * scale,
                                color: self.theme.tokens().asked,
                                cell_height: ch,
                                next: 0,
                            });
                        }
                    }
                }
            }
        }
        let drawn = self.instrument_frame(c, cols, rows);
        if eligible {
            if let Some(m) = &self.instrument_metrics {
                if let Some(card) = m.cards.iter().find(|region| region.title == title) {
                    self.arrival.scene = Some(Scene {
                        bridge: c.bridge.clone(),
                        top: card.top,
                        height: m.height,
                        size,
                        theme: self.theme,
                        page,
                        left: m.content_left,
                        width: m.content_width,
                    });
                }
            }
        }
        self.arrival.flight = flight;
        self.arrival_frame().unwrap_or(drawn)
    }
}

//! Optical roles for both the native controls and the scaled card surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub size: f32,
    pub weight: f32,
    pub line: f32,
}

impl Style {
    const fn new(size: f32, weight: f32, line: f32) -> Self {
        Self { size, weight, line }
    }
    // The shared pane lays out 605 units across a 484 point companion.
    pub const fn pane_size(self) -> f32 {
        self.size * super::LAYOUT_WIDTH / 484.
    }
    pub const fn pane_line(self) -> f32 {
        self.line * super::LAYOUT_WIDTH / 484.
    }
}

pub const SECTION: Style = Style::new(20., 600., 25.);
pub const HEADING: Style = Style::new(16., 600., 20.);
pub const BODY: Style = Style::new(13., 400., 18.);
pub const VALUE: Style = Style::new(13., 600., 18.);
pub const CAPTION: Style = Style::new(11., 500., 14.);
pub const ACTION: Style = Style::new(12., 600., 16.);
pub const METRIC: Style = Style::new(20., 600., 25.);

pub fn journal() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("CSR_RUNE_LAYOUT").as_deref() == Ok("journal")
            && std::env::var("CSR_RUNE_STUDY").as_deref() == Ok("tide")
    })
}
pub(in crate::companion::render) fn active() -> bool {
    super::material() && std::env::var("CSR_RUNE_STUDY").as_deref() == Ok("tide")
}
